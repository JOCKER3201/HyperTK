//! HyperTK, no upstream counterpart: the writer of data settings files
//! (`hyper-shell.lua`, `hyperde.lua` and their modules).
//!
//! [`DataFileWriter`] changes one key of a program's settings the way the
//! settings specification's write model says (sections 6.2 and 6.4):
//! - the settings app writes only the user's main file (`$CFG/<file>`, or
//!   the override). The user's modules (`<main>.d/`) rank above it, so a
//!   value they set cannot be changed from the main file;
//! - the winning write is resolved from the snapshot;
//! - a winner in the main file itself whose statement is a top-level
//!   `<global>.config{...}` call with a literal value gets exactly that
//!   literal replaced (hypertk-luaedit's `find_setting` with the program's
//!   key rules and the catalogue's leaves), keeping whitespace, comments,
//!   quote and number style;
//! - a winner in a user module, or in a helper file (anything but the main
//!   file itself), is locked with the reason "Set in <path>", the path
//!   relative to the configuration directory, because writing the main file
//!   would not change the effective value;
//! - a winner computed by code (inside a function, loop or `if`, a
//!   non-table argument, variables, calls, operators, concatenation,
//!   `pcall`) is locked with the reason "Set by code in <file>:<line>"; so
//!   is a winner in a file that cannot be edited (outside the configuration
//!   directory, read-only, not UTF-8 or not tokenizable, or failing to load
//!   and kept at its last good settings);
//! - a winner from the mode overlay, the defaults, the built-ins or nowhere
//!   gets the value inserted into the main file (the last top-level literal
//!   config call, in the right nested section, else a new call at the end;
//!   the main file is created when missing);
//! - no pinning: a value equal to what the chain gives below the main file
//!   removes the main file's field instead of writing it;
//! - reset removes the main file's literal field (and a comment on its
//!   line); a winner elsewhere stays locked.
//!
//! Refusals and writes that would change nothing are answered without the
//! lock. Every other write takes the [`SettingsLock`] first, then reads the
//! file ([`read_for_edit`]), builds one edit, checks it with
//! [`hypertk_luaedit::verify`], writes it with [`write_atomic`] and passes
//! the new content hash to the caller's echo marker (the program's
//! `Watcher::mark_own_write`). A file that changed on disk between reading
//! and writing (`WriteError::Conflict`: an editor, which ignores the lock)
//! makes the writer re-evaluate and re-resolve once: when the key still has
//! the value the caller's snapshot gave, the change is applied to the new
//! content (nothing is written when the key already has the new value);
//! otherwise, or on a second conflict, the write fails with "<file> changed
//! on disk; your change was not saved". After writing, the writer evaluates
//! the files again and checks that the key now has the expected value; if
//! not, the file's old content is written back and the write fails. The
//! lock is held until then.
//!
//! Secret keys are never written to Lua files (the settings app writes
//! them elsewhere); state keys belong to the state file
//! (`hypertk_luaconf::state::StateFile`), never to this writer. Safe mode
//! locks every key.
//!
//! Limitation of the editor's key rules: data files take a map key (the
//! segment at a catalogue `*` position, such as an app id) whole, dots
//! included, while hypertk-luaedit's `KeyRules` split every string key on
//! `.` when dotted keys are on. For a key with a `.` or `:` inside a
//! segment the writer therefore edits with rules that split nothing: it
//! finds and writes the nested spelling (`apps = { ["org.example.App"] =
//! {...} }`), which is the one it inserts, and locks other spellings as
//! "set by code".

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hypertk_luaconf::catalogue::{Catalogue, Storage};
use hypertk_luaconf::data::{self, DataApi, Snapshot};
use hypertk_luaconf::lua::Limits;
use hypertk_luaconf::paths::Locations;
use hypertk_luaconf::plan::{LayerKind, Plan};
use hypertk_luaconf::stage::{FileStatus, Resolved};
use hypertk_luaconf::value::{KeyPath, Value};
use hypertk_luaconf::write::{
    ContentHash, FileSnapshot, SettingsLock, WriteError, read_for_edit, write_atomic,
};
use hypertk_luaedit::{Document, Edit, KeyRules, LeafOracle, Lookup, SettingQuery, ValueSite};

use super::{SettingError, Writability};

/// How long a write waits for the settings lock.
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// The reason of every key in safe mode.
pub const SAFE_MODE_REASON: &str = "safe mode: the settings files are not loaded or changed";

/// What a write did.
#[derive(Clone, Debug, PartialEq)]
pub enum WriteOutcome {
    /// Nothing to write: the key already has the value (or a reset found no
    /// user value).
    Unchanged,
    /// The winning literal was replaced.
    Replaced {
        /// The file (as planned).
        file: PathBuf,
        /// The line of the call.
        line: u32,
    },
    /// The value was inserted into the main file.
    Inserted {
        /// The main file.
        file: PathBuf,
    },
    /// The winning literal field was removed (a reset, or a value equal to
    /// the next item of the chain).
    Removed {
        /// The file (as planned).
        file: PathBuf,
        /// The line of the call.
        line: u32,
    },
}

/// A change of one key.
#[derive(Clone, Debug)]
enum Op {
    Set(Value),
    Reset,
}

/// The catalogue's leaves for hypertk-luaedit.
struct Leaves<'a>(&'a Catalogue);

impl LeafOracle for Leaves<'_> {
    fn is_leaf(&self, path: &[String]) -> bool {
        self.0.is_leaf(&KeyPath(path.to_vec()))
    }
}

/// The key rules of data files (`:` separates, dotted string keys), or none
/// for a key with a separator inside a segment (module documentation).
pub fn key_rules_for(key: &KeyPath) -> KeyRules {
    if key.0.iter().any(|s| s.contains('.') || s.contains(':')) {
        KeyRules::default()
    } else {
        KeyRules {
            separators: vec![':'],
            dotted_string_keys: true,
        }
    }
}

/// A write ready to commit: the file as read (under the lock), the edit
/// and what the key must evaluate to afterwards.
struct Prepared {
    base: FileSnapshot,
    doc: Document,
    edit: Edit,
    outcome: WriteOutcome,
    expected: Value,
}

/// Where the writable literal of a key is (always in the main file), or
/// that inserts go to main.
enum Located<'a> {
    Literal {
        resolved: &'a Resolved,
        file: PathBuf,
        line: u32,
    },
    Insert,
}

/// A test hook called before a file is written ([`DataFileWriter::with_before_write`]).
type BeforeWrite = Arc<dyn Fn(&Path) + Send + Sync>;

/// The writer of one data program's settings files (module documentation).
/// Reused by the settings app for `hyper-shell.lua` and `hyperde.lua`.
#[derive(Clone)]
pub struct DataFileWriter {
    api: DataApi,
    locations: Locations,
    main_override: Option<PathBuf>,
    limits: Limits,
    before_write: Option<BeforeWrite>,
}

impl DataFileWriter {
    /// The writer of `api.program`'s files under `locations`, with the main
    /// file `main_override` instead of `$CFG/<file>` when given.
    pub fn new(
        api: DataApi,
        locations: Locations,
        main_override: Option<PathBuf>,
    ) -> DataFileWriter {
        DataFileWriter {
            api,
            locations,
            main_override,
            limits: Limits::DATA,
            before_write: None,
        }
    }

    /// The same writer evaluating with `limits` (default `Limits::DATA`).
    pub fn with_limits(mut self, limits: Limits) -> DataFileWriter {
        self.limits = limits;
        self
    }

    /// Test support: `hook` runs with the file's path after the file was
    /// read and edited and right before it is written (the lock held), so
    /// that a test can change the file there the way an editor would and
    /// provoke a conflict. Programs never call it.
    #[doc(hidden)]
    pub fn with_before_write(mut self, hook: impl Fn(&Path) + Send + Sync + 'static) -> Self {
        self.before_write = Some(Arc::new(hook));
        self
    }

    /// The program's data API (program, catalogue, lists).
    pub fn api(&self) -> &DataApi {
        &self.api
    }

    /// The locations.
    pub fn locations(&self) -> &Locations {
        &self.locations
    }

    /// The main file override.
    pub fn main_override(&self) -> Option<&Path> {
        self.main_override.as_deref()
    }

    /// The evaluation limits.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// A fresh plan of the program's files.
    pub fn plan(&self) -> Plan {
        Plan::build(
            self.api.program,
            &self.locations,
            self.main_override.as_deref(),
        )
    }

    /// The user's main file (after the override; absolute).
    pub fn main_file(&self) -> PathBuf {
        self.plan()
            .main_override
            .unwrap_or_else(|| self.locations.main_file(self.api.program))
    }

    /// The config function: "<global>.config".
    pub fn callee(&self) -> String {
        format!("{}.config", self.api.program.api_global())
    }

    /// Evaluates a new generation of the program's files.
    pub fn evaluate(&self, previous: Option<&Snapshot>) -> Snapshot {
        data::evaluate(&self.api, &self.plan(), previous, &self.limits)
    }

    /// `path` as people read it: relative to `$CFG` when inside it (also a
    /// real path under a `$CFG` that is a symlink).
    pub fn display_path(&self, path: &Path) -> String {
        let config_dir = &self.locations.config_dir;
        let relative = path
            .strip_prefix(config_dir)
            .ok()
            .map(Path::to_path_buf)
            .or_else(|| {
                let real = std::fs::canonicalize(config_dir).ok()?;
                path.strip_prefix(real).ok().map(Path::to_path_buf)
            });
        match relative {
            Some(relative) if !relative.as_os_str().is_empty() => relative.display().to_string(),
            _ => path.display().to_string(),
        }
    }

    /// Whether `key` can be written through this writer, with the reason
    /// when not ([`SettingError::Locked`]'s reason).
    pub fn writability(&self, snapshot: &Snapshot, key: &KeyPath) -> Writability {
        // The lock does not depend on the value: the winner's literal, or
        // the main file for an insertion, must be editable.
        match self.locate(snapshot, key) {
            Err(SettingError::Locked { reason, .. }) => Writability::Locked(reason),
            Err(e) => Writability::Locked(e.to_string()),
            Ok(Located::Literal { file, line, .. }) => match self.literal_site(&file, line, key) {
                Ok(_) => Writability::Writable,
                Err(SettingError::Locked { reason, .. }) => Writability::Locked(reason),
                Err(e) => Writability::Locked(e.to_string()),
            },
            Ok(Located::Insert) => match self.insertion_target(snapshot, key) {
                Ok(_) => Writability::Writable,
                Err(SettingError::Locked { reason, .. }) => Writability::Locked(reason),
                Err(e) => Writability::Locked(e.to_string()),
            },
        }
    }

    /// The value `key` would have after a reset: the next item of the
    /// winner's chain, else the built-in (for a winner outside the main
    /// file, which a reset cannot change: the current value).
    pub fn reset_value(&self, snapshot: &Snapshot, key: &KeyPath) -> Option<Value> {
        match snapshot.resolved(key) {
            Some(resolved) if self.is_main_origin(snapshot, &resolved.origin.file) => {
                Some(self.next_value(resolved, key))
            }
            _ => snapshot.get(key).cloned(),
        }
    }

    /// Writes `value` to `key` (module documentation); `mark` gets every
    /// written file and its new content hash (for the echo marks).
    pub fn set(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
        value: &Value,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) -> Result<WriteOutcome, SettingError> {
        self.change(snapshot, key, Some(value), mark)
            .map(|(outcome, _)| outcome)
    }

    /// Removes the winning literal of `key` (nothing when the value comes
    /// from the defaults or the built-in); a computed winner stays locked.
    pub fn reset(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) -> Result<WriteOutcome, SettingError> {
        self.change(snapshot, key, None, mark)
            .map(|(outcome, _)| outcome)
    }

    /// [`DataFileWriter::set`] (`Some`) or [`DataFileWriter::reset`]
    /// (`None`), also giving the generation the writer evaluated from the
    /// new files (to check the write, or after a conflict), so that a
    /// settings source installs it instead of evaluating the same files
    /// again.
    pub(crate) fn change(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
        value: Option<&Value>,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) -> Result<(WriteOutcome, Option<Snapshot>), SettingError> {
        let op = match value {
            Some(value) => {
                if self.api.catalogue.get(key).is_none() {
                    return Err(SettingError::UnknownKey(key.to_string()));
                }
                let value = self
                    .api
                    .catalogue
                    .check(key, value)
                    .map_err(SettingError::Type)?;
                Op::Set(value)
            }
            None => Op::Reset,
        };
        self.write(snapshot, key, op, mark)
    }

    fn locked(&self, key: &KeyPath, reason: String) -> SettingError {
        SettingError::Locked {
            key: key.to_string(),
            reason,
        }
    }

    /// Whether `op` is refused (an error) or would change nothing, decided
    /// from the snapshot (no lock; only a winner outside the main file reads
    /// its file, to tell "Set in" from "Set by code in").
    fn is_noop(&self, snapshot: &Snapshot, key: &KeyPath, op: &Op) -> Result<bool, SettingError> {
        Ok(match (self.locate(snapshot, key)?, op) {
            (Located::Literal { resolved, .. }, Op::Set(value)) => *value == resolved.value,
            (Located::Literal { .. }, Op::Reset) => false,
            (Located::Insert, Op::Set(value)) => snapshot.get(key) == Some(value),
            (Located::Insert, Op::Reset) => true,
        })
    }

    /// The write under the lock, with one re-resolution after a conflict;
    /// the generation evaluated on the way, if any.
    fn write(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
        op: Op,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) -> Result<(WriteOutcome, Option<Snapshot>), SettingError> {
        // Refusals and no-ops need neither the lock nor the files.
        if self.is_noop(snapshot, key, &op)? {
            return Ok((WriteOutcome::Unchanged, None));
        }
        let lock = SettingsLock::acquire(&self.locations, LOCK_TIMEOUT)
            .map_err(|e| SettingError::Write(format!("{e}; nothing was saved")))?;
        let Some(prepared) = self.prepare(snapshot, key, &op)? else {
            return Ok((WriteOutcome::Unchanged, None));
        };
        let path = match self.commit(&lock, snapshot, key, prepared, mark) {
            Err(CommitError::Conflict(path)) => path,
            Err(CommitError::Failed(e)) => return Err(e),
            Ok((outcome, after)) => return Ok((outcome, Some(after))),
        };
        let conflict = |path: &Path| SettingError::Conflict {
            file: self.display_path(path),
        };

        // Spec 6.4: re-scan and re-resolve once; the change applies only
        // while the key still has the value the caller saw.
        log::info!(
            "{} changed on disk while {key} was written; resolving again",
            self.display_path(&path)
        );
        let fresh = self.evaluate(Some(snapshot));
        if let Op::Set(value) = &op
            && fresh.get(key) == Some(value)
        {
            return Ok((WriteOutcome::Unchanged, Some(fresh)));
        }
        if fresh.get(key) != snapshot.get(key) {
            return Err(conflict(&path));
        }
        let Some(prepared) = self.prepare(&fresh, key, &op)? else {
            return Ok((WriteOutcome::Unchanged, Some(fresh)));
        };
        match self.commit(&lock, &fresh, key, prepared, mark) {
            Err(CommitError::Conflict(path)) => Err(conflict(&path)),
            Err(CommitError::Failed(e)) => Err(e),
            Ok((outcome, after)) => Ok((outcome, Some(after))),
        }
    }

    /// Resolves the winner of `key` to a literal in the main file, or to an
    /// insertion into main; locks for everything else (a winner in a module
    /// or helper, computed code, an uneditable file).
    fn locate<'s>(
        &self,
        snapshot: &'s Snapshot,
        key: &KeyPath,
    ) -> Result<Located<'s>, SettingError> {
        let desc = self
            .api
            .catalogue
            .get(key)
            .ok_or_else(|| SettingError::UnknownKey(key.to_string()))?;
        if self.locations.safe_mode {
            return Err(self.locked(key, SAFE_MODE_REASON.to_owned()));
        }
        if desc.storage == Storage::State {
            return Err(self.locked(
                key,
                "a state key: programs keep it in the state file".to_owned(),
            ));
        }
        if desc.secret {
            return Err(self.locked(
                key,
                "a secret: secret values are never written to settings files".to_owned(),
            ));
        }
        let Some(resolved) = snapshot.resolved(key) else {
            return Ok(Located::Insert);
        };
        let origin = &resolved.origin;
        match origin.kind {
            LayerKind::Builtin | LayerKind::Defaults | LayerKind::ModeDefaults => {
                return Ok(Located::Insert);
            }
            LayerKind::Runtime => {
                return Err(self.locked(key, "set at run time".to_owned()));
            }
            LayerKind::Module | LayerKind::Main => {}
        }
        let file = origin.file.to_path_buf();
        let display = self.display_path(&file);
        if !self.is_user_path(&file) {
            return Err(self.locked(
                key,
                format!("set in {display}, outside the configuration directory"),
            ));
        }
        if let Some((planned, FileStatus::ReusedLastGood { error, .. })) = snapshot
            .generation()
            .files
            .iter()
            .find(|(planned, _)| planned.rank == origin.rank)
        {
            return Err(self.locked(
                key,
                format!(
                    "{} failed to load ({error}); its last good settings are kept until it is fixed",
                    self.display_path(&planned.path)
                ),
            ));
        }
        let Some(line) = origin.line else {
            return Err(self.locked(key, format!("Set by code in {display}")));
        };
        if !self.is_main_origin(snapshot, &file) {
            // Only the main file is written, and it ranks below the modules
            // and below a helper's own writes: a literal here cannot be
            // overridden from the main file.
            let reason = if self.is_code_site(&file, line, key) {
                format!("Set by code in {display}:{line}")
            } else {
                format!("Set in {display}")
            };
            return Err(self.locked(key, reason));
        }
        Ok(Located::Literal {
            resolved,
            file,
            line,
        })
    }

    /// Whether `file`, the origin of a write, is the user's main file itself
    /// (not a module, and not a helper that the main file requires: a
    /// helper's origin is its own path).
    fn is_main_origin(&self, snapshot: &Snapshot, file: &Path) -> bool {
        let main = self.main_file();
        if file == main {
            return true;
        }
        let real = std::fs::canonicalize(file).ok();
        snapshot
            .generation()
            .files
            .iter()
            .map(|(planned, _)| planned)
            .filter(|planned| planned.kind == LayerKind::Main)
            .any(|planned| {
                planned.path == file
                    || planned.real_path == file
                    || real
                        .as_deref()
                        .is_some_and(|real| planned.real_path == real)
            })
    }

    /// Whether `path` lies in the user's layer: inside `$CFG`, or the
    /// override's main file or its module directory. A helper's origin is
    /// its real path, so the directories' real paths count too (a `$CFG`
    /// that is a symlink).
    fn is_user_path(&self, path: &Path) -> bool {
        let under = |dir: &Path| {
            path.starts_with(dir)
                || std::fs::canonicalize(dir).is_ok_and(|real| path.starts_with(real))
        };
        if under(&self.locations.config_dir) {
            return true;
        }
        let Some(main) = self.plan().main_override else {
            return false;
        };
        let mut module_dir = main.clone().into_os_string();
        module_dir.push(".d");
        path == main || under(Path::new(&module_dir))
    }

    /// Reads `path` for an edit and checks that it can be written.
    fn read_editable(&self, key: &KeyPath, path: &Path) -> Result<FileSnapshot, SettingError> {
        let display = self.display_path(path);
        let base = read_for_edit(path)
            .map_err(|e| self.locked(key, format!("{display} cannot be read: {e}")))?;
        let writable = if base.exists {
            rustix::fs::access(&base.target, rustix::fs::Access::WRITE_OK).is_ok()
        } else {
            // A new file: its directory, when it exists, must take it.
            match base.target.parent() {
                Some(dir) if dir.exists() => {
                    rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
                }
                _ => true,
            }
        };
        if !writable {
            return Err(self.locked(key, format!("{display} cannot be edited (no write access)")));
        }
        Ok(base)
    }

    /// Parses a file read for an edit.
    fn parse(&self, key: &KeyPath, base: &FileSnapshot) -> Result<Document, SettingError> {
        Document::parse_bytes(base.bytes.clone()).map_err(|e| {
            self.locked(
                key,
                format!("{} cannot be edited: {e}", self.display_path(&base.path)),
            )
        })
    }

    /// Whether the statement at `line` of `file` sets `key` by code rather
    /// than with a literal. A file that cannot be read or tokenized counts as
    /// a literal (the reason then only names the file).
    fn is_code_site(&self, file: &Path, line: u32, key: &KeyPath) -> bool {
        let Ok(base) = read_for_edit(file) else {
            return false;
        };
        let Ok(doc) = Document::parse_bytes(base.bytes) else {
            return false;
        };
        let callee = self.callee();
        let rules = key_rules_for(key);
        let leaves = Leaves(&self.api.catalogue);
        let query = SettingQuery {
            line,
            callee: &callee,
            path: &key.0,
            rules: &rules,
            leaves: &leaves,
        };
        !matches!(doc.find_setting(&query), Lookup::Literal(_))
    }

    /// The literal of `key` in the statement at `line` of `file`.
    fn literal_site(
        &self,
        file: &Path,
        line: u32,
        key: &KeyPath,
    ) -> Result<(FileSnapshot, Document, ValueSite), SettingError> {
        let base = self.read_editable(key, file)?;
        let doc = self.parse(key, &base)?;
        let callee = self.callee();
        let rules = key_rules_for(key);
        let leaves = Leaves(&self.api.catalogue);
        let query = SettingQuery {
            line,
            callee: &callee,
            path: &key.0,
            rules: &rules,
            leaves: &leaves,
        };
        match doc.find_setting(&query) {
            Lookup::Literal(site) => Ok((base, doc, site)),
            _ => Err(self.locked(
                key,
                format!("Set by code in {}:{line}", self.display_path(file)),
            )),
        }
    }

    /// The main file read for an insertion; locked while it fails to load.
    fn insertion_target(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
    ) -> Result<(FileSnapshot, Document), SettingError> {
        let main = self.main_file();
        let failure = snapshot
            .generation()
            .files
            .iter()
            .filter(|(planned, _)| planned.kind == LayerKind::Main)
            .find_map(|(_, status)| match status {
                FileStatus::Ok => None,
                FileStatus::ReusedLastGood { error, .. }
                | FileStatus::Skipped { error }
                | FileStatus::Refused { error } => Some(error.clone()),
            });
        if let Some(error) = failure {
            return Err(self.locked(
                key,
                format!(
                    "{} failed to load ({error}); fix it first",
                    self.display_path(&main)
                ),
            ));
        }
        let base = self.read_editable(key, &main)?;
        let doc = self.parse(key, &base)?;
        Ok((base, doc))
    }

    /// The value the next item of the chain gives (else the built-in).
    fn next_value(&self, resolved: &Resolved, key: &KeyPath) -> Value {
        match resolved.chain.first() {
            Some((value, _)) => value.clone(),
            None => self
                .api
                .catalogue
                .get(key)
                .map_or(Value::Nil, |desc| desc.default.clone()),
        }
    }

    /// Converts `value` to the editor's literal with the key's type.
    fn literal(
        &self,
        key: &KeyPath,
        value: &Value,
    ) -> Result<hypertk_luaedit::Literal, SettingError> {
        let desc = self
            .api
            .catalogue
            .get(key)
            .ok_or_else(|| SettingError::UnknownKey(key.to_string()))?;
        value
            .to_literal(&desc.ty)
            .map_err(|e| SettingError::Type(format!("{key}: {e}")))
    }

    /// The edit of one change, or `None` when there is nothing to write.
    fn prepare(
        &self,
        snapshot: &Snapshot,
        key: &KeyPath,
        op: &Op,
    ) -> Result<Option<Prepared>, SettingError> {
        match self.locate(snapshot, key)? {
            Located::Literal {
                resolved,
                file,
                line,
            } => {
                let next = self.next_value(resolved, key);
                let (base, doc, site) = self.literal_site(&file, line, key)?;
                let edit_error = |e: hypertk_luaedit::EditError| {
                    self.locked(
                        key,
                        format!("{} cannot be edited: {e}", self.display_path(&file)),
                    )
                };
                let (edit, outcome, expected) = match op {
                    Op::Set(value) if *value == resolved.value => return Ok(None),
                    Op::Set(value) if *value == next => (
                        doc.remove_field(&site).map_err(edit_error)?,
                        WriteOutcome::Removed { file, line },
                        next,
                    ),
                    Op::Set(value) => (
                        doc.replace_value(&site, &self.literal(key, value)?)
                            .map_err(edit_error)?,
                        WriteOutcome::Replaced { file, line },
                        value.clone(),
                    ),
                    Op::Reset => (
                        doc.remove_field(&site).map_err(edit_error)?,
                        WriteOutcome::Removed { file, line },
                        next,
                    ),
                };
                Ok(Some(Prepared {
                    base,
                    doc,
                    edit,
                    outcome,
                    expected,
                }))
            }
            Located::Insert => {
                let Op::Set(value) = op else {
                    return Ok(None);
                };
                if snapshot.get(key) == Some(value) {
                    return Ok(None);
                }
                let (base, doc) = self.insertion_target(snapshot, key)?;
                let rules = key_rules_for(key);
                let leaves = Leaves(&self.api.catalogue);
                let edit = doc
                    .insert_setting(
                        &self.callee(),
                        &key.0,
                        &self.literal(key, value)?,
                        &rules,
                        &leaves,
                    )
                    .map_err(|e| {
                        self.locked(
                            key,
                            format!("cannot insert into {}: {e}", self.display_path(&base.path)),
                        )
                    })?;
                Ok(Some(Prepared {
                    doc,
                    outcome: WriteOutcome::Inserted {
                        file: base.path.clone(),
                    },
                    base,
                    edit,
                    expected: value.clone(),
                }))
            }
        }
    }

    /// Writes a prepared edit under `lock`, checks the result by
    /// evaluating (the generation is returned), and rolls back when the key
    /// did not get its value.
    fn commit(
        &self,
        lock: &SettingsLock,
        snapshot: &Snapshot,
        key: &KeyPath,
        prepared: Prepared,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) -> Result<(WriteOutcome, Snapshot), CommitError> {
        let display = self.display_path(&prepared.base.path);
        let failed = |message: String| CommitError::Failed(SettingError::Write(message));
        let old = prepared.doc.text();
        let new = prepared
            .doc
            .apply(std::slice::from_ref(&prepared.edit))
            .map_err(|e| {
                failed(format!(
                    "the edit of {display} failed: {e}; nothing was saved"
                ))
            })?;
        hypertk_luaedit::verify(old, &new, std::slice::from_ref(&prepared.edit)).map_err(|e| {
            failed(format!(
                "the edit of {display} failed verification ({e}); nothing was saved"
            ))
        })?;
        if let Some(hook) = &self.before_write {
            hook(&prepared.base.path);
        }
        let hash = match write_atomic(lock, &prepared.base, new.as_bytes()) {
            Ok(hash) => hash,
            Err(WriteError::Conflict { .. }) => {
                return Err(CommitError::Conflict(prepared.base.path.clone()));
            }
            Err(e) => return Err(failed(format!("{e}; nothing was saved"))),
        };
        mark(&prepared.base.path, hash);

        // The key must now evaluate to the expected value.
        let after = self.evaluate(Some(snapshot));
        if after.get(key) == Some(&prepared.expected) {
            return Ok((prepared.outcome, after));
        }
        log::warn!(
            "{key}: the edit of {display} did not give {:?}; restoring the file",
            prepared.expected
        );
        self.roll_back(lock, &prepared, mark);
        Err(failed(format!(
            "the change of {key} did not take effect in {display}; the file was restored"
        )))
    }

    /// Writes the file's old content back (removes a file the write
    /// created).
    fn roll_back(
        &self,
        lock: &SettingsLock,
        prepared: &Prepared,
        mark: &mut dyn FnMut(&Path, ContentHash),
    ) {
        let path = &prepared.base.path;
        if !prepared.base.exists {
            if let Err(e) = std::fs::remove_file(&prepared.base.target) {
                log::error!("cannot remove {}: {e}", path.display());
            }
            return;
        }
        let result = read_for_edit(path)
            .and_then(|now| write_atomic(lock, &now, prepared.doc.text().as_bytes()));
        match result {
            Ok(hash) => mark(path, hash),
            Err(e) => log::error!("cannot restore {}: {e}", path.display()),
        }
    }
}

/// Why a commit did not write.
enum CommitError {
    /// The file changed on disk since it was read.
    Conflict(PathBuf),
    /// Anything else (final).
    Failed(SettingError),
}
