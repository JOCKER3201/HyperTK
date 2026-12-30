//! HyperTK, no upstream counterpart: the luaconf backend of [`Setting`].
//!
//! [`LuaSettings`] is the shared settings source of one data program
//! (`hyper-shell.lua`, `hyperde.lua`): it holds the program's [`DataApi`]
//! (its catalogue and lists), the [`Locations`], the current [`Snapshot`]
//! and, when the catalogue has state keys (`Storage::State`), the program's
//! machine-written state file (`$STATE/<program>-state.lua`).
//! - The files are evaluated with `hypertk_luaconf::data::evaluate` once per
//!   generation (`Limits::DATA` by default), whatever the number of settings
//!   bound to them.
//! - [`LuaSettings::attach`] puts the luaconf `Watcher` on a hypertk-core
//!   event loop: the program's files (main file, modules, helpers, symlink
//!   targets, the defaults) and the state file. A trigger re-evaluates
//!   (passing the previous snapshot, so that a failing file keeps its last
//!   good settings) or reloads the state file, and notifies the watchers of
//!   the keys whose value or origin changed (`Snapshot::changed`, a diff of
//!   the state values) inside one `batch`.
//! - Writes of a setting go through [`DataFileWriter`] (the settings
//!   specification's write model); writes of a state key through
//!   `StateFile::update`. Both mark their own writes in the watcher (echo
//!   suppression) and apply at once: a setting's write installs the
//!   generation the writer evaluated to check it (no second evaluation), a
//!   state write updates the state, both before the call returns; the
//!   watcher's echo is not an external change
//!   ([`LuaSettings::watch_external_changes`]).
//! - Safe mode (`Locations::safe_mode`): only built-ins and packaged
//!   defaults load, and every setting is read-only. State keys stay
//!   writable (they are the program's runtime state, not settings).
//!
//! Values cross into [`Setting`] as GVariants converted with the catalogue's
//! `ValueType` (`Value::to_variant`/`from_variant`), so `Setting<T>` works
//! for every `T: ToVariant + FromVariant`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use hypertk_core::{EventLoop, Registration};
use hypertk_gvariant::Variant;
use hypertk_luaconf::catalogue::{Catalogue, KeyDesc, Storage};
use hypertk_luaconf::data::{DataApi, Snapshot};
use hypertk_luaconf::lua::Limits;
use hypertk_luaconf::paths::{Locations, Program};
use hypertk_luaconf::report::ConfigError;
use hypertk_luaconf::state::StateFile;
use hypertk_luaconf::value::{KeyPath, Value};
use hypertk_luaconf::watch::{self, Debounce, Trigger, WatchSet, Watcher};
use hypertk_luaconf::write::{ContentHash, SettingsLock};

use super::writer::DataFileWriter;
use super::{Provenance, SettingBackend, SettingError, Writability};
use crate::reactive::{Subscription, batch};

/// How long a state write waits for the settings lock.
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// The main file override a program's readers honour from the environment:
/// `$HYPER_SHELL_CONFIG` for the shell (set and non-empty); none for the
/// other programs, whose overrides are command-line options.
pub fn main_override_from_env(program: Program) -> Option<PathBuf> {
    main_override_from_vars(program, &|name| std::env::var_os(name))
}

/// [`main_override_from_env`] over a variable lookup (tests).
pub fn main_override_from_vars(
    program: Program,
    get: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    match program {
        Program::HyperShell => get("HYPER_SHELL_CONFIG")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
        Program::HyperWm | Program::HyperDe => None,
    }
}

/// What a [`LuaSettings`] is made of.
#[derive(Clone)]
pub struct LuaSettingsOptions {
    /// The program, its catalogue and its lists.
    pub api: DataApi,
    /// Where the files are (`Locations::from_env` in programs,
    /// `Locations::from_vars` in tests).
    pub locations: Locations,
    /// The user's main file instead of `$CFG/<file>` ([`main_override_from_env`]).
    pub main_override: Option<PathBuf>,
    /// The evaluation limits (default `Limits::DATA`).
    pub limits: Limits,
    /// The watcher's debounce (default 150 ms quiet, at most 1 s).
    pub debounce: Debounce,
}

impl LuaSettingsOptions {
    /// The options with the default limits and debounce and no override.
    pub fn new(api: DataApi, locations: Locations) -> LuaSettingsOptions {
        LuaSettingsOptions {
            api,
            locations,
            main_override: None,
            limits: Limits::DATA,
            debounce: Debounce::default(),
        }
    }
}

/// A watcher of one key.
struct KeyWatcher {
    id: u64,
    key: KeyPath,
    handler: Rc<dyn Fn()>,
}

/// The current generation and state.
struct Current {
    snapshot: Arc<Snapshot>,
    state: Option<StateFile>,
    state_error: Option<ConfigError>,
}

type GenerationHandler = Rc<dyn Fn(&Snapshot)>;
type ExternalHandler = Rc<dyn Fn(&[PathBuf])>;
type StateErrorHandler = Rc<dyn Fn(&ConfigError)>;

struct Inner {
    writer: DataFileWriter,
    debounce: Debounce,
    current: RefCell<Current>,
    key_watchers: RefCell<Vec<KeyWatcher>>,
    generation_watchers: RefCell<Vec<(u64, GenerationHandler)>>,
    external_watchers: RefCell<Vec<(u64, ExternalHandler)>>,
    state_error_watchers: RefCell<Vec<(u64, StateErrorHandler)>>,
    next_id: Cell<u64>,
    watcher: RefCell<Option<Rc<RefCell<Watcher>>>>,
    registrations: RefCell<Vec<Registration>>,
}

/// The shared settings source of one data program (module documentation).
/// Cheap to clone; `!Send` (main thread).
#[derive(Clone)]
pub struct LuaSettings {
    inner: Rc<Inner>,
}

/// The state file's name of `program`: `<file stem>-state`.
fn state_name(program: Program) -> String {
    let file = program.file_name();
    format!("{}-state", file.strip_suffix(".lua").unwrap_or(file))
}

/// Logs a generation's errors.
fn log_errors(program: Program, snapshot: &Snapshot) {
    for error in snapshot.errors() {
        log::warn!("{}: {error}", program.file_name());
    }
}

impl LuaSettings {
    /// Evaluates the program's files once and loads its state file (a
    /// corrupt one is renamed and reported in [`LuaSettings::state_error`]).
    /// External changes are followed after [`LuaSettings::attach`].
    pub fn new(options: LuaSettingsOptions) -> LuaSettings {
        let LuaSettingsOptions {
            api,
            locations,
            main_override,
            limits,
            debounce,
        } = options;
        let program = api.program;
        let catalogue = api.catalogue.clone();
        let writer = DataFileWriter::new(api, locations, main_override).with_limits(limits);
        let snapshot = writer.evaluate(None);
        log_errors(program, &snapshot);
        let has_state = catalogue.keys().any(|key| key.storage == Storage::State);
        let (state, state_error) = if has_state {
            let (state, error) =
                StateFile::load(writer.locations(), &state_name(program), catalogue);
            if let Some(error) = &error {
                log::warn!("{}: {error}", state.path().display());
            }
            (Some(state), error)
        } else {
            (None, None)
        };
        LuaSettings {
            inner: Rc::new(Inner {
                writer,
                debounce,
                current: RefCell::new(Current {
                    snapshot: Arc::new(snapshot),
                    state,
                    state_error,
                }),
                key_watchers: RefCell::new(Vec::new()),
                generation_watchers: RefCell::new(Vec::new()),
                external_watchers: RefCell::new(Vec::new()),
                state_error_watchers: RefCell::new(Vec::new()),
                next_id: Cell::new(0),
                watcher: RefCell::new(None),
                registrations: RefCell::new(Vec::new()),
            }),
        }
    }

    /// The program.
    pub fn program(&self) -> Program {
        self.inner.writer.api().program
    }

    /// The locations.
    pub fn locations(&self) -> &Locations {
        self.inner.writer.locations()
    }

    /// The catalogue.
    pub fn catalogue(&self) -> &Arc<Catalogue> {
        &self.inner.writer.api().catalogue
    }

    /// The writer of the program's files.
    pub fn writer(&self) -> &DataFileWriter {
        &self.inner.writer
    }

    /// The current generation.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.inner.current.borrow().snapshot.clone()
    }

    /// The state file's path (`None` when the catalogue has no state keys).
    pub fn state_path(&self) -> Option<PathBuf> {
        let current = self.inner.current.borrow();
        current.state.as_ref().map(|state| state.path().to_owned())
    }

    /// The last error of the state file (corrupt and renamed, unreadable).
    pub fn state_error(&self) -> Option<ConfigError> {
        self.inner.current.borrow().state_error.clone()
    }

    /// Whether `attach` registered the watcher.
    pub fn is_attached(&self) -> bool {
        self.inner.watcher.borrow().is_some()
    }

    fn next_id(&self) -> u64 {
        let id = self.inner.next_id.get() + 1;
        self.inner.next_id.set(id);
        id
    }

    fn desc(&self, key: &KeyPath) -> Result<&KeyDesc, SettingError> {
        self.catalogue()
            .get(key)
            .ok_or_else(|| SettingError::UnknownKey(key.to_string()))
    }

    /// The effective value of `key` (a setting: the snapshot's, falling
    /// back to the built-in; a state key: the state file's, falling back to
    /// the built-in).
    pub fn get(&self, key: &KeyPath) -> Result<Value, SettingError> {
        let desc = self.desc(key)?;
        let current = self.inner.current.borrow();
        let value = match desc.storage {
            Storage::State => current.state.as_ref().and_then(|state| state.get(key)),
            Storage::Setting => current.snapshot.get(key),
        };
        Ok(value.cloned().unwrap_or_else(|| desc.default.clone()))
    }

    /// [`LuaSettings::get`] as a GVariant of the key's type.
    pub fn get_variant(&self, key: &KeyPath) -> Result<Variant, SettingError> {
        let desc = self.desc(key)?;
        let value = self.get(key)?;
        value
            .to_variant(&desc.ty)
            .map_err(|e| SettingError::Type(format!("{key}: {e}")))
    }

    /// Writes `value` to `key`: a setting through the writer (where it is
    /// set, else into the main file; a computed or uneditable winner is
    /// [`SettingError::Locked`]), a state key through the state file. The
    /// new value applies before this returns.
    pub fn set(&self, key: &KeyPath, value: Value) -> Result<(), SettingError> {
        self.change(key, Some(value))
    }

    /// [`LuaSettings::set`] with a GVariant (converted with the key's type).
    pub fn set_variant(&self, key: &KeyPath, value: &Variant) -> Result<(), SettingError> {
        let desc = self.desc(key)?;
        let value = Value::from_variant(value, &desc.ty)
            .map_err(|e| SettingError::Type(format!("{key}: {e}")))?;
        self.set(key, value)
    }

    /// Resets `key`: a setting's winning literal is removed (nothing when
    /// it comes from the defaults), a state key is removed from the state
    /// file.
    pub fn reset(&self, key: &KeyPath) -> Result<(), SettingError> {
        self.change(key, None)
    }

    fn change(&self, key: &KeyPath, value: Option<Value>) -> Result<(), SettingError> {
        let desc = self.desc(key)?;
        match desc.storage {
            Storage::State => self.write_state(key, value),
            Storage::Setting => {
                let snapshot = self.snapshot();
                let mut mark = |path: &Path, hash: ContentHash| self.mark_own_write(path, hash);
                let (_, after) =
                    self.inner
                        .writer
                        .change(&snapshot, key, value.as_ref(), &mut mark)?;
                // The writer evaluated the new files to check its write: that
                // generation applies now, without a second evaluation.
                if let Some(after) = after {
                    self.install(snapshot, Arc::new(after));
                }
                Ok(())
            }
        }
    }

    fn mark_own_write(&self, path: &Path, hash: ContentHash) {
        let watcher = self.inner.watcher.borrow().clone();
        if let Some(watcher) = watcher {
            watcher.borrow_mut().mark_own_write(path, hash);
        }
    }

    fn write_state(&self, key: &KeyPath, value: Option<Value>) -> Result<(), SettingError> {
        let lock = SettingsLock::acquire(self.locations(), LOCK_TIMEOUT)
            .map_err(|e| SettingError::Write(e.to_string()))?;
        let (changed, written) = {
            let mut current = self.inner.current.borrow_mut();
            let Some(state) = current.state.as_mut() else {
                return Err(SettingError::UnknownKey(key.to_string()));
            };
            let before = state.values().clone();
            let hash = state
                .update(&lock, &[(key.clone(), value)])
                .map_err(|e| SettingError::Write(e.to_string()))?;
            let after = state.values();
            let changed: BTreeSet<KeyPath> = before
                .keys()
                .chain(after.keys())
                .filter(|key| before.get(*key) != after.get(*key))
                .cloned()
                .collect();
            (changed, (state.path().to_owned(), hash))
        };
        drop(lock);
        self.mark_own_write(&written.0, written.1);
        self.notify(&changed, None);
        Ok(())
    }

    /// Whether `key` can be written, with the reason when not.
    pub fn writability(&self, key: &KeyPath) -> Writability {
        match self.desc(key) {
            Err(e) => Writability::Locked(e.to_string()),
            Ok(desc) if desc.storage == Storage::State => {
                if self.inner.current.borrow().state.is_some() {
                    Writability::Writable
                } else {
                    Writability::Locked("no state file".to_owned())
                }
            }
            Ok(_) => self.inner.writer.writability(&self.snapshot(), key),
        }
    }

    /// Where `key`'s value comes from.
    pub fn provenance(&self, key: &KeyPath) -> Provenance {
        let Ok(desc) = self.desc(key) else {
            return Provenance::Builtin;
        };
        let current = self.inner.current.borrow();
        match desc.storage {
            Storage::State => match &current.state {
                Some(state) if state.values().contains_key(key) => Provenance::StateFile {
                    path: state.path().to_owned(),
                },
                _ => Provenance::Builtin,
            },
            Storage::Setting => match current.snapshot.resolved(key) {
                Some(resolved) => Provenance::File {
                    path: resolved.origin.file.to_path_buf(),
                    line: resolved.origin.line,
                    layer: resolved.origin.kind,
                },
                None => Provenance::Builtin,
            },
        }
    }

    /// Calls `handler` after every change of `key`'s value or origin
    /// (inside a `batch`); dropping the subscription stops it.
    pub fn watch(&self, key: &KeyPath, handler: impl Fn() + 'static) -> Subscription {
        let id = self.next_id();
        self.inner.key_watchers.borrow_mut().push(KeyWatcher {
            id,
            key: key.clone(),
            handler: Rc::new(handler),
        });
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.key_watchers.borrow_mut().retain(|w| w.id != id);
            }
        })
    }

    /// Calls `handler` with every new generation of the program's files
    /// (after the key watchers), also one that changed no value.
    pub fn watch_generation(&self, handler: impl Fn(&Snapshot) + 'static) -> Subscription {
        let id = self.next_id();
        self.inner
            .generation_watchers
            .borrow_mut()
            .push((id, Rc::new(handler)));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner
                    .generation_watchers
                    .borrow_mut()
                    .retain(|(i, _)| *i != id);
            }
        })
    }

    /// Calls `handler` with the changed paths of every watcher trigger that
    /// is not only this source's own writes (an editor, another program):
    /// what the settings app warns about while a value is being edited.
    pub fn watch_external_changes(&self, handler: impl Fn(&[PathBuf]) + 'static) -> Subscription {
        let id = self.next_id();
        self.inner
            .external_watchers
            .borrow_mut()
            .push((id, Rc::new(handler)));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner
                    .external_watchers
                    .borrow_mut()
                    .retain(|(i, _)| *i != id);
            }
        })
    }

    /// Calls `handler` with every new error of the state file that
    /// [`LuaSettings::reload_state`] meets (a corrupt file, renamed and
    /// replaced by the built-ins; an unreadable file); the error met at
    /// creation is [`LuaSettings::state_error`]. The shell turns both into
    /// a desktop notification (settings specification 4.4).
    pub fn watch_state_errors(&self, handler: impl Fn(&ConfigError) + 'static) -> Subscription {
        let id = self.next_id();
        self.inner
            .state_error_watchers
            .borrow_mut()
            .push((id, Rc::new(handler)));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner
                    .state_error_watchers
                    .borrow_mut()
                    .retain(|(i, _)| *i != id);
            }
        })
    }

    /// The watcher's set: the plan's files and helpers plus the state file.
    fn watch_set(&self) -> WatchSet {
        let plan = self.inner.writer.plan();
        let current = self.inner.current.borrow();
        let mut set = plan.watch_set(&current.snapshot.generation().required_paths());
        if let Some(state) = &current.state {
            set.extra_files.push(state.path().to_owned());
        }
        set
    }

    /// Registers the luaconf watcher of the program's files and of the
    /// state file on `event_loop` (once; later calls do nothing).
    pub fn attach(&self, event_loop: &EventLoop) -> io::Result<()> {
        if self.is_attached() {
            return Ok(());
        }
        let watcher = Rc::new(RefCell::new(Watcher::new(
            &self.watch_set(),
            self.inner.debounce,
        )?));
        let weak: Weak<Inner> = Rc::downgrade(&self.inner);
        let registrations = watch::attach(event_loop, watcher.clone(), move |trigger| {
            if let Some(inner) = weak.upgrade() {
                LuaSettings { inner }.on_trigger(trigger);
            }
        })?;
        *self.inner.watcher.borrow_mut() = Some(watcher);
        *self.inner.registrations.borrow_mut() = registrations;
        Ok(())
    }

    /// A watcher trigger: re-evaluates and/or reloads the state file.
    fn on_trigger(&self, trigger: Trigger) {
        let state_path = self.state_path();
        let touches_state = |path: &PathBuf| {
            state_path
                .as_ref()
                .is_some_and(|state| state == path || state.starts_with(path))
        };
        let files_changed = trigger
            .changed
            .iter()
            .any(|path| state_path.as_ref() != Some(path));
        let state_changed = trigger.changed.iter().any(touches_state);
        if !trigger.own_writes_only {
            let handlers: Vec<ExternalHandler> = self
                .inner
                .external_watchers
                .borrow()
                .iter()
                .map(|(_, handler)| handler.clone())
                .collect();
            for handler in handlers {
                handler(&trigger.changed);
            }
        }
        if state_changed {
            self.reload_state();
        }
        if files_changed {
            self.reload();
        }
    }

    /// Re-reads the state file now and notifies the keys that changed, and
    /// the state error watchers when the file was found corrupt or
    /// unreadable.
    pub fn reload_state(&self) {
        let (changed, new_error) = {
            let mut current = self.inner.current.borrow_mut();
            let Some(state) = current.state.as_mut() else {
                return;
            };
            let before = state.values().clone();
            let result = state.reload();
            let after = state.values();
            let changed: BTreeSet<KeyPath> = before
                .keys()
                .chain(after.keys())
                .filter(|key| before.get(*key) != after.get(*key))
                .cloned()
                .collect();
            let new_error = match result {
                Ok(_) => None,
                Err(error) => {
                    log::warn!("{error}");
                    current.state_error = Some(error.clone());
                    Some(error)
                }
            };
            (changed, new_error)
        };
        self.notify(&changed, None);
        if let Some(error) = new_error {
            let handlers: Vec<StateErrorHandler> = self
                .inner
                .state_error_watchers
                .borrow()
                .iter()
                .map(|(_, handler)| handler.clone())
                .collect();
            for handler in handlers {
                handler(&error);
            }
        }
    }

    /// Evaluates a new generation now (passing the current one as the
    /// previous), updates the watcher's set and notifies the keys whose
    /// value or origin changed, then the generation watchers.
    pub fn reload(&self) {
        let previous = self.snapshot();
        let snapshot = Arc::new(self.inner.writer.evaluate(Some(&previous)));
        self.install(previous, snapshot);
    }

    /// Makes `snapshot` (evaluated with `previous` as its previous
    /// generation) the current one: updates the watcher's set and notifies
    /// the keys whose value or origin changed, then the generation
    /// watchers.
    fn install(&self, previous: Arc<Snapshot>, snapshot: Arc<Snapshot>) {
        if snapshot.errors() != previous.errors() {
            log_errors(self.program(), &snapshot);
        }
        let changed = snapshot.changed(&previous);
        self.inner.current.borrow_mut().snapshot = snapshot.clone();
        let watcher = self.inner.watcher.borrow().clone();
        if let Some(watcher) = watcher {
            let set = self.watch_set();
            if let Err(e) = watcher.borrow_mut().update(&set) {
                log::warn!(
                    "{}: cannot watch every settings file: {e}",
                    self.program().file_name()
                );
            }
        }
        self.notify(&changed, Some(&snapshot));
    }

    /// Calls the watchers of `keys` (one batch), then the generation
    /// watchers when `generation` is given.
    fn notify(&self, keys: &BTreeSet<KeyPath>, generation: Option<&Snapshot>) {
        let handlers: Vec<Rc<dyn Fn()>> = self
            .inner
            .key_watchers
            .borrow()
            .iter()
            .filter(|w| keys.contains(&w.key))
            .map(|w| w.handler.clone())
            .collect();
        if !handlers.is_empty() {
            batch(|| {
                for handler in &handlers {
                    handler();
                }
            });
        }
        if let Some(snapshot) = generation {
            let handlers: Vec<GenerationHandler> = self
                .inner
                .generation_watchers
                .borrow()
                .iter()
                .map(|(_, handler)| handler.clone())
                .collect();
            for handler in handlers {
                handler(snapshot);
            }
        }
    }
}

/// One key of a [`LuaSettings`] as a [`SettingBackend`].
pub struct LuaKey {
    source: LuaSettings,
    key: KeyPath,
}

impl LuaKey {
    /// The key `key` of `source` (fails on a key the catalogue does not
    /// know).
    pub fn new(source: &LuaSettings, key: &KeyPath) -> Result<LuaKey, SettingError> {
        source.desc(key)?;
        Ok(LuaKey {
            source: source.clone(),
            key: key.clone(),
        })
    }

    /// The key.
    pub fn key(&self) -> &KeyPath {
        &self.key
    }

    /// The settings source.
    pub fn source(&self) -> &LuaSettings {
        &self.source
    }
}

impl SettingBackend for LuaKey {
    fn key_name(&self) -> String {
        self.key.to_string()
    }

    fn get(&self) -> Result<Variant, SettingError> {
        self.source.get_variant(&self.key)
    }

    fn set(&self, value: &Variant) -> Result<(), SettingError> {
        self.source.set_variant(&self.key, value)
    }

    fn reset(&self) -> Result<(), SettingError> {
        self.source.reset(&self.key)
    }

    fn writability(&self) -> Writability {
        self.source.writability(&self.key)
    }

    fn provenance(&self) -> Provenance {
        self.source.provenance(&self.key)
    }

    fn watch(&self, on_change: Rc<dyn Fn()>) -> Subscription {
        self.source.watch(&self.key, move || on_change())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names() {
        assert_eq!(state_name(Program::HyperShell), "hyper-shell-state");
        assert_eq!(state_name(Program::HyperDe), "hyperde-state");
    }

    #[test]
    fn shell_override_from_vars() {
        let set = |name: &str| (name == "HYPER_SHELL_CONFIG").then(|| OsString::from("/x/s.lua"));
        assert_eq!(
            main_override_from_vars(Program::HyperShell, &set),
            Some(PathBuf::from("/x/s.lua"))
        );
        assert_eq!(main_override_from_vars(Program::HyperDe, &set), None);
        let empty = |_: &str| Some(OsString::new());
        assert_eq!(main_override_from_vars(Program::HyperShell, &empty), None);
    }
}
