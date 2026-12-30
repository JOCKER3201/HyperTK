//! Errors and the report types: the wire format of HyperWM's
//! `j/configsources` and `j/configfiles` and of the data programs' reports.
//! HyperTK, no upstream counterpart.
//!
//! The types exist with any feature set, because every module reports
//! [`ConfigError`]s; with feature `serde` they implement `Serialize` and
//! `Deserialize`. [`crate::value::Value`] serialises untagged: integers as
//! JSON integers, floats always with a fraction, `Function` as null.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::paths::Program;
use crate::plan::LayerKind;
use crate::stage::{FileStatus, Origin};
use crate::value::Value;

/// One configuration error, as `configerrors` lists it.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ConfigError {
    /// The file the error is about (absolute).
    pub file: Option<PathBuf>,
    /// The 1-based line.
    pub line: Option<u32>,
    /// The message, without position.
    pub message: String,
}

impl fmt::Display for ConfigError {
    /// "file:line: message", "file: message" without a line, "message"
    /// without a file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => write!(f, "{}:{line}: {}", file.display(), self.message),
            (Some(file), None) => write!(f, "{}: {}", file.display(), self.message),
            (None, _) => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Where a value or entry came from.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct OriginReport {
    /// The layer kind.
    pub layer: LayerKind,
    /// The file's rank (higher wins).
    pub rank: u32,
    /// The absolute path: the planned path for a file's own code, the
    /// helper's real path for helper writes.
    pub file: Option<PathBuf>,
    /// The line Lua records for the call (where its argument starts).
    pub line: Option<u32>,
    /// Order within the generation.
    pub seq: u64,
}

impl From<&Origin> for OriginReport {
    fn from(origin: &Origin) -> OriginReport {
        OriginReport {
            layer: origin.kind,
            rank: origin.rank.0,
            file: Some(origin.file.to_path_buf()),
            line: origin.line,
            seq: origin.seq,
        }
    }
}

/// One overridden write of a chain.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ChainItem {
    /// The value as written.
    pub value: Value,
    /// Where it was written.
    pub origin: OriginReport,
}

/// One option set somewhere, with its provenance.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct OptionSource {
    /// KeyPath Display: "general.gaps_in"
    pub key: String,
    /// As written.
    pub value: Value,
    /// HyperWM: getoption text of the parsed value.
    pub effective: Option<String>,
    /// The winning write.
    pub origin: OriginReport,
    /// Strongest first.
    pub chain: Vec<ChainItem>,
}

/// One entry of an assembled list, with its provenance.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct EntrySource {
    /// Lua list name.
    pub list: String,
    /// Position in the assembled list (HyperWM counts from 0).
    pub index: u32,
    /// The identity fields, when the entry has an identity.
    pub identity: Option<BTreeMap<String, String>>,
    /// The fields as written (merged for merge lists).
    pub fields: BTreeMap<String, Value>,
    /// The entry's (strongest) origin.
    pub origin: OriginReport,
    /// Every contributing origin, weakest first.
    pub merged_from: Vec<OriginReport>,
    /// A field holds a Lua function.
    pub has_callback: bool,
}

/// What made a runtime value (HyperWM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum RuntimeKind {
    /// `hyperctl keyword`.
    Keyword,
    /// `hyperctl eval` or the repl.
    Eval,
    /// A callback or timer after the load.
    Callback,
}

/// One value of the runtime layer (HyperWM).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct RuntimeSource {
    /// The option key, for a scalar.
    pub key: Option<String>,
    /// The list name, for an entry.
    pub list: Option<String>,
    /// The value.
    pub value: Value,
    /// What set it.
    pub kind: RuntimeKind,
}

/// The sources of one generation's values and entries.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct SourcesReport {
    /// The generation id.
    pub generation: u64,
    /// The program.
    pub program: Program,
    /// Only keys set somewhere; absent = builtin.
    pub options: Vec<OptionSource>,
    /// Every assembled entry.
    pub lists: Vec<EntrySource>,
    /// HyperWM only.
    pub runtime: Vec<RuntimeSource>,
}

/// A file's settle status, without its details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum FileStatusReport {
    /// Evaluated without error.
    Ok,
    /// Failed; the previous generation's plain record applies.
    ReusedLastGood,
    /// Failed without a previous record.
    Skipped,
    /// Refused by the file checks.
    Refused,
}

impl From<&FileStatus> for FileStatusReport {
    fn from(status: &FileStatus) -> FileStatusReport {
        match status {
            FileStatus::Ok => FileStatusReport::Ok,
            FileStatus::ReusedLastGood { .. } => FileStatusReport::ReusedLastGood,
            FileStatus::Skipped { .. } => FileStatusReport::Skipped,
            FileStatus::Refused { .. } => FileStatusReport::Refused,
        }
    }
}

/// One planned file and how it settled.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FileReport {
    /// The path as discovered.
    pub path: PathBuf,
    /// The layer kind.
    pub layer: LayerKind,
    /// The rank.
    pub rank: u32,
    /// The settle status.
    pub status: FileStatusReport,
    /// The failure, for every status but Ok.
    pub error: Option<ConfigError>,
    /// The file check's warning.
    pub warning: Option<String>,
    /// Lua callbacks inactive because of a reused record.
    pub dropped_callbacks: u32,
}

/// The files of one generation.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct FilesReport {
    /// The generation id.
    pub generation: u64,
    /// The program.
    pub program: Program,
    /// `$CFG`.
    pub config_dir: PathBuf,
    /// After overrides.
    pub main_file: PathBuf,
    /// Safe mode is on.
    pub safe_mode: bool,
    /// HyperWM: !misc:disable_autoreload; data programs: true.
    pub autoreload: bool,
    /// Text of the "not migrated" notice.
    pub unmigrated: Option<String>,
    /// Every planned file.
    pub files: Vec<FileReport>,
    /// Every error of the generation.
    pub errors: Vec<ConfigError>,
}
