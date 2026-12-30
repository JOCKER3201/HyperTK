//! Per-file records, settling and assembly (spec 2.4-2.7, 3.1). HyperTK, no
//! upstream counterpart.
//!
//! A [`Recorder`] collects one generation's writes, list entries and list
//! operations per top-level file. A file that fails or is refused has its
//! record discarded and reuses the plain part of the previous generation's
//! record of the same path, or is skipped (refused) when there is none. The
//! reused values are visible to [`Recorder::staged`] from the failing
//! file's turn on, so the files above it read what will apply, and the
//! helpers a failing file required stay in [`Generation::required_paths`],
//! so that fixing a broken helper reloads. The settled [`Generation`]
//! resolves scalars (the highest rank wins, the later write within a file)
//! and assembles lists by their [`ListSpec`]:
//!
//! - Within one file ([`InFile`]): `Keep` keeps duplicates (both apply),
//!   `Replace` lets a later entry replace the earlier one with the same
//!   identity (at the later position), `MergeFields` merges them per field,
//!   and `Error` makes a duplicate an error of [`Recorder::entry`].
//! - Across files ([`Combine`]): the first entry of a file with an identity
//!   replaces every lower-rank entry with that identity (`Replace`), or is
//!   merged per field into the first of them, which keeps its position
//!   (`MergeFields`; further lower entries with that identity fold into the
//!   first in order; [`Assembled::merged_from`] lists every contributing
//!   origin, weakest first, and the entry's origin is the strongest).
//!   Entries without identity accumulate.
//! - Order ([`ListOrder`]): `LastWins` lists put lower ranks first,
//!   `FirstMatch` lists higher ranks first; a file's own entries keep their
//!   written order.
//! - `remove(list, identity)` drops the matching entries of lower ranks and
//!   the earlier matching entries of the same file; an entry matches when
//!   its identity has every field of the given identity with the same value.
//!   `reset_list(list)` drops every lower-rank entry and the earlier entries
//!   of the same file.
//!
//! Change detection ([`Generation::changed_keys`],
//! [`Generation::changed_lists`]) compares values and the place an origin
//! names (file, line and layer kind), not ranks or sequence numbers, which
//! shift whenever a module is added or removed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::paths::Program;
use crate::plan::{FileCheck, LayerKind, Plan, PlannedFile, Rank};
use crate::report::ConfigError;
use crate::value::{KeyPath, Value};

/// Where one write, entry or list operation was made.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    /// The absolute path: the planned path for a file's own code, the
    /// helper's real path for helper writes.
    pub file: Arc<Path>,
    /// The line Lua records for the call (where its argument starts).
    pub line: Option<u32>,
    /// The layer kind of the top-level file.
    pub kind: LayerKind,
    /// The rank of the top-level file.
    pub rank: Rank,
    /// Global order within the generation (unique; a reused record's
    /// origins get fresh numbers after the evaluated ones). Writes and
    /// entries order by `(rank, seq)`.
    pub seq: u64,
}

impl Origin {
    /// Same file, line and layer kind (ranks and seqs shift between generations).
    fn same_place(&self, other: &Origin) -> bool {
        self.file == other.file && self.line == other.line && self.kind == other.kind
    }
}

/// Canonical, normalised identity fields of a list entry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity(pub BTreeMap<String, String>);

impl Identity {
    /// True when `self` has every field of `pattern` with the same value.
    fn matches(&self, pattern: &Identity) -> bool {
        pattern
            .0
            .iter()
            .all(|(field, value)| self.0.get(field) == Some(value))
    }

    /// `{a = "x", b = "y"}` for messages.
    fn describe(&self) -> String {
        let fields: Vec<String> = self
            .0
            .iter()
            .map(|(field, value)| format!("{field} = {value:?}"))
            .collect();
        format!("{{ {} }}", fields.join(", "))
    }
}

/// One scalar write.
#[derive(Clone, Debug)]
pub struct Write {
    /// The key.
    pub key: KeyPath,
    /// The value as written.
    pub value: Value,
    /// Where.
    pub origin: Origin,
}

/// One list entry as written.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The canonical Lua list name.
    pub list: String,
    /// The fields in written order.
    pub fields: Vec<(String, Value)>,
    /// None: the entry has no identity and accumulates.
    pub identity: Option<Identity>,
    /// Where.
    pub origin: Origin,
}

impl Entry {
    /// A field holds a Lua function.
    pub fn has_callback(&self) -> bool {
        self.fields.iter().any(|(_, value)| !value.is_plain())
    }
}

/// A list operation.
#[derive(Clone, Debug)]
pub enum ListOp {
    /// `X.remove(list, identity)`.
    Remove {
        /// The canonical list name.
        list: String,
        /// The identity to match (a subset of the identity fields).
        identity: Identity,
        /// Where.
        origin: Origin,
    },
    /// `X.reset_list(list)`.
    Reset {
        /// The canonical list name.
        list: String,
        /// Where.
        origin: Origin,
    },
}

impl ListOp {
    fn list(&self) -> &str {
        match self {
            ListOp::Remove { list, .. } | ListOp::Reset { list, .. } => list,
        }
    }

    fn origin(&self) -> &Origin {
        match self {
            ListOp::Remove { origin, .. } | ListOp::Reset { origin, .. } => origin,
        }
    }

    fn origin_mut(&mut self) -> &mut Origin {
        match self {
            ListOp::Remove { origin, .. } | ListOp::Reset { origin, .. } => origin,
        }
    }
}

/// The order of an assembled list across files.
#[derive(Clone, Copy, Debug)]
pub enum ListOrder {
    /// Lower ranks first (later entries win).
    LastWins,
    /// Higher ranks first (the first match decides: permissions).
    FirstMatch,
}

/// What a higher-rank entry does to lower-rank entries with its identity.
#[derive(Clone, Copy, Debug)]
pub enum Combine {
    /// It replaces them.
    Replace,
    /// It is merged into them per field.
    MergeFields,
}

/// What a later entry does to an earlier one with its identity in the same file.
#[derive(Clone, Copy, Debug)]
pub enum InFile {
    /// Both are kept and both apply.
    Keep,
    /// The later replaces the earlier.
    Replace,
    /// They are merged per field.
    MergeFields,
    /// A duplicate is an error.
    Error,
}

/// One entry list's rules (spec 2.5). Defined by hyperwm-config, hyperde-config and the shell.
#[derive(Clone, Debug)]
pub struct ListSpec {
    /// Lua name: "binds", "window_rules", "services"
    pub name: &'static str,
    /// "window-rules"
    pub aliases: &'static [&'static str],
    /// The order across files.
    pub order: ListOrder,
    /// The rule across files.
    pub across: Combine,
    /// The rule within one file.
    pub in_file: InFile,
    /// The identity fields' names.
    pub identity_fields: &'static [&'static str],
    /// Ok(None) = no identity (accumulates).
    #[allow(clippy::type_complexity)]
    pub identity: fn(&[(String, Value)]) -> Result<Option<Identity>, String>,
    /// Parses a remove() argument table.
    pub parse_identity: fn(&Value) -> Result<Identity, String>,
}

impl ListSpec {
    fn is_named(&self, list: &str) -> bool {
        self.name == list || self.aliases.contains(&list)
    }
}

/// Everything one top-level file did.
#[derive(Clone, Debug)]
pub struct FileRecord {
    /// The file.
    pub file: PlannedFile,
    /// Scalar writes in order.
    pub writes: Vec<Write>,
    /// List entries in order.
    pub entries: Vec<Entry>,
    /// List operations in order.
    pub ops: Vec<ListOp>,
    /// Helpers it required.
    pub required: Vec<PathBuf>,
    /// Handlers and timers registered (HyperWM).
    pub callbacks: u32,
}

impl FileRecord {
    fn new(file: PlannedFile) -> FileRecord {
        FileRecord {
            file,
            writes: Vec::new(),
            entries: Vec::new(),
            ops: Vec::new(),
            required: Vec::new(),
            callbacks: 0,
        }
    }

    /// Without Function values, callbacks = 0.
    pub fn plain_part(&self) -> FileRecord {
        FileRecord {
            file: self.file.clone(),
            writes: self
                .writes
                .iter()
                .filter(|write| write.value.is_plain())
                .cloned()
                .collect(),
            entries: self
                .entries
                .iter()
                .filter(|entry| !entry.has_callback())
                .cloned()
                .collect(),
            ops: self.ops.clone(),
            required: self.required.clone(),
            callbacks: 0,
        }
    }

    /// Lua callbacks the plain part loses: handlers and timers, entries
    /// with a function, writes of a function.
    fn callback_count(&self) -> u32 {
        let entries = self.entries.iter().filter(|e| e.has_callback()).count();
        let writes = self.writes.iter().filter(|w| !w.value.is_plain()).count();
        self.callbacks
            .saturating_add(u32::try_from(entries + writes).unwrap_or(u32::MAX))
    }

    /// Moves a reused record to `file`'s rank and kind, and gives its
    /// origins fresh sequence numbers after `last_seq` (in their old order;
    /// origins that shared a number keep sharing one), so that sequence
    /// numbers stay unique within the new generation.
    fn retarget(&mut self, file: &PlannedFile, last_seq: &mut u64) {
        let mut origins: Vec<&mut Origin> = self
            .writes
            .iter_mut()
            .map(|w| &mut w.origin)
            .chain(self.entries.iter_mut().map(|e| &mut e.origin))
            .chain(self.ops.iter_mut().map(ListOp::origin_mut))
            .collect();
        origins.sort_by_key(|origin| origin.seq);
        let mut previous_old: Option<u64> = None;
        for origin in origins {
            if previous_old != Some(origin.seq) {
                previous_old = Some(origin.seq);
                *last_seq += 1;
            }
            origin.seq = *last_seq;
            origin.rank = file.rank;
            origin.kind = file.kind;
        }
        self.file = file.clone();
    }
}

/// How a planned file settled.
#[derive(Clone, Debug)]
pub enum FileStatus {
    /// Evaluated without error.
    Ok,
    /// Failed; the previous generation's plain record applies.
    ReusedLastGood {
        /// Why it failed.
        error: ConfigError,
        /// Lua callbacks inactive until the file is fixed.
        dropped_callbacks: u32,
    },
    /// Failed without a previous record.
    Skipped {
        /// Why it failed.
        error: ConfigError,
    },
    /// Refused by the file checks; not evaluated.
    Refused {
        /// Why.
        error: ConfigError,
    },
}

enum Outcome {
    Ok(FileRecord),
    Failed(ConfigError),
}

/// Collects one generation's writes per file. Not Send needed; holds no Lua values.
///
/// It is `Send` (it holds no Lua values). Calls outside a file
/// ([`Recorder::begin_file`] .. `end_file_*`) are ignored with a logged
/// error, or return an error where the method returns a `Result`.
pub struct Recorder {
    program: Program,
    files: Vec<PlannedFile>,
    plan_errors: Vec<ConfigError>,
    lists: Vec<ListSpec>,
    seq: u64,
    current: Option<FileRecord>,
    outcomes: Vec<(PlannedFile, Outcome)>,
    /// Effective values of the files that succeeded so far and of the
    /// records that failed or refused files reuse, with the file's rank.
    committed: HashMap<KeyPath, (Rank, Value)>,
    /// The last file path handed out in an origin, shared.
    last_file: Option<Arc<Path>>,
    stray_errors: Vec<ConfigError>,
    /// The id of the generation this one replaces.
    previous_id: Option<u64>,
    /// The previous generation's plain records that a failed or refused
    /// file of the same discovered path reuses, with the Lua callbacks they
    /// lack.
    reusable: HashMap<PathBuf, (FileRecord, u32)>,
    /// Paths whose reused record is already visible to `staged`.
    reuse_staged: HashSet<PathBuf>,
    /// Helpers that failed files required before they failed.
    failed_required: Vec<PathBuf>,
}

const OUTSIDE_FILE: &str = "no settings file is being evaluated";
const NOT_FINISHED: &str = "the evaluation of the file did not finish";

impl Recorder {
    /// A recorder for the files of `plan` and the entry lists `lists`.
    ///
    /// `previous` is the generation this one replaces (None at startup): a
    /// file that fails or is refused reuses the plain part of its record of
    /// the same path (spec 3.1), and [`Recorder::staged`] sees the reused
    /// values from the failing file's turn on.
    pub fn new(plan: &Plan, lists: &[ListSpec], previous: Option<&Generation>) -> Recorder {
        Recorder {
            program: plan.program,
            files: plan.files.clone(),
            plan_errors: plan.errors().to_vec(),
            lists: lists.to_vec(),
            seq: 0,
            current: None,
            outcomes: Vec::new(),
            committed: HashMap::new(),
            last_file: None,
            stray_errors: Vec::new(),
            previous_id: previous.map(|generation| generation.id),
            reusable: previous.map(reusable_records).unwrap_or_default(),
            reuse_staged: HashSet::new(),
            failed_required: Vec::new(),
        }
    }

    /// Starts the record of a top-level file. An unfinished previous file
    /// counts as failed. The records that refused files of lower ranks
    /// reuse become visible to [`Recorder::staged`] (refused files are
    /// never begun).
    pub fn begin_file(&mut self, file: &PlannedFile) {
        if let Some(record) = self.current.take() {
            let error = ConfigError {
                file: Some(record.file.path.clone()),
                line: None,
                message: NOT_FINISHED.to_owned(),
            };
            self.fail_record(record, error);
        }
        let refused: Vec<(PathBuf, Rank)> = self
            .files
            .iter()
            .filter(|planned| planned.rank < file.rank)
            .filter(|planned| matches!(planned.check, FileCheck::Refused(_)))
            .map(|planned| (planned.path.clone(), planned.rank))
            .collect();
        for (path, rank) in refused {
            self.stage_reused(&path, rank);
        }
        self.current = Some(FileRecord::new(file.clone()));
    }

    /// Settles `record` as failed: its writes are discarded, the helpers it
    /// required stay watched, and the record its path reuses becomes
    /// visible to `staged` at its rank.
    fn fail_record(&mut self, record: FileRecord, error: ConfigError) {
        for path in &record.required {
            if !self.failed_required.contains(path) {
                self.failed_required.push(path.clone());
            }
        }
        self.stage_reused(&record.file.path, record.file.rank);
        self.outcomes.push((record.file, Outcome::Failed(error)));
    }

    /// Makes the writes of the record that `path` reuses visible to
    /// `staged`, at `rank` (the rank the reused record takes).
    fn stage_reused(&mut self, path: &Path, rank: Rank) {
        if self.reuse_staged.contains(path) {
            return;
        }
        let Some((record, _)) = self.reusable.get(path) else {
            return;
        };
        for write in &record.writes {
            commit(&mut self.committed, &write.key, rank, &write.value);
        }
        self.reuse_staged.insert(path.to_path_buf());
    }

    /// Next seq for a write at file:line of the current top-level file's rank.
    ///
    /// Outside a file the origin has the runtime layer's kind and rank.
    pub fn origin(&mut self, file: &Path, line: Option<u32>) -> Origin {
        self.seq += 1;
        let (kind, rank) = match &self.current {
            Some(record) => (record.file.kind, record.file.rank),
            None => (LayerKind::Runtime, Rank::RUNTIME),
        };
        let shared = match &self.last_file {
            Some(last) if **last == *file => last.clone(),
            _ => {
                let shared: Arc<Path> = Arc::from(file);
                self.last_file = Some(shared.clone());
                shared
            }
        };
        Origin {
            file: shared,
            line,
            kind,
            rank,
            seq: self.seq,
        }
    }

    /// Records a scalar write of the current file.
    pub fn write(&mut self, key: KeyPath, value: Value, origin: Origin) {
        match self.current.as_mut() {
            Some(record) => record.writes.push(Write { key, value, origin }),
            None => log::error!("write of '{key}' ignored: {OUTSIDE_FILE}"),
        }
    }

    fn spec(&self, list: &str) -> Result<&ListSpec, String> {
        self.lists
            .iter()
            .find(|spec| spec.is_named(list))
            .ok_or_else(|| format!("unknown list '{list}'"))
    }

    /// Identity computed by the list's spec.
    ///
    /// Errors: an unknown list, the spec's identity error, and a duplicate
    /// in one file of a list whose in-file rule is [`InFile::Error`].
    pub fn entry(
        &mut self,
        list: &str,
        fields: Vec<(String, Value)>,
        origin: Origin,
    ) -> Result<(), String> {
        let spec = self.spec(list)?;
        let (name, in_file) = (spec.name, spec.in_file);
        let identity = (spec.identity)(&fields)?;
        let record = self
            .current
            .as_mut()
            .ok_or_else(|| OUTSIDE_FILE.to_owned())?;
        if let (InFile::Error, Some(id)) = (in_file, &identity)
            && live_in_record(record, name, id)
        {
            return Err(format!("duplicate {name} entry {}", id.describe()));
        }
        record.entries.push(Entry {
            list: name.to_owned(),
            fields,
            identity,
            origin,
        });
        Ok(())
    }

    /// `X.remove(list, identity)`: an unknown list, an identity the spec
    /// cannot parse, an empty identity or an unknown identity field is an
    /// error, and nothing is removed.
    pub fn remove(&mut self, list: &str, identity: &Value, origin: Origin) -> Result<(), String> {
        let spec = self.spec(list)?;
        let name = spec.name;
        let parsed = (spec.parse_identity)(identity)?;
        if parsed.0.is_empty() {
            return Err(format!(
                "remove(\"{name}\", ...) needs at least one identity field"
            ));
        }
        if let Some(field) = parsed
            .0
            .keys()
            .find(|field| !spec.identity_fields.contains(&field.as_str()))
        {
            return Err(format!("{name}: unknown identity field '{field}'"));
        }
        let record = self
            .current
            .as_mut()
            .ok_or_else(|| OUTSIDE_FILE.to_owned())?;
        record.ops.push(ListOp::Remove {
            list: name.to_owned(),
            identity: parsed,
            origin,
        });
        Ok(())
    }

    /// `X.reset_list(list)`: an unknown list is an error.
    pub fn reset_list(&mut self, list: &str, origin: Origin) -> Result<(), String> {
        let name = self.spec(list)?.name;
        let record = self
            .current
            .as_mut()
            .ok_or_else(|| OUTSIDE_FILE.to_owned())?;
        record.ops.push(ListOp::Reset {
            list: name.to_owned(),
            origin,
        });
        Ok(())
    }

    /// Records a helper the current file required.
    pub fn required(&mut self, path: PathBuf) {
        match self.current.as_mut() {
            Some(record) => {
                if !record.required.contains(&path) {
                    record.required.push(path);
                }
            }
            None => log::error!("required helper {} ignored: {OUTSIDE_FILE}", path.display()),
        }
    }

    /// Counts a handler or timer of the current file.
    pub fn callback_registered(&mut self) {
        match self.current.as_mut() {
            Some(record) => record.callbacks = record.callbacks.saturating_add(1),
            None => log::error!("callback ignored: {OUTSIDE_FILE}"),
        }
    }

    /// Effective value so far (get_config during evaluation).
    ///
    /// The current file's latest write of the key, else the value of the
    /// strongest file that succeeded so far or whose reused record applies
    /// (a failed file from its turn on, a refused file once a higher file
    /// begins); None means the built-in.
    pub fn staged(&self, key: &KeyPath) -> Option<&Value> {
        if let Some(record) = &self.current
            && let Some(write) = record.writes.iter().rev().find(|w| &w.key == key)
        {
            return Some(&write.value);
        }
        self.committed.get(key).map(|(_, value)| value)
    }

    /// Ends the current file successfully; its writes become visible to
    /// [`Recorder::staged`].
    pub fn end_file_ok(&mut self) {
        match self.current.take() {
            Some(record) => {
                let rank = record.file.rank;
                for write in &record.writes {
                    commit(&mut self.committed, &write.key, rank, &write.value);
                }
                self.outcomes
                    .push((record.file.clone(), Outcome::Ok(record)));
            }
            None => log::error!("end_file_ok ignored: {OUTSIDE_FILE}"),
        }
    }

    /// Discards the current file's record. The helpers it required stay in
    /// [`Generation::required_paths`] (through
    /// [`Generation::failed_required`]), and the record its path reuses
    /// from the previous generation, if any, becomes visible to
    /// [`Recorder::staged`].
    pub fn end_file_failed(&mut self, error: ConfigError) {
        match self.current.take() {
            Some(record) => self.fail_record(record, error),
            None => {
                log::error!("end_file_failed outside a file: {error}");
                self.stray_errors.push(error);
            }
        }
    }

    /// Settles failed files (reuse the previous plain record of the same path, else skip).
    ///
    /// A failed file, a planned file that was never begun and a refused
    /// file reuse the plain part of the previous generation's record of the
    /// same path when there is one ([`FileStatus::ReusedLastGood`]);
    /// otherwise a failed or never begun file is [`FileStatus::Skipped`]
    /// and a refused one [`FileStatus::Refused`]. The errors are the plan's
    /// errors, then one per file that did not settle `Ok`, in plan order.
    pub fn finish(mut self) -> Generation {
        if let Some(record) = self.current.take() {
            let error = ConfigError {
                file: Some(record.file.path.clone()),
                line: None,
                message: NOT_FINISHED.to_owned(),
            };
            self.fail_record(record, error);
        }
        let mut errors = self.plan_errors;
        errors.append(&mut self.stray_errors);
        let mut last_seq = self.seq;
        let mut outcomes: Vec<Option<(PlannedFile, Outcome)>> =
            self.outcomes.into_iter().map(Some).collect();
        let mut files = Vec::with_capacity(self.files.len());
        let mut records = Vec::new();

        for planned in &self.files {
            // The last outcome for this path counts.
            let outcome = outcomes
                .iter_mut()
                .rev()
                .find(|o| {
                    o.as_ref()
                        .is_some_and(|(file, _)| file.path == planned.path)
                })
                .and_then(Option::take)
                .map(|(_, outcome)| outcome);
            // Earlier outcomes of the same path are dropped.
            for slot in outcomes.iter_mut() {
                if slot
                    .as_ref()
                    .is_some_and(|(file, _)| file.path == planned.path)
                {
                    *slot = None;
                }
            }
            let status = if let FileCheck::Refused(reason) = &planned.check {
                let error = ConfigError {
                    file: Some(planned.path.clone()),
                    line: None,
                    message: format!("refused: {reason}"),
                };
                match self.reusable.get(&planned.path) {
                    Some(found) => reuse(
                        planned,
                        error,
                        found,
                        &mut last_seq,
                        &mut records,
                        &mut errors,
                    ),
                    None => {
                        errors.push(error.clone());
                        FileStatus::Refused { error }
                    }
                }
            } else {
                match outcome {
                    Some(Outcome::Ok(mut record)) => {
                        record.file = planned.clone();
                        records.push(record);
                        FileStatus::Ok
                    }
                    other => {
                        let error = match other {
                            Some(Outcome::Failed(error)) => error,
                            _ => ConfigError {
                                file: Some(planned.path.clone()),
                                line: None,
                                message: "the file was not evaluated".to_owned(),
                            },
                        };
                        match self.reusable.get(&planned.path) {
                            Some(found) => reuse(
                                planned,
                                error,
                                found,
                                &mut last_seq,
                                &mut records,
                                &mut errors,
                            ),
                            None => {
                                errors.push(error.clone());
                                FileStatus::Skipped { error }
                            }
                        }
                    }
                }
            };
            files.push((planned.clone(), status));
        }

        // Files begun outside the plan keep their outcome, without reuse.
        for (file, outcome) in outcomes.into_iter().flatten() {
            let status = match outcome {
                Outcome::Ok(record) => {
                    records.push(record);
                    FileStatus::Ok
                }
                Outcome::Failed(error) => {
                    errors.push(error.clone());
                    FileStatus::Skipped { error }
                }
            };
            files.push((file, status));
        }

        Generation {
            id: self.previous_id.map_or(1, |id| id.saturating_add(1)),
            program: self.program,
            files,
            records,
            failed_required: self.failed_required,
            errors,
        }
    }
}

/// Makes `value` the staged value of `key` unless a stronger file set it
/// (within one file the later write wins).
fn commit(
    committed: &mut HashMap<KeyPath, (Rank, Value)>,
    key: &KeyPath,
    rank: Rank,
    value: &Value,
) {
    match committed.get_mut(key) {
        Some(slot) if slot.0 > rank => {}
        Some(slot) => *slot = (rank, value.clone()),
        None => {
            committed.insert(key.clone(), (rank, value.clone()));
        }
    }
}

/// The plain records of `generation` that a failed or refused file of the
/// same discovered path may reuse: those of files that settled `Ok` (with
/// the Lua callbacks the plain part lacks) or `ReusedLastGood` (with the
/// count that status carried).
fn reusable_records(generation: &Generation) -> HashMap<PathBuf, (FileRecord, u32)> {
    let mut out = HashMap::new();
    for (file, status) in &generation.files {
        let Some(record) = generation
            .records
            .iter()
            .find(|record| record.file.path == file.path)
        else {
            continue;
        };
        let dropped = match status {
            FileStatus::Ok => record.callback_count(),
            FileStatus::ReusedLastGood {
                dropped_callbacks, ..
            } => *dropped_callbacks,
            FileStatus::Skipped { .. } | FileStatus::Refused { .. } => continue,
        };
        out.entry(file.path.clone())
            .or_insert_with(|| (record.plain_part(), dropped));
    }
    out
}

/// Reuses `found` (a previous plain record and the Lua callbacks it lacks)
/// for `planned`, which failed or was refused with `error`.
fn reuse(
    planned: &PlannedFile,
    error: ConfigError,
    found: &(FileRecord, u32),
    last_seq: &mut u64,
    records: &mut Vec<FileRecord>,
    errors: &mut Vec<ConfigError>,
) -> FileStatus {
    let (record, dropped) = found;
    let mut plain = record.clone();
    plain.retarget(planned, last_seq);
    records.push(plain);
    let mut reported = error.clone();
    reported.message.push_str("; last good settings kept");
    if *dropped > 0 {
        reported.message.push_str(&format!(
            ", {dropped} Lua callback{} inactive until fixed",
            if *dropped == 1 { "" } else { "s" }
        ));
    }
    errors.push(reported);
    FileStatus::ReusedLastGood {
        error,
        dropped_callbacks: *dropped,
    }
}

/// Whether `record` has a live entry of `list` with identity `id` (after
/// its own remove and reset operations).
fn live_in_record(record: &FileRecord, list: &str, id: &Identity) -> bool {
    enum Item<'a> {
        Entry(&'a Identity),
        Op(&'a ListOp),
    }
    let mut items: Vec<(u64, Item)> = Vec::new();
    for entry in record.entries.iter().filter(|e| e.list == list) {
        if let Some(identity) = &entry.identity {
            items.push((entry.origin.seq, Item::Entry(identity)));
        }
    }
    for op in record.ops.iter().filter(|op| op.list() == list) {
        items.push((op.origin().seq, Item::Op(op)));
    }
    items.sort_by_key(|(seq, _)| *seq);
    let mut live: Vec<&Identity> = Vec::new();
    for (_, item) in items {
        match item {
            Item::Entry(identity) => live.push(identity),
            Item::Op(ListOp::Remove { identity, .. }) => live.retain(|l| !l.matches(identity)),
            Item::Op(ListOp::Reset { .. }) => live.clear(),
        }
    }
    live.contains(&id)
}

/// A resolved scalar.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// The effective value as written.
    pub value: Value,
    /// The winning write's origin.
    pub origin: Origin,
    /// Overridden writes, strongest first.
    pub chain: Vec<(Value, Origin)>,
}

/// One entry of an assembled list.
#[derive(Clone, Debug)]
pub struct Assembled {
    /// The entry (merged for merge lists; the origin is the strongest).
    pub entry: Entry,
    /// For MergeFields: every origin that contributed.
    ///
    /// Weakest first; a single entry lists its own origin.
    pub merged_from: Vec<Origin>,
}

/// One settled generation. Send + Sync.
#[derive(Clone, Debug)]
pub struct Generation {
    /// 1 for the first generation, then counting up.
    pub id: u64,
    /// The program.
    pub program: Program,
    /// Every planned file and how it settled, in plan order.
    pub files: Vec<(PlannedFile, FileStatus)>,
    /// The records that apply (Ok and reused), in rank order.
    pub records: Vec<FileRecord>,
    /// Helpers that files which failed in this generation required before
    /// they failed (their records are discarded). [`Generation::required_paths`]
    /// includes them, so that fixing a broken helper reloads (spec 2.3, 3.5).
    pub failed_required: Vec<PathBuf>,
    /// Every error of the generation.
    pub errors: Vec<ConfigError>,
}

impl Generation {
    /// The records sorted by rank (stable).
    fn ordered_records(&self) -> Vec<&FileRecord> {
        let mut records: Vec<&FileRecord> = self.records.iter().collect();
        records.sort_by_key(|record| record.file.rank);
        records
    }

    /// Every write, weakest first: by rank, then in written order.
    fn ordered_writes(&self) -> Vec<&Write> {
        let mut writes: Vec<&Write> = self.records.iter().flat_map(|r| r.writes.iter()).collect();
        writes.sort_by_key(|write| (write.origin.rank, write.origin.seq));
        writes
    }

    /// The effective value of `key` with its origin and chain; None means
    /// no file set it (the built-in applies).
    pub fn resolve(&self, key: &KeyPath) -> Option<Resolved> {
        let writes: Vec<&Write> = self
            .ordered_writes()
            .into_iter()
            .filter(|write| &write.key == key)
            .collect();
        resolved_from(&writes)
    }

    /// Every key set by some file, resolved.
    pub fn scalars(&self) -> BTreeMap<KeyPath, Resolved> {
        let mut by_key: BTreeMap<&KeyPath, Vec<&Write>> = BTreeMap::new();
        for write in self.ordered_writes() {
            by_key.entry(&write.key).or_default().push(write);
        }
        by_key
            .into_iter()
            .filter_map(|(key, writes)| resolved_from(&writes).map(|r| (key.clone(), r)))
            .collect()
    }

    /// The assembled list of `spec` (rules in the module documentation).
    pub fn assemble(&self, spec: &ListSpec) -> Vec<Assembled> {
        struct Item {
            /// The file whose segment holds the item (ordering).
            segment: usize,
            /// The latest file that contributed.
            last_file: usize,
            assembled: Assembled,
        }
        enum Step<'a> {
            Entry(&'a Entry),
            Op(&'a ListOp),
        }
        fn identity_of(item: &Item) -> Option<&Identity> {
            item.assembled.entry.identity.as_ref()
        }
        fn merge_fields(fields: &mut Vec<(String, Value)>, from: &[(String, Value)]) {
            for (name, value) in from {
                match fields.iter_mut().find(|(existing, _)| existing == name) {
                    Some(slot) => slot.1 = value.clone(),
                    None => fields.push((name.clone(), value.clone())),
                }
            }
        }
        fn merge(item: &mut Item, entry: &Entry, file: usize) {
            merge_fields(&mut item.assembled.entry.fields, &entry.fields);
            item.assembled.entry.origin = entry.origin.clone();
            item.assembled.merged_from.push(entry.origin.clone());
            item.last_file = file;
        }
        fn absorb(item: &mut Item, other: Item) {
            merge_fields(
                &mut item.assembled.entry.fields,
                &other.assembled.entry.fields,
            );
            item.assembled.entry.origin = other.assembled.entry.origin;
            item.assembled
                .merged_from
                .extend(other.assembled.merged_from);
            item.last_file = item.last_file.max(other.last_file);
        }
        let new_item = |entry: &Entry, file: usize| Item {
            segment: file,
            last_file: file,
            assembled: Assembled {
                entry: entry.clone(),
                merged_from: vec![entry.origin.clone()],
            },
        };

        let mut acc: Vec<Item> = Vec::new();
        for (file, record) in self.ordered_records().into_iter().enumerate() {
            let mut steps: Vec<(u64, Step)> = Vec::new();
            for entry in record.entries.iter().filter(|e| spec.is_named(&e.list)) {
                steps.push((entry.origin.seq, Step::Entry(entry)));
            }
            for op in record.ops.iter().filter(|op| spec.is_named(op.list())) {
                steps.push((op.origin().seq, Step::Op(op)));
            }
            steps.sort_by_key(|(seq, _)| *seq);

            for (_, step) in steps {
                match step {
                    Step::Entry(entry) => {
                        let Some(id) = &entry.identity else {
                            acc.push(new_item(entry, file));
                            continue;
                        };
                        let own = acc.iter().position(|item| {
                            item.last_file == file && identity_of(item) == Some(id)
                        });
                        match own {
                            None => match spec.across {
                                Combine::Replace => {
                                    acc.retain(|item| identity_of(item) != Some(id));
                                    acc.push(new_item(entry, file));
                                }
                                Combine::MergeFields => {
                                    match acc.iter().position(|item| identity_of(item) == Some(id))
                                    {
                                        Some(first) => {
                                            // Further lower entries with this identity
                                            // (a list that keeps duplicates in a file)
                                            // fold into the first, in order.
                                            let mut index = first + 1;
                                            while index < acc.len() {
                                                if identity_of(&acc[index]) == Some(id) {
                                                    let other = acc.remove(index);
                                                    absorb(&mut acc[first], other);
                                                } else {
                                                    index += 1;
                                                }
                                            }
                                            merge(&mut acc[first], entry, file);
                                        }
                                        None => acc.push(new_item(entry, file)),
                                    }
                                }
                            },
                            Some(own) => match spec.in_file {
                                InFile::Keep => acc.push(new_item(entry, file)),
                                InFile::Replace | InFile::Error => {
                                    acc.retain(|item| {
                                        !(item.last_file == file && identity_of(item) == Some(id))
                                    });
                                    acc.push(new_item(entry, file));
                                }
                                InFile::MergeFields => merge(&mut acc[own], entry, file),
                            },
                        }
                    }
                    Step::Op(ListOp::Remove { identity, .. }) => {
                        acc.retain(|item| {
                            !identity_of(item).is_some_and(|id| id.matches(identity))
                        });
                    }
                    Step::Op(ListOp::Reset { .. }) => acc.clear(),
                }
            }
        }
        match spec.order {
            ListOrder::LastWins => acc.sort_by_key(|item| item.segment),
            ListOrder::FirstMatch => acc.sort_by_key(|item| std::cmp::Reverse(item.segment)),
        }
        acc.into_iter().map(|item| item.assembled).collect()
    }

    /// The record of `file` (as discovered or resolved).
    pub fn record(&self, file: &Path) -> Option<&FileRecord> {
        self.records
            .iter()
            .find(|record| record.file.path == file)
            .or_else(|| {
                self.records
                    .iter()
                    .find(|record| record.file.real_path == file)
            })
    }

    /// Value or origin differs (runtime drop rule, spec 3.3).
    ///
    /// Origins compare by file, line and layer kind. A key set in only one
    /// of the two generations counts as changed.
    pub fn changed_keys(&self, previous: &Generation) -> BTreeSet<KeyPath> {
        let now = self.scalars();
        let before = previous.scalars();
        let mut changed = BTreeSet::new();
        for (key, resolved) in &now {
            match before.get(key) {
                Some(old)
                    if old.value == resolved.value && old.origin.same_place(&resolved.origin) => {}
                _ => {
                    changed.insert(key.clone());
                }
            }
        }
        for key in before.keys() {
            if !now.contains_key(key) {
                changed.insert(key.clone());
            }
        }
        changed
    }

    /// The names of the lists whose assembled entries differ (fields,
    /// identity, or the places of their origins).
    pub fn changed_lists(&self, previous: &Generation, specs: &[ListSpec]) -> BTreeSet<String> {
        let same = |a: &Assembled, b: &Assembled| {
            a.entry.fields == b.entry.fields
                && a.entry.identity == b.entry.identity
                && a.entry.origin.same_place(&b.entry.origin)
                && a.merged_from.len() == b.merged_from.len()
                && a.merged_from
                    .iter()
                    .zip(&b.merged_from)
                    .all(|(x, y)| x.same_place(y))
        };
        specs
            .iter()
            .filter(|spec| {
                let now = self.assemble(spec);
                let before = previous.assemble(spec);
                now.len() != before.len() || now.iter().zip(&before).any(|(a, b)| !same(a, b))
            })
            .map(|spec| spec.name.to_owned())
            .collect()
    }

    /// Union of every record's required paths and of
    /// [`Generation::failed_required`], in order.
    pub fn required_paths(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for path in self
            .records
            .iter()
            .flat_map(|r| r.required.iter())
            .chain(&self.failed_required)
        {
            if !out.contains(path) {
                out.push(path.clone());
            }
        }
        out
    }
}

/// The last write wins; the others form the chain, strongest first.
fn resolved_from(writes: &[&Write]) -> Option<Resolved> {
    let (winner, rest) = writes.split_last()?;
    Some(Resolved {
        value: winner.value.clone(),
        origin: winner.origin.clone(),
        chain: rest
            .iter()
            .rev()
            .map(|write| (write.value.clone(), write.origin.clone()))
            .collect(),
    })
}
