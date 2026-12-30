//! The machine-written state file (feature `eval`). HyperTK, no upstream
//! counterpart.
//!
//! `$STATE/<name>.lua` (spec 1.3, 4.4; the shell's is
//! `hyper-shell-state.lua`) holds runtime state that programs write and
//! nobody edits by hand. It is not layered: it has no `.d` and no packaged
//! defaults, and a key it does not hold has its catalogue default.
//!
//! The format is one table constructor:
//!
//! ```lua
//! -- machine-written; do not edit; settings belong in hyper-shell.lua
//! return {
//!   version = 1,
//!   values = {
//!     do_not_disturb = false,
//!     screensaver = {
//!       mpvbackground_migrated = true,
//!     },
//!   },
//! }
//! ```
//!
//! `values` is a tree that the catalogue cuts into keys: a path the
//! catalogue knows is a key (its whole value, maps included); a path that
//! is a section of the catalogue is descended into. Only keys with
//! `Storage::State` are state; entries for other paths are kept as they are
//! and written back unchanged (a newer program may know more keys), and a
//! value that fails its key's type check is dropped with a warning.
//!
//! Loading evaluates the file in a fresh Lua state without libraries, in an
//! empty environment, in text mode only, with a memory limit and a time
//! limit. A file that fails (syntax, runtime error, limits, a wrong shape
//! or version) is renamed `<name>.lua.corrupt-<UTC timestamp>`, the error is
//! returned for the caller to report, and the state starts from built-ins.
//!
//! Writers take the [`SettingsLock`]: [`StateFile::update`] re-reads the
//! file under the lock, merges only the changed keys and writes it
//! atomically, so two programs updating different keys never lose each
//! other's values.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::catalogue::{Catalogue, Storage, check_type};
use crate::paths::Locations;
use crate::report::ConfigError;
use crate::value::{KeyPath, Value, is_identifier};
use crate::write::{
    ContentHash, SettingsLock, WriteError, content_hash, read_for_edit, write_atomic,
};

/// The format version this code reads and writes.
const VERSION: i64 = 1;

/// The memory limit of the Lua state that evaluates a state file.
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;

/// The time limit of one evaluation.
const TIME_LIMIT: Duration = Duration::from_secs(1);

/// How often (in VM instructions) the time limit is checked.
const HOOK_INSTRUCTIONS: u32 = 1000;

/// The machine-written state file (spec 1.3, 4.4). Send.
#[derive(Debug)]
pub struct StateFile {
    path: PathBuf,
    state_dir: PathBuf,
    header: String,
    catalogue: Arc<Catalogue>,
    /// The state keys and their (normalised) values.
    values: BTreeMap<KeyPath, Value>,
    /// Entries the catalogue does not know as state keys, kept as written.
    foreign: BTreeMap<KeyPath, Value>,
    /// The hash of the content `values` came from (None: nothing read).
    last_hash: Option<ContentHash>,
    /// `values` changed without a reload saying so (another writer's keys
    /// merged by `update`, a reset after corruption): the next reload
    /// returns `Ok(true)`.
    unreported_change: bool,
}

impl StateFile {
    /// Loads `$STATE/<name>.lua`. A missing file is an empty state. A corrupt
    /// file is renamed `<name>.lua.corrupt-<ts>` and reported; the state starts
    /// empty (every key has its catalogue default). An unreadable file is
    /// reported and left alone.
    pub fn load(
        loc: &Locations,
        name: &str,
        catalogue: Arc<Catalogue>,
    ) -> (StateFile, Option<ConfigError>) {
        let mut state = StateFile {
            path: loc.state_file(name),
            state_dir: loc.state_dir.clone(),
            header: header_for(name),
            catalogue,
            values: BTreeMap::new(),
            foreign: BTreeMap::new(),
            last_hash: None,
            unreported_change: false,
        };
        let error = state.reload().err();
        (state, error)
    }

    /// Falls back to the catalogue default (None for a key the catalogue
    /// does not know).
    pub fn get(&self, key: &KeyPath) -> Option<&Value> {
        self.values
            .get(key)
            .or_else(|| self.catalogue.get(key).map(|desc| &desc.default))
    }

    /// The keys the file holds, with their values.
    pub fn values(&self) -> &BTreeMap<KeyPath, Value> {
        &self.values
    }

    /// Lock held: re-read, merge (None = remove), write.
    ///
    /// Every changed key must be a catalogue key with `Storage::State`
    /// whose value passes the key's type (`Some(Value::Nil)` removes like
    /// `None`); otherwise nothing is written and the result is
    /// [`WriteError::NotWritable`]. `$STATE` is created with mode 0700 when
    /// missing. A file that became corrupt since it was loaded is renamed
    /// (logged) and replaced by the built-ins plus `changes`. Returns the
    /// new hash for `watch::Watcher::mark_own_write` on [`StateFile::path`].
    ///
    /// When the re-read file held other values than this `StateFile` knew
    /// (another writer's change that no reload has reported yet), the next
    /// [`StateFile::reload`] returns `Ok(true)`, even though the file then
    /// hashes to this write: the echo of an own write must not hide the
    /// other writer's keys merged into it.
    pub fn update(
        &mut self,
        lock: &SettingsLock,
        changes: &[(KeyPath, Option<Value>)],
    ) -> Result<ContentHash, WriteError> {
        let mut checked: Vec<(&KeyPath, Option<Value>)> = Vec::with_capacity(changes.len());
        for (key, value) in changes {
            let value = match value {
                None | Some(Value::Nil) => None,
                Some(value) => Some(self.check_change(key, value)?),
            };
            checked.push((key, value));
        }

        if !self.state_dir.is_dir() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.state_dir)
                .map_err(|e| WriteError::Io {
                    path: self.state_dir.clone(),
                    source: e,
                })?;
        }

        let mut snapshot = read_for_edit(&self.path)?;
        let (mut values, foreign) = if snapshot.exists {
            match parse(&snapshot.bytes, &self.path, &self.catalogue) {
                Ok(parsed) => parsed,
                Err(message) => {
                    let error = self.set_aside(&message);
                    log::warn!("{error}");
                    snapshot = read_for_edit(&self.path)?;
                    (BTreeMap::new(), BTreeMap::new())
                }
            }
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };
        let unseen = values != self.values;
        for (key, value) in checked {
            match value {
                Some(value) => values.insert(key.clone(), value),
                None => values.remove(key),
            };
        }

        let text = render(&self.header, &values, &foreign);
        let hash = write_atomic(lock, &snapshot, text.as_bytes())?;
        self.values = values;
        self.foreign = foreign;
        self.last_hash = Some(hash);
        self.unreported_change |= unseen;
        Ok(hash)
    }

    /// After a trigger; Ok(true) when values changed.
    ///
    /// The values changed when the file's differ from the ones known, or
    /// when an earlier `update` merged keys of another writer, or an earlier
    /// reload reset them after corruption, and no reload has reported it
    /// since. A corrupt file is renamed and reported (`Err`), and the state
    /// becomes empty (the built-ins); the next successful reload then
    /// returns `Ok(true)` if there were values. An unreadable file is
    /// reported and the values are kept.
    pub fn reload(&mut self) -> Result<bool, ConfigError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ConfigError {
                    file: Some(self.path.clone()),
                    line: None,
                    message: format!("cannot read the state file: {e}"),
                });
            }
        };
        let hash = content_hash(bytes.as_deref().unwrap_or_default());
        if self.last_hash == Some(hash) {
            return Ok(std::mem::take(&mut self.unreported_change));
        }
        let (values, foreign) = match &bytes {
            None => (BTreeMap::new(), BTreeMap::new()),
            Some(bytes) => match parse(bytes, &self.path, &self.catalogue) {
                Ok(parsed) => parsed,
                Err(message) => {
                    let error = self.set_aside(&message);
                    log::warn!("{error}");
                    self.unreported_change |= !self.values.is_empty();
                    self.values.clear();
                    self.foreign.clear();
                    self.last_hash = None;
                    return Err(error);
                }
            },
        };
        let unreported = std::mem::take(&mut self.unreported_change);
        let changed = unreported || values != self.values;
        self.values = values;
        self.foreign = foreign;
        self.last_hash = Some(hash);
        Ok(changed)
    }

    /// `$STATE/<name>.lua`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Validates one change: a known state key and a value of its type.
    fn check_change(&self, key: &KeyPath, value: &Value) -> Result<Value, WriteError> {
        let not_writable = |reason: String| WriteError::NotWritable {
            path: self.path.clone(),
            reason,
        };
        let Some(desc) = self.catalogue.get(key) else {
            return Err(not_writable(format!("unknown state key '{key}'")));
        };
        if desc.storage != Storage::State {
            return Err(not_writable(format!(
                "'{key}' is a setting, not a state key"
            )));
        }
        let value = check_type(&desc.ty, value)
            .map_err(|reason| not_writable(format!("error setting '{key}': {reason}")))?;
        storable(&value).map_err(|reason| not_writable(format!("'{key}': {reason}")))?;
        Ok(value)
    }

    /// Renames a corrupt file out of the way; returns the error to report.
    fn set_aside(&self, message: &str) -> ConfigError {
        let outcome = match rename_corrupt(&self.path) {
            Ok(to) => format!(
                "renamed to {}; the state starts from built-ins",
                to.display()
            ),
            Err(e) => format!("it cannot be renamed ({e}); the state starts from built-ins"),
        };
        ConfigError {
            file: Some(self.path.clone()),
            line: None,
            message: format!("the state file is corrupt ({message}); {outcome}"),
        }
    }
}

/// The header line: hyper-shell-state gives "... settings belong in
/// hyper-shell.lua"; other `<program>-state` names the same for their
/// program; anything else the generic line.
fn header_for(name: &str) -> String {
    match name.strip_suffix("-state") {
        Some(program) if !program.is_empty() => {
            format!("-- machine-written; do not edit; settings belong in {program}.lua")
        }
        _ => "-- machine-written; do not edit".to_owned(),
    }
}

/// The state keys with their values, and the foreign entries.
type Parsed = (BTreeMap<KeyPath, Value>, BTreeMap<KeyPath, Value>);

/// Evaluates a state file and cuts its values into keys.
fn parse(bytes: &[u8], path: &Path, catalogue: &Catalogue) -> Result<Parsed, String> {
    let root = evaluate(bytes, path)?;
    let Value::Map(root) = root else {
        return Err(format!("it must return a table, not {}", describe(&root)));
    };
    match root.get("version") {
        Some(Value::Int(VERSION)) => {}
        Some(other) => {
            return Err(format!(
                "unsupported version {}",
                match other {
                    Value::Int(i) => i.to_string(),
                    other => describe(other).to_owned(),
                }
            ));
        }
        None => return Err("the version is missing".to_owned()),
    }
    let mut values = BTreeMap::new();
    let mut foreign = BTreeMap::new();
    match root.get("values") {
        None => {}
        Some(Value::Map(map)) => {
            let mut prefix = Vec::new();
            cut(catalogue, &mut prefix, map, &mut values, &mut foreign, path);
        }
        Some(other) => {
            return Err(format!(
                "values must be a table with named fields, not {}",
                describe(other)
            ));
        }
    }
    Ok((values, foreign))
}

fn describe(value: &Value) -> &'static str {
    match value {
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

/// Walks the `values` tree: catalogue keys become entries, sections are
/// descended into, everything else is kept as a foreign entry.
fn cut(
    catalogue: &Catalogue,
    prefix: &mut Vec<String>,
    map: &BTreeMap<String, Value>,
    values: &mut BTreeMap<KeyPath, Value>,
    foreign: &mut BTreeMap<KeyPath, Value>,
    file: &Path,
) {
    for (name, value) in map {
        prefix.push(name.clone());
        let key = KeyPath(prefix.clone());
        match catalogue.get(&key) {
            Some(desc) if desc.storage == Storage::State => match check_type(&desc.ty, value) {
                Ok(value) => {
                    values.insert(key, value);
                }
                Err(reason) => {
                    log::warn!("{}: dropping state key '{key}': {reason}", file.display())
                }
            },
            Some(_) => {
                foreign.insert(key, value.clone());
            }
            None => match value {
                Value::Map(inner) if !catalogue.is_leaf(&key) => {
                    cut(catalogue, prefix, inner, values, foreign, file);
                }
                _ => {
                    foreign.insert(key, value.clone());
                }
            },
        }
        prefix.pop();
    }
}

/// Runs the chunk in a library-less state, in an empty environment.
fn evaluate(bytes: &[u8], path: &Path) -> Result<Value, String> {
    use mlua::chunk::ChunkMode;
    use mlua::{HookTriggers, Lua, LuaOptions, StdLib, VmState};

    let lua = Lua::new_with(StdLib::NONE, LuaOptions::default())
        .map_err(|e| format!("cannot create a Lua state: {e}"))?;
    lua.set_memory_limit(MEMORY_LIMIT)
        .map_err(|e| format!("cannot limit the memory: {e}"))?;
    let start = Instant::now();
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(HOOK_INSTRUCTIONS),
        move |_, _| {
            if start.elapsed() > TIME_LIMIT {
                Err(mlua::Error::runtime("evaluation took too long"))
            } else {
                Ok(VmState::Continue)
            }
        },
    )
    .map_err(|e| format!("cannot set the time limit: {e}"))?;
    let env = lua
        .create_table()
        .map_err(|e| format!("cannot create the environment: {e}"))?;
    let value: mlua::Value = lua
        .load(bytes)
        .set_name(format!("@{}", path.display()))
        .set_mode(ChunkMode::Text)
        .set_environment(env)
        .eval()
        .map_err(|e| one_line(&e.to_string()))?;
    Value::from_lua(&value).map_err(|e| e.message)
}

/// The first line of a Lua error (no traceback).
fn one_line(message: &str) -> String {
    message.lines().next().unwrap_or(message).trim().to_owned()
}

/// A value the file can hold: no function anywhere, no nil inside a list.
fn storable(value: &Value) -> Result<(), String> {
    match value {
        Value::Function(_) => Err("a Lua function cannot be stored".to_owned()),
        Value::List(items) => items.iter().try_for_each(|item| match item {
            Value::Nil => Err("a list cannot hold nil".to_owned()),
            item => storable(item),
        }),
        Value::Map(map) => map.values().try_for_each(storable),
        _ => Ok(()),
    }
}

/// Renames `path` to `<path>.corrupt-<UTC timestamp>` (with a numeric
/// suffix when that name exists); returns the new path.
fn rename_corrupt(path: &Path) -> io::Result<PathBuf> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stamp = utc_timestamp(secs);
    let mut base = path.as_os_str().to_os_string();
    base.push(format!(".corrupt-{stamp}"));
    for n in 0..100u32 {
        let mut name = base.clone();
        if n > 0 {
            name.push(format!("-{n}"));
        }
        let to = PathBuf::from(name);
        match rename_noreplace(path, &to) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every corrupt-file name is taken",
    ))
}

/// `rename` that never replaces an existing file.
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // File systems without RENAME_NOREPLACE: check, then rename.
        Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => {
            if fs::symlink_metadata(to).is_ok() {
                Err(io::Error::from(io::ErrorKind::AlreadyExists))
            } else {
                fs::rename(from, to)
            }
        }
        Err(e) => Err(e.into()),
    }
}

/// `YYYYMMDDTHHMMSSZ` for seconds since the epoch.
fn utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A tree of values to write: leaves and named branches.
enum Node {
    Leaf(Value),
    Branch(BTreeMap<String, Node>),
}

impl Node {
    /// Inserts `value` at `path`; false (and nothing changed) when the path
    /// collides with an existing leaf or branch.
    fn insert(&mut self, path: &[String], value: &Value) -> bool {
        let Node::Branch(children) = self else {
            return false;
        };
        match path {
            [] => false,
            [last] => {
                if children.contains_key(last) {
                    return false;
                }
                children.insert(last.clone(), Node::Leaf(value.clone()));
                true
            }
            [first, rest @ ..] => children
                .entry(first.clone())
                .or_insert_with(|| Node::Branch(BTreeMap::new()))
                .insert(rest, value),
        }
    }
}

/// The file's text: header, then `return { version = 1, values = {...} }`.
fn render(
    header: &str,
    values: &BTreeMap<KeyPath, Value>,
    foreign: &BTreeMap<KeyPath, Value>,
) -> String {
    let mut tree = Node::Branch(BTreeMap::new());
    for (key, value) in values {
        tree.insert(&key.0, value);
    }
    for (key, value) in foreign {
        if !tree.insert(&key.0, value) {
            log::warn!("dropping the state entry '{key}': it collides with a known key");
        }
    }
    let mut out = String::new();
    out.push_str(header);
    out.push('\n');
    out.push_str("return {\n  version = 1,\n  values = ");
    render_node(&tree, 1, &mut out);
    out.push_str(",\n}\n");
    out
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn render_node(node: &Node, depth: usize, out: &mut String) {
    match node {
        Node::Leaf(value) => render_value(value, depth, out),
        Node::Branch(children) => {
            if children.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (name, child) in children {
                indent(out, depth + 1);
                render_key(name, out);
                out.push_str(" = ");
                render_node(child, depth + 1, out);
                out.push_str(",\n");
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

/// A value as a Lua literal; nil entries of maps are left out.
fn render_value(value: &Value, depth: usize, out: &mut String) {
    match value {
        // Never written by update (refused) and absent from loaded maps.
        Value::Nil | Value::Function(_) => out.push_str("nil"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => render_int(*i, out),
        Value::Float(x) => render_float(*x, out),
        Value::Str(s) => render_string(s, out),
        Value::List(items) => {
            if items.is_empty() {
                out.push_str("{}");
            } else if items
                .iter()
                .all(|item| !matches!(item, Value::List(_) | Value::Map(_)))
            {
                out.push_str("{ ");
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    render_value(item, depth, out);
                }
                out.push_str(" }");
            } else {
                out.push_str("{\n");
                for item in items {
                    indent(out, depth + 1);
                    render_value(item, depth + 1, out);
                    out.push_str(",\n");
                }
                indent(out, depth);
                out.push('}');
            }
        }
        Value::Map(map) => {
            let fields: Vec<(&String, &Value)> = map
                .iter()
                .filter(|(_, v)| !matches!(v, Value::Nil))
                .collect();
            if fields.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (name, item) in fields {
                indent(out, depth + 1);
                render_key(name, out);
                out.push_str(" = ");
                render_value(item, depth + 1, out);
                out.push_str(",\n");
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

/// Decimal; `i64::MIN` in hexadecimal (its decimal form would read as a
/// float).
fn render_int(i: i64, out: &mut String) {
    if i == i64::MIN {
        out.push_str("0x8000000000000000");
    } else {
        let _ = write!(out, "{i}");
    }
}

/// Always with a fraction or an exponent, so that it reads back as a
/// float; infinities and NaN as constant expressions.
fn render_float(x: f64, out: &mut String) {
    if x.is_nan() {
        out.push_str("(0/0)");
    } else if x.is_infinite() {
        out.push_str(if x > 0.0 { "(1/0)" } else { "(-1/0)" });
    } else {
        // Debug prints the shortest form that reads back exactly, and
        // always with a '.' or an exponent ("1.0", "1e100").
        let _ = write!(out, "{x:?}");
    }
}

/// A double-quoted Lua string.
fn render_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Lua's reserved words (and the contextual `global` of Lua 5.5).
const RESERVED: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "global", "goto",
    "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// An identifier key bare, any other key as `["..."]`.
fn render_key(key: &str, out: &mut String) {
    if is_identifier(key) && !RESERVED.contains(&key) {
        out.push_str(key);
    } else {
        out.push('[');
        render_string(key, out);
        out.push(']');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(utc_timestamp(0), "19700101T000000Z");
        assert_eq!(utc_timestamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_timestamp(1_767_052_800 + 3_661), "20251230T010101Z");
    }

    #[test]
    fn headers() {
        assert_eq!(
            header_for("hyper-shell-state"),
            "-- machine-written; do not edit; settings belong in hyper-shell.lua"
        );
        assert_eq!(header_for("other"), "-- machine-written; do not edit");
    }

    #[test]
    fn literals() {
        let mut out = String::new();
        render_float(1.0, &mut out);
        out.push(' ');
        render_float(1e100, &mut out);
        out.push(' ');
        render_float(-0.5, &mut out);
        out.push(' ');
        render_int(i64::MIN, &mut out);
        out.push(' ');
        render_string("a\"b\\c\nd\u{1}é", &mut out);
        out.push(' ');
        render_key("end", &mut out);
        out.push(' ');
        render_key("org.example.App", &mut out);
        out.push(' ');
        render_key("plain_key", &mut out);
        assert_eq!(
            out,
            r#"1.0 1e100 -0.5 0x8000000000000000 "a\"b\\c\nd\x01é" ["end"] ["org.example.App"] plain_key"#
        );
    }

    #[test]
    fn evaluation_is_bounded_and_isolated() {
        let path = Path::new("/state/x.lua");
        assert!(evaluate(b"while true do end", path).is_err());
        assert!(evaluate(b"return os", path).unwrap() == Value::Nil);
        assert!(evaluate(b"return print('x')", path).is_err());
        assert!(
            evaluate(
                b"local t = {} for i = 1, 1e9 do t[i] = i end return t",
                path
            )
            .is_err()
        );
        assert!(evaluate(b"\x1bLua", path).is_err());
        assert_eq!(
            evaluate(b"return { version = 1 }", path).unwrap(),
            Value::Map(BTreeMap::from([("version".to_owned(), Value::Int(1))]))
        );
    }
}
