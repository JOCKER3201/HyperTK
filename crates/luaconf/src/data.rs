//! Evaluation of the data-only files (hyper-shell.lua, hyperde.lua) into an
//! owned snapshot (feature `eval`). HyperTK, no upstream counterpart.
//!
//! [`evaluate`] runs one generation (spec 3.1): it plans nothing itself
//! (the [`Plan`] is given), pre-checks the syntax of every planned file,
//! then evaluates the files in ascending rank in one fresh Lua state, each
//! in its own `_ENV` ([`lua::file_env`] over a read-only base of spec 9.1)
//! with its own staging in a [`Recorder`]. It settles the files against the
//! previous [`Snapshot`]'s generation, assembles the values and lists, and
//! drops the Lua state before it returns, so it can run on any thread.
//!
//! The API global ([`Program::api_global`]: `hypershell`, `hyperde`) is
//! read-only and offers:
//! - `config{...}`: nested tables flatten to key paths until the
//!   catalogue's [`Catalogue::is_leaf`] says stop; `:` separates like `.`,
//!   and dotted string keys equal nested tables (`["idle.dim_ac"] = 5`). At
//!   a map position (a `*` segment of a catalogue key) a key is taken whole,
//!   dots included. Keys of one table apply in bytewise order. An unknown
//!   key or an invalid value skips only that key:
//!   `file:line: unknown config key 'a.b'` and
//!   `file:line: error setting 'a.b': <message>`; a `Lenient` catalogue
//!   ignores unknown keys silently. Writes record the catalogue's
//!   normalised value (an integer for an `Int` written as `2.0`).
//! - `get(path)`: the staged effective value (the current file's latest
//!   write, else the strongest file evaluated successfully so far), else the
//!   built-in, else nil. `path` is a dotted string or a list of segments.
//! - one function per [`ListSpec`], under its name and each alias, taking
//!   one table of named fields;
//! - `remove(list, identity)` and `reset_list(list)` (spec 2.6).
//!
//! A call with more arguments than the function takes (`hypershell:config`
//! with a colon passes the API table first) is an error instead of being
//! ignored.
//!
//! Every write, entry and list operation carries the line Lua records for
//! the call (where its argument starts) as its provenance, the calling file (the planned path for the file's own
//! code, a helper's real path for helper code) and the current planned
//! file's rank. Non-fatal errors are appended to the generation's errors
//! after the settle errors, at most 100 per file and generation plus one
//! that counts the rest.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use mlua::MultiValue;

use crate::catalogue::{Catalogue, Strictness};
use crate::lua::{self, Budget, EnvKind, Limits};
use crate::paths::Program;
use crate::plan::{FileCheck, Plan, PlannedFile};
use crate::report::ConfigError;
use crate::stage::{Assembled, Generation, ListSpec, Recorder, Resolved};
use crate::value::{KeyPath, Value};

#[cfg(feature = "serde")]
use crate::report;

/// What a data-only file offers: `<global>.config{}`, `.get(path)`, one function per list,
/// .remove(list, identity), .reset_list(list).
#[derive(Clone)]
pub struct DataApi {
    /// The program (its [`Program::api_global`] names the API global).
    pub program: Program,
    /// The keys.
    pub catalogue: Arc<Catalogue>,
    /// The entry lists.
    pub lists: Vec<ListSpec>,
}

/// The API's own function names; a list with one of these names is not
/// offered as a function.
const RESERVED: [&str; 4] = ["config", "get", "remove", "reset_list"];

/// Nested tables deeper than this are not flattened further.
const MAX_FLATTEN_DEPTH: usize = 64;

/// At most this many non-fatal errors are listed per file and generation
/// (a loop over a bad key would otherwise flood the log and the snapshot);
/// one more error counts the rest.
const MAX_ERRORS_PER_FILE: usize = 100;

/// One generation of a data-only file. Creates and drops its own Lua state;
/// callable on any thread; never panics on user input.
///
/// When the Lua state or the base cannot be made, or memory runs out
/// outside a file, the generation is aborted: the result is `previous`
/// with the error appended, or (without a previous snapshot) a generation
/// in which every file is skipped.
pub fn evaluate(
    api: &DataApi,
    plan: &Plan,
    previous: Option<&Snapshot>,
    limits: &Limits,
) -> Snapshot {
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        run_generation(api, plan, previous, limits)
    }));
    let message = match outcome {
        Ok(Ok(snapshot)) => return snapshot,
        Ok(Err(message)) => message,
        Err(_) => "internal error: the evaluation panicked".to_owned(),
    };
    log::error!(
        "{}: generation aborted: {message}",
        plan.program.file_name()
    );
    let error = ConfigError {
        file: None,
        line: None,
        message: format!(
            "{}: generation aborted: {message}",
            plan.program.file_name()
        ),
    };
    match previous {
        Some(previous) => {
            let mut snapshot = previous.clone();
            snapshot.generation.errors.push(error);
            snapshot
        }
        None => {
            let mut generation = Recorder::new(plan, &api.lists, None).finish();
            generation.errors.push(error);
            Snapshot::assemble(generation, api, plan)
        }
    }
}

/// The evaluation proper; Err for an internal failure.
fn run_generation(
    api: &DataApi,
    plan: &Plan,
    previous: Option<&Snapshot>,
    limits: &Limits,
) -> Result<Snapshot, String> {
    let internal = |e: mlua::Error| format!("internal error: {e}");
    let lua = lua::new_state(EnvKind::Data, limits)
        .map_err(|e| format!("cannot create the Lua state: {e}"))?;
    let context = Rc::new(Context::new(api, plan, previous.map(Snapshot::generation)));
    let global = api.program.api_global();
    let api_table = build_api(&lua, &context, api).map_err(internal)?;
    let api_table = lua::read_only(&lua, api_table, global).map_err(internal)?;
    let base = lua::data_base(&lua).map_err(internal)?;
    base.raw_set(global, api_table).map_err(internal)?;
    let base = lua::read_only(&lua, base, lua::BASE_READ_ONLY).map_err(internal)?;
    let on_resolved: Rc<dyn Fn(&Path)> = {
        let context = Rc::clone(&context);
        Rc::new(move |path: &Path| context.required(path))
    };
    let require = lua::install_require(&lua, Rc::new(plan.clone()), EnvKind::Data, on_resolved)
        .map_err(internal)?;

    // Syntax pre-check of every file that may be evaluated.
    let prechecked: Vec<Option<Result<Vec<u8>, ConfigError>>> = plan
        .files
        .iter()
        .map(|file| match file.check {
            FileCheck::Refused(_) => None,
            _ => Some(lua::precheck(&lua, file)),
        })
        .collect();

    let mut budget = Budget::new(limits);
    for (file, checked) in plan.files.iter().zip(prechecked) {
        let Some(checked) = checked else {
            continue;
        };
        context.begin(file);
        let result = match checked {
            Err(error) => Err(error),
            Ok(bytes) => {
                let env = lua::file_env(&lua, &base, EnvKind::Data).map_err(internal)?;
                require.enter_file(file, &env);
                lua::run_file(&lua, file, &bytes, env, Some(&mut budget))
            }
        };
        match result {
            Ok(()) => context.end_ok(),
            Err(error) => {
                log::warn!("{error}");
                context.end_failed(error);
            }
        }
        // The file's garbage goes before the next file runs.
        lua.gc_collect().map_err(internal)?;
    }

    let (recorder, errors) = context
        .take()
        .ok_or("internal error: the recorder is gone")?;
    drop(require);
    drop(lua);
    let mut generation = recorder.finish();
    for error in &errors {
        log::warn!("{error}");
    }
    generation.errors.extend(errors);
    Ok(Snapshot::assemble(generation, api, plan))
}

/// The state shared by the API functions during one generation.
struct Context {
    catalogue: Arc<Catalogue>,
    lenient: bool,
    global: &'static str,
    /// Prefixes of catalogue keys whose next segment is a map position.
    map_patterns: Vec<Vec<String>>,
    eval: RefCell<Eval>,
}

struct Eval {
    recorder: Option<Recorder>,
    current: Option<PlannedFile>,
    errors: Vec<ConfigError>,
    /// Non-fatal errors of the current file: listed, and not listed.
    listed: usize,
    unlisted: usize,
}

impl Eval {
    /// Ends the current file's error count; counts the errors not listed.
    fn close_errors(&mut self) {
        let unlisted = std::mem::take(&mut self.unlisted);
        self.listed = 0;
        if unlisted == 0 {
            return;
        }
        let file = self.current.as_ref().map(|file| file.path.clone());
        self.errors.push(ConfigError {
            file,
            line: None,
            message: format!(
                "{unlisted} more error{} of this file not listed",
                if unlisted == 1 { "" } else { "s" }
            ),
        });
    }
}

impl Context {
    fn new(api: &DataApi, plan: &Plan, previous: Option<&Generation>) -> Context {
        let mut map_patterns: Vec<Vec<String>> = Vec::new();
        for key in api.catalogue.keys() {
            for (index, segment) in key.path.0.iter().enumerate() {
                if segment == "*" {
                    let prefix = key.path.0[..index].to_vec();
                    if !map_patterns.contains(&prefix) {
                        map_patterns.push(prefix);
                    }
                }
            }
        }
        Context {
            catalogue: Arc::clone(&api.catalogue),
            lenient: api.catalogue.strictness() == Strictness::Lenient,
            global: api.program.api_global(),
            map_patterns,
            eval: RefCell::new(Eval {
                recorder: Some(Recorder::new(plan, &api.lists, previous)),
                current: None,
                errors: Vec::new(),
                listed: 0,
                unlisted: 0,
            }),
        }
    }

    fn begin(&self, file: &PlannedFile) {
        let mut eval = self.eval.borrow_mut();
        eval.close_errors();
        eval.current = Some(file.clone());
        if let Some(recorder) = eval.recorder.as_mut() {
            recorder.begin_file(file);
        }
    }

    fn end_ok(&self) {
        let mut eval = self.eval.borrow_mut();
        eval.close_errors();
        eval.current = None;
        if let Some(recorder) = eval.recorder.as_mut() {
            recorder.end_file_ok();
        }
    }

    fn end_failed(&self, error: ConfigError) {
        let mut eval = self.eval.borrow_mut();
        eval.close_errors();
        eval.current = None;
        if let Some(recorder) = eval.recorder.as_mut() {
            recorder.end_file_failed(error);
        }
    }

    fn required(&self, path: &Path) {
        if let Some(recorder) = self.eval.borrow_mut().recorder.as_mut() {
            recorder.required(path.to_path_buf());
        }
    }

    fn take(&self) -> Option<(Recorder, Vec<ConfigError>)> {
        let mut eval = self.eval.borrow_mut();
        eval.close_errors();
        let recorder = eval.recorder.take()?;
        Some((recorder, std::mem::take(&mut eval.errors)))
    }

    /// The calling Lua code's file and line: the planned path for the
    /// current file's own code (as the plan and the file statuses name it,
    /// so a symlinked file stays editable where it was found), a helper's
    /// real path for helper code; the current file when no Lua frame names
    /// one.
    fn position(&self, lua: &mlua::Lua) -> (PathBuf, Option<u32>) {
        let eval = self.eval.borrow();
        match (lua::caller(lua), &eval.current) {
            (Some((path, line)), Some(file)) if path == file.real_path => (file.path.clone(), line),
            (Some((path, line)), _) if path.is_absolute() => (path, line),
            (_, Some(file)) => (file.path.clone(), None),
            (_, None) => (PathBuf::new(), None),
        }
    }

    /// Records non-fatal errors at `file:line` (a position from
    /// [`Context::position`]).
    fn report(&self, file: &Path, line: Option<u32>, messages: Vec<String>) {
        if messages.is_empty() {
            return;
        }
        let mut eval = self.eval.borrow_mut();
        for message in messages {
            if eval.listed >= MAX_ERRORS_PER_FILE {
                eval.unlisted += 1;
                continue;
            }
            eval.listed += 1;
            eval.errors.push(ConfigError {
                file: Some(file.to_path_buf()),
                line,
                message,
            });
        }
    }

    /// The single argument of an API function; with more, the message (a
    /// call with `:` passes the API table first and would be ignored
    /// silently otherwise).
    fn one_argument(&self, function: &str, mut args: MultiValue) -> Result<mlua::Value, String> {
        if args.len() > 1 {
            return Err(too_many_arguments(self.global, function, 1, args.len()));
        }
        Ok(args.pop_front().unwrap_or(mlua::Value::Nil))
    }

    /// True when the segment after `prefix` is a map position.
    fn is_map_position(&self, prefix: &[String]) -> bool {
        self.map_patterns.iter().any(|pattern| {
            pattern.len() == prefix.len()
                && pattern.iter().zip(prefix).all(|(p, s)| p == "*" || p == s)
        })
    }

    /// `<global>.config{...}`.
    fn config(&self, lua: &mlua::Lua, args: MultiValue) {
        let (file, line) = self.position(lua);
        let argument = match self.one_argument("config", args) {
            Ok(argument) => argument,
            Err(message) => return self.report(&file, line, vec![message]),
        };
        let mut writes = Vec::new();
        let mut messages = Vec::new();
        match &argument {
            mlua::Value::Table(table) => {
                self.flatten(&[], table, 0, &mut writes, &mut messages);
            }
            other => messages.push(format!(
                "{}.config expects a table, got {}",
                self.global,
                lua::describe_type(other)
            )),
        }
        {
            let mut eval = self.eval.borrow_mut();
            if let Some(recorder) = eval.recorder.as_mut() {
                for (key, value) in writes {
                    let origin = recorder.origin(&file, line);
                    recorder.write(key, value, origin);
                }
            }
        }
        self.report(&file, line, messages);
    }

    /// Flattens one constructor table below `prefix`.
    fn flatten(
        &self,
        prefix: &[String],
        table: &mlua::Table,
        depth: usize,
        writes: &mut Vec<(KeyPath, Value)>,
        messages: &mut Vec<String>,
    ) {
        let shown = |segments: &[String]| KeyPath(segments.to_vec()).to_string();
        if depth >= MAX_FLATTEN_DEPTH {
            messages.push(format!(
                "error setting '{}': tables are nested too deeply",
                shown(prefix)
            ));
            return;
        }
        let mut items: Vec<(String, mlua::Value)> = Vec::new();
        let read = table.for_each(|key: mlua::Value, value: mlua::Value| {
            match &key {
                mlua::Value::String(s) => match s.to_str() {
                    Ok(text) => items.push((text.to_owned(), value)),
                    Err(_) => {
                        if !self.lenient {
                            messages.push(format!(
                                "error setting '{}': a key is not valid UTF-8",
                                shown(prefix)
                            ));
                        }
                    }
                },
                other => {
                    if !self.lenient {
                        let at = if prefix.is_empty() {
                            "config".to_owned()
                        } else {
                            format!("'{}'", shown(prefix))
                        };
                        messages.push(format!(
                            "keys of {at} must be strings, got {}",
                            describe_key(other)
                        ));
                    }
                }
            }
            Ok(())
        });
        if let Err(e) = read {
            messages.push(format!(
                "error setting '{}': cannot read the table: {e}",
                shown(prefix)
            ));
            return;
        }
        items.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

        for (key, value) in items {
            let mut path = prefix.to_vec();
            if self.is_map_position(prefix) {
                path.push(key.clone());
            } else {
                let segments = KeyPath::parse_dotted(&key).0;
                if segments.is_empty() {
                    if !self.lenient {
                        path.push(key);
                        messages.push(format!("unknown config key '{}'", shown(&path)));
                    }
                    continue;
                }
                path.extend(segments);
            }
            let key_path = KeyPath(path);
            if !self.catalogue.is_leaf(&key_path) {
                match &value {
                    mlua::Value::Table(sub) => {
                        self.flatten(&key_path.0, sub, depth + 1, writes, messages);
                    }
                    other => messages.push(format!(
                        "error setting '{key_path}': '{key_path}' is a section; expected a \
                         table, got {}",
                        lua::describe_type(other)
                    )),
                }
                continue;
            }
            if self.catalogue.get(&key_path).is_none() {
                if !self.lenient {
                    messages.push(format!("unknown config key '{key_path}'"));
                }
                continue;
            }
            let converted = match Value::from_lua(&value) {
                Ok(converted) => converted,
                Err(e) => {
                    messages.push(format!("error setting '{key_path}': {}", e.message));
                    continue;
                }
            };
            match self.catalogue.check(&key_path, &converted) {
                Ok(normalised) => writes.push((key_path, normalised)),
                Err(message) => messages.push(message),
            }
        }
    }

    /// `<global>.get(path)`.
    fn get(&self, lua: &mlua::Lua, args: MultiValue) -> mlua::Result<mlua::Value> {
        // Raised with the caller's position: the error fails the file.
        let fail = |message: String| mlua::Error::runtime(lua::positioned(lua, &message));
        let path = self.one_argument("get", args).map_err(fail)?;
        let key = match &path {
            mlua::Value::String(s) => KeyPath::parse_dotted(&s.to_string_lossy()),
            mlua::Value::Table(segments) => {
                let mut out = Vec::new();
                for segment in segments.sequence_values::<mlua::Value>() {
                    match segment? {
                        mlua::Value::String(s) => out.push(s.to_string_lossy()),
                        mlua::Value::Integer(i) => out.push(i.to_string()),
                        other => {
                            return Err(fail(format!(
                                "{}.get: a key segment must be a string, got {}",
                                self.global,
                                lua::describe_type(&other)
                            )));
                        }
                    }
                }
                KeyPath(out)
            }
            other => {
                return Err(fail(format!(
                    "{}.get expects a key path (a string or a list of segments), got {}",
                    self.global,
                    lua::describe_type(other)
                )));
            }
        };
        let value = {
            let eval = self.eval.borrow();
            eval.recorder
                .as_ref()
                .and_then(|recorder| recorder.staged(&key))
                .cloned()
        };
        let value = value.or_else(|| self.catalogue.get(&key).map(|key| key.default.clone()));
        match value {
            Some(value) => value.to_lua(lua),
            None => Ok(mlua::Value::Nil),
        }
    }

    /// One list function's call (`function`: the name it was called by).
    fn entry(&self, lua: &mlua::Lua, list: &str, function: &str, args: MultiValue) {
        let (file, line) = self.position(lua);
        let argument = match self.one_argument(function, args) {
            Ok(argument) => argument,
            Err(message) => return self.report(&file, line, vec![message]),
        };
        let message = match self.entry_fields(list, &argument) {
            Ok(fields) => {
                let mut eval = self.eval.borrow_mut();
                match eval.recorder.as_mut() {
                    Some(recorder) => {
                        let origin = recorder.origin(&file, line);
                        recorder.entry(list, fields, origin).err()
                    }
                    None => None,
                }
            }
            Err(message) => Some(message),
        };
        self.report(&file, line, message.into_iter().collect());
    }

    /// The named fields of a list entry, sorted by name.
    fn entry_fields(
        &self,
        list: &str,
        argument: &mlua::Value,
    ) -> Result<Vec<(String, Value)>, String> {
        let mlua::Value::Table(table) = argument else {
            return Err(format!(
                "{list}: expected a table of fields, got {}",
                lua::describe_type(argument)
            ));
        };
        let mut fields: Vec<(String, Value)> = Vec::new();
        let mut problem: Option<String> = None;
        let read = table.for_each(|key: mlua::Value, value: mlua::Value| {
            if problem.is_some() {
                return Ok(());
            }
            let name = match &key {
                mlua::Value::String(s) => match s.to_str() {
                    Ok(name) => name.to_owned(),
                    Err(_) => {
                        problem = Some(format!("{list}: a field name is not valid UTF-8"));
                        return Ok(());
                    }
                },
                other => {
                    problem = Some(format!(
                        "{list}: fields must be named, got {}",
                        describe_key(other)
                    ));
                    return Ok(());
                }
            };
            match Value::from_lua(&value) {
                Ok(value) => fields.push((name, value)),
                Err(e) => problem = Some(format!("{list}: field '{name}': {}", e.message)),
            }
            Ok(())
        });
        if let Err(e) = read {
            return Err(format!("{list}: cannot read the table: {e}"));
        }
        if let Some(problem) = problem {
            return Err(problem);
        }
        fields.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        Ok(fields)
    }

    /// `<global>.remove(list, identity)`.
    fn remove(&self, lua: &mlua::Lua, args: MultiValue) {
        let (file, line) = self.position(lua);
        if args.len() > 2 {
            let message = too_many_arguments(self.global, "remove", 2, args.len());
            return self.report(&file, line, vec![message]);
        }
        let mut args = args.into_iter();
        let list = args.next().unwrap_or(mlua::Value::Nil);
        let identity = args.next().unwrap_or(mlua::Value::Nil);
        let message = match (
            list_name(self.global, "remove", &list),
            Value::from_lua(&identity),
        ) {
            (Err(message), _) => Some(message),
            (Ok(_), Err(e)) => Some(format!("{}.remove: identity: {}", self.global, e.message)),
            (Ok(list), Ok(identity)) => {
                let mut eval = self.eval.borrow_mut();
                match eval.recorder.as_mut() {
                    Some(recorder) => {
                        let origin = recorder.origin(&file, line);
                        recorder.remove(&list, &identity, origin).err()
                    }
                    None => None,
                }
            }
        };
        self.report(&file, line, message.into_iter().collect());
    }

    /// `<global>.reset_list(list)`.
    fn reset_list(&self, lua: &mlua::Lua, args: MultiValue) {
        let (file, line) = self.position(lua);
        let list = match self.one_argument("reset_list", args) {
            Ok(list) => list,
            Err(message) => return self.report(&file, line, vec![message]),
        };
        let message = match list_name(self.global, "reset_list", &list) {
            Err(message) => Some(message),
            Ok(list) => {
                let mut eval = self.eval.borrow_mut();
                match eval.recorder.as_mut() {
                    Some(recorder) => {
                        let origin = recorder.origin(&file, line);
                        recorder.reset_list(&list, origin).err()
                    }
                    None => None,
                }
            }
        };
        self.report(&file, line, message.into_iter().collect());
    }
}

/// The message of an API call with more arguments than the function takes.
fn too_many_arguments(global: &str, function: &str, expected: usize, got: usize) -> String {
    let plural = if expected == 1 { "" } else { "s" };
    format!(
        "{global}.{function} expects {expected} argument{plural}, got {got} \
         (call it with '.', as in {global}.{function}(...), not with ':')"
    )
}

/// The list name argument of remove() and reset_list().
fn list_name(global: &str, function: &str, list: &mlua::Value) -> Result<String, String> {
    match list {
        mlua::Value::String(s) => Ok(s.to_string_lossy()),
        other => Err(format!(
            "{global}.{function} expects a list name, got {}",
            lua::describe_type(other)
        )),
    }
}

/// A non-string table key for messages.
fn describe_key(key: &mlua::Value) -> String {
    match key {
        mlua::Value::Integer(i) => format!("[{i}]"),
        mlua::Value::Number(x) => format!("[{x}]"),
        mlua::Value::Boolean(b) => format!("[{b}]"),
        other => lua::describe_type(other),
    }
}

/// The API table (not yet read-only).
fn build_api(lua: &mlua::Lua, context: &Rc<Context>, api: &DataApi) -> mlua::Result<mlua::Table> {
    let table = lua.create_table()?;
    let c = Rc::clone(context);
    table.raw_set(
        "config",
        lua.create_function(move |lua, args: MultiValue| {
            c.config(lua, args);
            Ok(())
        })?,
    )?;
    let c = Rc::clone(context);
    table.raw_set(
        "get",
        lua.create_function(move |lua, args: MultiValue| c.get(lua, args))?,
    )?;
    let c = Rc::clone(context);
    table.raw_set(
        "remove",
        lua.create_function(move |lua, args: MultiValue| {
            c.remove(lua, args);
            Ok(())
        })?,
    )?;
    let c = Rc::clone(context);
    table.raw_set(
        "reset_list",
        lua.create_function(move |lua, args: MultiValue| {
            c.reset_list(lua, args);
            Ok(())
        })?,
    )?;
    for spec in &api.lists {
        let list: &'static str = spec.name;
        let names = std::iter::once(spec.name).chain(spec.aliases.iter().copied());
        for function in names {
            if RESERVED.contains(&function) {
                log::error!(
                    "{}: list function '{function}' clashes with the API and is not offered",
                    api.program.api_global()
                );
                continue;
            }
            let c = Rc::clone(context);
            table.raw_set(
                function,
                lua.create_function(move |lua, args: MultiValue| {
                    c.entry(lua, list, function, args);
                    Ok(())
                })?,
            )?;
        }
    }
    Ok(table)
}

/// One assembled list of a snapshot.
#[derive(Clone, Debug)]
struct SnapshotList {
    name: &'static str,
    aliases: &'static [&'static str],
    entries: Vec<Assembled>,
}

/// Owned result. Send + Sync.
#[derive(Clone, Debug)]
pub struct Snapshot {
    generation: Generation,
    values: BTreeMap<KeyPath, Resolved>,
    lists: Vec<SnapshotList>,
    catalogue: Arc<Catalogue>,
    #[cfg_attr(not(feature = "serde"), allow(dead_code))]
    config_dir: PathBuf,
    #[cfg_attr(not(feature = "serde"), allow(dead_code))]
    main_file: PathBuf,
    #[cfg_attr(not(feature = "serde"), allow(dead_code))]
    safe_mode: bool,
}

impl Snapshot {
    /// Resolves and assembles a settled generation.
    fn assemble(generation: Generation, api: &DataApi, plan: &Plan) -> Snapshot {
        let values = generation.scalars();
        let lists = api
            .lists
            .iter()
            .map(|spec| SnapshotList {
                name: spec.name,
                aliases: spec.aliases,
                entries: generation.assemble(spec),
            })
            .collect();
        let main_file = plan
            .main_override
            .clone()
            .unwrap_or_else(|| plan.locations.main_file(plan.program));
        Snapshot {
            generation,
            values,
            lists,
            catalogue: Arc::clone(&api.catalogue),
            config_dir: plan.locations.config_dir.clone(),
            main_file,
            safe_mode: plan.locations.safe_mode,
        }
    }

    /// The settled generation.
    pub fn generation(&self) -> &Generation {
        &self.generation
    }

    /// Effective value, falling back to the catalogue default.
    pub fn get(&self, key: &KeyPath) -> Option<&Value> {
        match self.values.get(key) {
            Some(resolved) => Some(&resolved.value),
            None => self.catalogue.get(key).map(|key| &key.default),
        }
    }

    /// [`Snapshot::get`] of a dotted path (`.` and `:` separate; no map keys).
    pub fn get_dotted(&self, key: &str) -> Option<&Value> {
        self.get(&KeyPath::parse_dotted(key))
    }

    /// None = built-in.
    pub fn resolved(&self, key: &KeyPath) -> Option<&Resolved> {
        self.values.get(key)
    }

    /// The assembled list by name or alias; empty for an unknown list.
    pub fn list(&self, name: &str) -> &[Assembled] {
        self.lists
            .iter()
            .find(|list| list.name == name || list.aliases.contains(&name))
            .map_or(&[], |list| &list.entries)
    }

    /// Every error of the generation: plan errors, failed files, then the
    /// non-fatal errors (unknown keys, invalid values and entries).
    pub fn errors(&self) -> &[ConfigError] {
        &self.generation.errors
    }

    /// Keys whose value or origin differs from `previous` (a key set in only
    /// one of the two counts).
    pub fn changed(&self, previous: &Snapshot) -> BTreeSet<KeyPath> {
        self.generation.changed_keys(&previous.generation)
    }

    /// The sources of every value set in a file and of every list entry
    /// (lists in the order of [`DataApi::lists`]); no runtime layer.
    #[cfg(feature = "serde")]
    pub fn sources_report(&self) -> report::SourcesReport {
        let options = self
            .values
            .iter()
            .map(|(key, resolved)| report::OptionSource {
                key: key.to_string(),
                value: resolved.value.clone(),
                effective: None,
                origin: report::OriginReport::from(&resolved.origin),
                chain: resolved
                    .chain
                    .iter()
                    .map(|(value, origin)| report::ChainItem {
                        value: value.clone(),
                        origin: report::OriginReport::from(origin),
                    })
                    .collect(),
            })
            .collect();
        let mut lists = Vec::new();
        for list in &self.lists {
            for (index, assembled) in list.entries.iter().enumerate() {
                let entry = &assembled.entry;
                lists.push(report::EntrySource {
                    list: entry.list.clone(),
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    identity: entry.identity.as_ref().map(|identity| identity.0.clone()),
                    fields: entry.fields.iter().cloned().collect(),
                    origin: report::OriginReport::from(&entry.origin),
                    merged_from: assembled
                        .merged_from
                        .iter()
                        .map(report::OriginReport::from)
                        .collect(),
                    has_callback: entry.has_callback(),
                });
            }
        }
        report::SourcesReport {
            generation: self.generation.id,
            program: self.generation.program,
            options,
            lists,
            runtime: Vec::new(),
        }
    }

    /// Every planned file with its status; `autoreload` is true and
    /// `unmigrated` None for data programs.
    #[cfg(feature = "serde")]
    pub fn files_report(&self) -> report::FilesReport {
        use crate::stage::FileStatus;
        let files = self
            .generation
            .files
            .iter()
            .map(|(file, status)| {
                let (error, dropped_callbacks) = match status {
                    FileStatus::Ok => (None, 0),
                    FileStatus::ReusedLastGood {
                        error,
                        dropped_callbacks,
                    } => (Some(error.clone()), *dropped_callbacks),
                    FileStatus::Skipped { error } | FileStatus::Refused { error } => {
                        (Some(error.clone()), 0)
                    }
                };
                report::FileReport {
                    path: file.path.clone(),
                    layer: file.kind,
                    rank: file.rank.0,
                    status: report::FileStatusReport::from(status),
                    error,
                    warning: match &file.check {
                        FileCheck::Warning(warning) => Some(warning.clone()),
                        _ => None,
                    },
                    dropped_callbacks,
                }
            })
            .collect();
        report::FilesReport {
            generation: self.generation.id,
            program: self.generation.program,
            config_dir: self.config_dir.clone(),
            main_file: self.main_file.clone(),
            safe_mode: self.safe_mode,
            autoreload: true,
            unmigrated: None,
            files,
            errors: self.generation.errors.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn snapshot_and_api_are_send_and_sync() {
        assert_send_sync::<Snapshot>();
        assert_send_sync::<DataApi>();
    }
}
