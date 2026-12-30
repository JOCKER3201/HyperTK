//! The Lua side shared by every program: states, per-file environments, the
//! require searcher, syntax pre-checks, budgets and caller positions
//! (feature `eval`). HyperTK, no upstream counterpart.
//!
//! Everything here takes an `&mlua::Lua` and is `!Send`. mlua is built with
//! exactly the features `lua55` and `vendored`, never `send` or `async`.
//!
//! - [`new_state`] makes a state for one [`EnvKind`]: `Trusted` (hyperwm.lua)
//!   gets mlua's `ALL_SAFE` libraries (`io`, `os` and `package` present, no
//!   `debug`, no C modules, no `package.loadlib`, empty `package.path` and
//!   `package.cpath`); `Data` (hyper-shell.lua, hyperde.lua) gets only
//!   `string`, `table`, `math`, `utf8` and `os`, of which [`file_env`] hands
//!   out fresh copies and an `os` subset; `Empty` (the state file) gets the
//!   base library only. The memory limit of [`Limits`] is set. The state's
//!   `pcall`, `xpcall`, `coroutine.resume` and `coroutine.close` re-raise
//!   the time-limit error once a file's time is up, and from then on the
//!   hook raises on every instruction, so that Lua code cannot catch the
//!   error and keep running (not even through a `load` reader). Lua runs
//!   `__gc` finalizers with hooks off, so an endless finalizer (only
//!   `Trusted` code can make one) is beyond any time limit, and so is a
//!   single long C call such as a pathological pattern match.
//! - [`read_only`] wraps a table in a proxy whose writes raise an error, and
//!   [`file_env`] makes each file's own `_ENV` over a read-only base.
//! - [`install_require`] replaces `require` with the searcher of spec 2.3;
//!   [`RequireControl::enter_file`] binds it to the planned file about to
//!   run.
//! - [`precheck`] compiles a file without running it, [`run_file`] runs it
//!   under a [`Budget`], and [`caller`] gives the file and line of the Lua
//!   code that called a Rust function.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, VmState};

use crate::paths::Program;
use crate::plan::{Plan, PlannedFile};
use crate::report::ConfigError;

/// Which environment a file runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvKind {
    /// hyperwm.lua: mlua ALL_SAFE libraries.
    Trusted,
    /// Restricted (spec 9.1).
    Data,
    /// State file.
    Empty,
}

/// Time and memory limits of one generation (spec 3.6).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Wall-clock time one file may run.
    pub per_file: Duration,
    /// Wall-clock time all files of one generation may run together.
    pub per_generation: Duration,
    /// The memory limit of the Lua state, in bytes; None: no limit.
    pub memory: Option<usize>,
}

impl Limits {
    /// hyperwm.lua: 1.5 s per file, 3 s per generation, no memory limit.
    pub const HYPERWM: Limits = Limits {
        per_file: Duration::from_millis(1500),
        per_generation: Duration::from_secs(3),
        memory: None,
    };
    /// Data files: 250 ms per file, 500 ms per generation, 32 MiB.
    pub const DATA: Limits = Limits {
        per_file: Duration::from_millis(250),
        per_generation: Duration::from_millis(500),
        memory: Some(32 << 20),
    };
}

/// The message of a write to the shared base (spec 2.2); pass it as
/// [`read_only`]'s `what` for the base.
pub const BASE_READ_ONLY: &str =
    "shared globals are read-only; use a local or a helper module (lib/)";

/// Chunk names of this module's own Lua code; [`caller`] skips their frames.
const INTERNAL_PREFIX: &str = "=hypertk.";

/// The time-limit hook runs every this many VM instructions.
const HOOK_INTERVAL: u32 = 1000;

/// The error that pcall and friends re-raise once the time is up.
const TIME_UP: &str = "stopped: the time limit was reached";

/// How deep [`caller`] looks for a Lua frame.
const MAX_CALLER_LEVELS: usize = 256;

/// Wraps a catching function (pcall, coroutine.resume, ...) so that its
/// results pass through `check`, which re-raises once the time is up.
const GUARD_SOURCE: &str = "local f, check = ...\nreturn function(...) return check(f(...)) end\n";

/// Per-state data kept in mlua's application data.
struct StateData {
    /// The time limit of the running file.
    deadline: Cell<Option<Instant>>,
    /// The deadline passed while the file ran.
    expired: Cell<bool>,
    /// The hook runs on every instruction (after the deadline passed).
    escalated: Cell<bool>,
    /// Where the hook stopped the file.
    stopped_at: RefCell<Option<(PathBuf, Option<u32>)>>,
    /// The memory limit the state was made with.
    memory_limit: Cell<Option<usize>>,
    /// The time-limit hook is installed.
    hook_installed: Cell<bool>,
    /// Real paths of the chunks loaded so far (to resolve Lua's shortened
    /// chunk names in error messages).
    chunks: RefCell<Vec<PathBuf>>,
}

impl StateData {
    fn register_chunk(&self, path: &Path) {
        let mut chunks = self.chunks.borrow_mut();
        if !chunks.iter().any(|known| known == path) {
            chunks.push(path.to_path_buf());
        }
    }
}

/// The state's data, made on first use (so that states not made by
/// [`new_state`] work with this module too).
fn state_data(lua: &Lua) -> Rc<StateData> {
    if let Some(data) = lua.app_data_ref::<Rc<StateData>>() {
        return Rc::clone(&data);
    }
    let data = Rc::new(StateData {
        deadline: Cell::new(None),
        expired: Cell::new(false),
        escalated: Cell::new(false),
        stopped_at: RefCell::new(None),
        memory_limit: Cell::new(None),
        hook_installed: Cell::new(false),
        chunks: RefCell::new(Vec::new()),
    });
    lua.set_app_data(Rc::clone(&data));
    data
}

/// Installs the time-limit hook once: by [`new_state`], or by the first
/// [`run_file`] with a budget on a state made elsewhere. A program that
/// installs its own global hook afterwards replaces it and passes no
/// budget.
fn ensure_hook(lua: &Lua, data: &Rc<StateData>) -> mlua::Result<()> {
    if data.hook_installed.get() {
        return Ok(());
    }
    set_time_hook(lua, data, HOOK_INTERVAL)?;
    data.hook_installed.set(true);
    Ok(())
}

/// Sets the global time-limit hook to run every `interval` instructions.
///
/// A global hook: coroutines created by Lua code inherit it. Called from
/// inside the hook, it changes the running thread's interval.
fn set_time_hook(lua: &Lua, data: &Rc<StateData>, interval: u32) -> mlua::Result<()> {
    let hook_data = Rc::clone(data);
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(interval),
        move |lua, debug| {
            let Some(deadline) = hook_data.deadline.get() else {
                return Ok(VmState::Continue);
            };
            if Instant::now() < deadline {
                return Ok(VmState::Continue);
            }
            if !hook_data.expired.replace(true) {
                let source = debug.source();
                let path = source
                    .source
                    .as_deref()
                    .and_then(|name| name.strip_prefix('@'))
                    .map(PathBuf::from);
                let line = debug.current_line().and_then(|l| u32::try_from(l).ok());
                *hook_data.stopped_at.borrow_mut() = path.map(|path| (path, line));
            }
            // Places that catch errors without a guard (a `load` reader
            // function) would otherwise absorb the error and let the code
            // around them run on for another interval each time: from now
            // on every instruction of this thread raises, so the error
            // unwinds to `run_file`, which restores the interval.
            hook_data.escalated.set(true);
            if let Err(e) = set_time_hook(lua, &hook_data, 1) {
                log::error!("cannot tighten the time-limit hook: {e}");
            }
            Err(mlua::Error::runtime(TIME_UP))
        },
    )
}

/// A new state with the libraries of `kind`, the memory limit set, package.path/cpath emptied.
///
/// `Trusted` also loses `package.loadlib` and the default searchers
/// ([`install_require`] adds the own one). The state's catching functions
/// re-raise the time-limit error (module documentation).
pub fn new_state(kind: EnvKind, limits: &Limits) -> mlua::Result<Lua> {
    let libs = match kind {
        EnvKind::Trusted => StdLib::ALL_SAFE,
        EnvKind::Data => StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::OS,
        EnvKind::Empty => StdLib::NONE,
    };
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    let data = state_data(&lua);
    ensure_hook(&lua, &data)?;
    if let Some(limit) = limits.memory {
        lua.set_memory_limit(limit)?;
        data.memory_limit.set(Some(limit));
    }
    install_guards(&lua, &data)?;
    if kind == EnvKind::Trusted {
        let package: Table = lua.globals().raw_get("package")?;
        package.raw_set("path", "")?;
        package.raw_set("cpath", "")?;
        package.raw_set("loadlib", mlua::Value::Nil)?;
        package.raw_set("searchers", lua.create_table()?)?;
    }
    Ok(lua)
}

/// Replaces the catching functions of the state's globals with guards that
/// re-raise the time-limit error.
fn install_guards(lua: &Lua, data: &Rc<StateData>) -> mlua::Result<()> {
    let watch = Rc::clone(data);
    let check = lua.create_function(move |_, values: MultiValue| {
        if watch.expired.get() {
            Err(mlua::Error::runtime(TIME_UP))
        } else {
            Ok(values)
        }
    })?;
    let maker = lua
        .load(GUARD_SOURCE)
        .set_name(format!("{INTERNAL_PREFIX}guard"))
        .set_mode(ChunkMode::Text)
        .into_function()?;
    let guard = |table: &Table, name: &str| -> mlua::Result<()> {
        if let Ok(original) = table.raw_get::<Function>(name) {
            let wrapped: Function = maker.call((original, check.clone()))?;
            table.raw_set(name, wrapped)?;
        }
        Ok(())
    };
    let globals = lua.globals();
    guard(&globals, "pcall")?;
    guard(&globals, "xpcall")?;
    if let Ok(coroutine) = globals.raw_get::<Table>("coroutine") {
        guard(&coroutine, "resume")?;
        guard(&coroutine, "close")?;
    }
    Ok(())
}

/// A Lua value's type for messages: "nil", "an integer", "a string", ...
pub(crate) fn describe_type(value: &mlua::Value) -> String {
    match value.type_name() {
        "nil" => "nil".to_owned(),
        name if name.starts_with(['a', 'e', 'i', 'o', 'u']) => format!("an {name}"),
        name => format!("a {name}"),
    }
}

/// The message of a write to a read-only table.
fn read_only_message(what: &str, key: &mlua::Value) -> String {
    if what.contains("read-only") {
        return what.to_owned();
    }
    let key = match key {
        mlua::Value::String(s) => s.to_string_lossy(),
        mlua::Value::Integer(i) => i.to_string(),
        mlua::Value::Number(x) => x.to_string(),
        mlua::Value::Boolean(b) => b.to_string(),
        other => describe_type(other),
    };
    format!("{what} is read-only (cannot set '{key}')")
}

/// `message` prefixed with the caller's `file:line: `.
pub(crate) fn positioned(lua: &Lua, message: &str) -> String {
    match caller(lua) {
        Some((path, Some(line))) => format!("{}:{line}: {message}", path.display()),
        Some((path, None)) => format!("{}: {message}", path.display()),
        None => message.to_owned(),
    }
}

/// A read-only proxy of `table`; writes raise `"<what> is read-only ..."`.
///
/// The message is `"<what> is read-only (cannot set 'key')"`, prefixed with
/// the writer's `file:line`; a `what` that itself contains "read-only" is
/// the whole message (the base passes [`BASE_READ_ONLY`]). Reads go to
/// `table`; `pairs` and `#` see its contents; `getmetatable` on the proxy
/// gives a string, so the table behind it cannot be reached from Lua.
pub fn read_only(lua: &Lua, table: Table, what: &str) -> mlua::Result<Table> {
    let proxy = lua.create_table()?;
    let meta = lua.create_table_with_capacity(0, 5)?;
    meta.raw_set("__index", table.clone())?;
    let what = what.to_owned();
    meta.raw_set(
        "__newindex",
        lua.create_function(
            move |lua, (_, key, _): (mlua::Value, mlua::Value, mlua::Value)| -> mlua::Result<()> {
                Err(mlua::Error::runtime(positioned(
                    lua,
                    &read_only_message(&what, &key),
                )))
            },
        )?,
    )?;
    let next: Function = lua.globals().raw_get("next")?;
    let inner = table.clone();
    let iterate = lua.create_function(move |_, (_, key): (mlua::Value, mlua::Value)| {
        next.call::<MultiValue>((inner.clone(), key))
    })?;
    meta.raw_set(
        "__pairs",
        lua.create_function(move |_, proxy: mlua::Value| {
            Ok((iterate.clone(), proxy, mlua::Value::Nil))
        })?,
    )?;
    let inner = table;
    meta.raw_set(
        "__len",
        lua.create_function(move |_, _: mlua::Value| Ok(inner.raw_len()))?,
    )?;
    meta.raw_set("__metatable", "read-only")?;
    proxy.set_metatable(Some(meta))?;
    Ok(proxy)
}

/// A shallow copy of a library table.
fn copy_table(lua: &Lua, table: &Table) -> mlua::Result<Table> {
    let copy = lua.create_table()?;
    table.for_each(|key: mlua::Value, value: mlua::Value| copy.raw_set(key, value))?;
    Ok(copy)
}

/// A fresh per-file _ENV over a read-only `base` (Data: fresh std table copies; _G = the env).
///
/// - `Trusted`: an empty table whose metatable's `__index` is `base`, with
///   `_G` naming the table itself (a global assignment stays in the file).
/// - `Data`: the same, plus fresh copies of `string`, `table`, `math` and
///   `utf8`, and `os` with only `getenv`, `time`, `date` and `clock`, from
///   the state's real libraries. A file may change its copies; later files
///   get their own. The base itself must hold only what spec 9.1 allows
///   (`data::evaluate` builds it so).
/// - `Empty`: a fresh empty table without metatable; `base` is not used.
pub fn file_env(lua: &Lua, base: &Table, kind: EnvKind) -> mlua::Result<Table> {
    let env = lua.create_table()?;
    if kind == EnvKind::Empty {
        return Ok(env);
    }
    let meta = lua.create_table_with_capacity(0, 1)?;
    meta.raw_set("__index", base.clone())?;
    env.set_metatable(Some(meta))?;
    env.raw_set("_G", env.clone())?;
    if kind == EnvKind::Data {
        let globals = lua.globals();
        for name in ["string", "table", "math", "utf8"] {
            if let Ok(library) = globals.raw_get::<Table>(name) {
                env.raw_set(name, copy_table(lua, &library)?)?;
            }
        }
        if let Ok(os) = globals.raw_get::<Table>("os") {
            let subset = lua.create_table_with_capacity(0, 4)?;
            for name in ["getenv", "time", "date", "clock"] {
                subset.raw_set(name, os.raw_get::<mlua::Value>(name)?)?;
            }
            env.raw_set("os", subset)?;
        }
    }
    Ok(env)
}

/// The base of data files (spec 9.1): `pairs`, `ipairs`, `next`, `type`,
/// `tostring`, `tonumber`, `select`, `error`, `assert`, `pcall`, `xpcall`,
/// `rawequal`, `rawlen`, and a `print` that goes to the log. The caller
/// adds its API and wraps it with [`read_only`].
pub(crate) fn data_base(lua: &Lua) -> mlua::Result<Table> {
    const NAMES: [&str; 13] = [
        "pairs", "ipairs", "next", "type", "tostring", "tonumber", "select", "error", "assert",
        "pcall", "xpcall", "rawequal", "rawlen",
    ];
    let globals = lua.globals();
    let base = lua.create_table_with_capacity(0, NAMES.len() + 1)?;
    for name in NAMES {
        base.raw_set(name, globals.raw_get::<mlua::Value>(name)?)?;
    }
    base.raw_set(
        "print",
        lua.create_function(|lua, args: MultiValue| {
            let text: Vec<String> = args
                .iter()
                .map(|value| {
                    value
                        .to_string()
                        .unwrap_or_else(|_| value.type_name().to_owned())
                })
                .collect();
            log::info!("{}", positioned(lua, &text.join("\t")));
            Ok(())
        })?,
    )?;
    Ok(base)
}

/// Installs the generation's require (spec 2.3): lib dir of the current file's layer,
/// relative/~/absolute paths for Trusted, refusal of planned entries, per-file cache.
///
/// `require(name)` searches `<main>.d/lib/<name>.lua` and
/// `<main>.d/lib/<name>/init.lua` of the current planned file's layer
/// (dots in `name` become directory separators). `Trusted` also takes
/// `./x` and `../x` (relative to the directory of the file that calls
/// `require`), `~/x` and absolute paths, each as given or with `.lua`
/// appended. A path that, after realpath, is a planned entry
/// ([`Plan::is_planned_entry`]) is refused with spec 2.3's message, which
/// fails the requiring file. Each planned file has its own cache, so a
/// helper runs once per requiring file, in a fresh environment of its own
/// ([`file_env`] over the requiring file's base) with the requiring file's
/// rank; a require cycle is an error. Every resolved path and its symlink
/// target go to `on_resolved`. There is no `./?.lua`, no `LUA_PATH`, no C
/// module. The function replaces the state's global `require`;
/// [`RequireControl::enter_file`] also puts it in each file's environment.
pub fn install_require(
    lua: &Lua,
    plan: Rc<Plan>,
    kind: EnvKind,
    on_resolved: Rc<dyn Fn(&Path)>,
) -> mlua::Result<RequireControl> {
    let inner = Rc::new(RequireInner {
        plan,
        kind,
        on_resolved,
        current: RefCell::new(None),
        base: RefCell::new(None),
        cache: RefCell::new(HashMap::new()),
        loading: RefCell::new(Vec::new()),
        function: RefCell::new(None),
    });
    let state = Rc::clone(&inner);
    let function = lua.create_function(move |lua, name: mlua::Value| state.require(lua, name))?;
    *inner.function.borrow_mut() = Some(function.clone());
    lua.globals().raw_set("require", function)?;
    Ok(RequireControl { inner })
}

/// Binds the generation's `require` to the planned file about to run.
pub struct RequireControl {
    inner: Rc<RequireInner>,
}

impl RequireControl {
    /// Before running a planned file.
    ///
    /// Starts the file's own require cache, takes the helpers' base from
    /// `env`'s metatable (as [`file_env`] made it) and sets `env.require`.
    pub fn enter_file(&self, file: &PlannedFile, env: &Table) {
        *self.inner.current.borrow_mut() = Some(file.clone());
        self.inner.cache.borrow_mut().clear();
        self.inner.loading.borrow_mut().clear();
        let base = env
            .metatable()
            .and_then(|meta| meta.raw_get::<Table>("__index").ok());
        *self.inner.base.borrow_mut() = base;
        let function = self.inner.function.borrow().clone();
        if let Some(function) = function
            && let Err(e) = env.raw_set("require", function)
        {
            log::error!("{}: cannot set require: {e}", file.path.display());
        }
    }
}

struct RequireInner {
    plan: Rc<Plan>,
    kind: EnvKind,
    on_resolved: Rc<dyn Fn(&Path)>,
    /// The planned file being evaluated.
    current: RefCell<Option<PlannedFile>>,
    /// The base of the current file's environment.
    base: RefCell<Option<Table>>,
    /// The current file's loaded helpers, by real path.
    cache: RefCell<HashMap<PathBuf, mlua::Value>>,
    /// Helpers being loaded (cycle detection).
    loading: RefCell<Vec<PathBuf>>,
    /// The require function itself (for helper environments).
    function: RefCell<Option<Function>>,
}

impl RequireInner {
    fn require(&self, lua: &Lua, name: mlua::Value) -> mlua::Result<mlua::Value> {
        let fail = |message: String| mlua::Error::runtime(positioned(lua, &message));
        let name = match &name {
            mlua::Value::String(s) => match s.to_str() {
                Ok(text) => text.to_owned(),
                Err(_) => return Err(fail("require: the module name is not valid UTF-8".into())),
            },
            other => {
                return Err(fail(format!(
                    "require expects a module name (a string), got {}",
                    describe_type(other)
                )));
            }
        };
        let Some(file) = self.current.borrow().clone() else {
            return Err(fail(
                "require is available only while a settings file is evaluated".into(),
            ));
        };
        let requirer = caller(lua)
            .map(|(path, _)| path)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| file.real_path.clone());
        let candidates = self.candidates(&file, &requirer, &name).map_err(fail)?;
        let Some(found) = candidates
            .iter()
            .find(|candidate| fs::metadata(candidate).is_ok_and(|meta| meta.is_file()))
            .cloned()
        else {
            let tried: Vec<String> = candidates
                .iter()
                .map(|candidate| format!("\n\tno file '{}'", candidate.display()))
                .collect();
            return Err(fail(format!(
                "module '{name}' not found:{}",
                tried.concat()
            )));
        };
        let real = fs::canonicalize(&found)
            .map_err(|e| fail(format!("cannot resolve '{}': {e}", found.display())))?;
        if self.plan.is_planned_entry(&real) || self.plan.is_planned_entry(&found) {
            return Err(fail(refusal(&real, self.plan.program)));
        }
        // Every resolution reaches the watcher, also a second path to a
        // helper already loaded (a symlink of its own).
        (self.on_resolved)(&found);
        if real != found {
            (self.on_resolved)(&real);
        }
        if let Some(value) = self.cache.borrow().get(&real) {
            return Ok(value.clone());
        }
        if self.loading.borrow().contains(&real) {
            return Err(fail(format!(
                "require cycle: '{}' is already being loaded",
                real.display()
            )));
        }
        let bytes =
            fs::read(&real).map_err(|e| fail(format!("cannot read '{}': {e}", real.display())))?;
        state_data(lua).register_chunk(&real);
        let base = self
            .base
            .borrow()
            .clone()
            .ok_or_else(|| fail("require is not available in this environment".into()))?;
        let env = file_env(lua, &base, self.kind)?;
        if let Some(function) = self.function.borrow().clone() {
            env.raw_set("require", function)?;
        }
        let chunk = lua
            .load(&bytes[..])
            .set_name(chunk_name(&real))
            .set_mode(ChunkMode::Text)
            .set_environment(env)
            .into_function()?;
        self.loading.borrow_mut().push(real.clone());
        let result = chunk.call::<mlua::Value>((name.as_str(), real.to_string_lossy().as_ref()));
        self.loading.borrow_mut().retain(|path| path != &real);
        let value = match result? {
            mlua::Value::Nil => mlua::Value::Boolean(true),
            value => value,
        };
        self.cache.borrow_mut().insert(real, value.clone());
        Ok(value)
    }

    /// The paths `require(name)` tries, in order.
    fn candidates(
        &self,
        file: &PlannedFile,
        requirer: &Path,
        name: &str,
    ) -> Result<Vec<PathBuf>, String> {
        let lib = self.plan.lib_dir(file);
        let explicit = name.starts_with("./")
            || name.starts_with("../")
            || name.starts_with('/')
            || name.starts_with("~/");
        if explicit {
            if self.kind != EnvKind::Trusted {
                return Err(format!(
                    "cannot require '{name}': data files load helpers only from {}",
                    lib.display()
                ));
            }
            let path = if let Some(rest) = name.strip_prefix("~/") {
                match std::env::var_os("HOME").filter(|home| !home.is_empty()) {
                    Some(home) => PathBuf::from(home).join(rest),
                    None => return Err(format!("cannot require '{name}': HOME is not set")),
                }
            } else if name.starts_with('/') {
                PathBuf::from(name)
            } else {
                requirer
                    .parent()
                    .map(|dir| dir.join(name))
                    .unwrap_or_else(|| PathBuf::from(name))
            };
            let path = lexically_normal(&path);
            let mut out = vec![path.clone()];
            if !name.ends_with(".lua") {
                let mut with_suffix = path.into_os_string();
                with_suffix.push(".lua");
                out.push(PathBuf::from(with_suffix));
            }
            return Ok(out);
        }
        let relative = name.replace('.', "/");
        if relative.is_empty() || relative.split('/').any(str::is_empty) {
            return Err(format!("invalid module name '{name}'"));
        }
        Ok(vec![
            lib.join(format!("{relative}.lua")),
            lib.join(&relative).join("init.lua"),
        ])
    }
}

/// `path` without `.` components and with each `..` applied to the
/// component before it (no file system access; the real path is resolved
/// separately).
fn lexically_normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // The root's parent is the root.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(component),
            },
            other => out.push(other),
        }
    }
    out
}

/// Spec 2.3's refusal of a planned entry.
fn refusal(real: &Path, program: Program) -> String {
    let directory = real
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned());
    match directory {
        Some(directory) if directory.ends_with(".d") => format!(
            "modules of {directory} load automatically; shared code belongs in a \
             sub-directory such as {directory}/lib/"
        ),
        _ => format!(
            "{} is a settings file that loads automatically; shared code belongs in a \
             sub-directory such as {}/lib/",
            real.display(),
            program.module_dir_name()
        ),
    }
}

/// "@<path>": Lua's chunk name for a file.
fn chunk_name(path: &Path) -> String {
    format!("@{}", path.display())
}

/// Reads the file and compiles it in text mode without running it.
///
/// Returns the bytes for [`run_file`]. A binary chunk is a syntax error.
pub fn precheck(lua: &Lua, file: &PlannedFile) -> Result<Vec<u8>, ConfigError> {
    let bytes = fs::read(&file.path).map_err(|e| ConfigError {
        file: Some(file.path.clone()),
        line: None,
        message: format!("cannot read the file: {e}"),
    })?;
    state_data(lua).register_chunk(&file.real_path);
    lua.load(&bytes[..])
        .set_name(chunk_name(&file.real_path))
        .set_mode(ChunkMode::Text)
        .into_function()
        .map_err(|e| error_from_lua(lua, file, &e))?;
    Ok(bytes)
}

/// Runs a prechecked chunk named "@<real_path>" in `env`. With `budget`, an instruction
/// hook enforces Limits (HyperWM may pass None and keep its own watchdog).
///
/// The file may run for the per-file time, and at most until the
/// generation's time (counted from [`Budget::new`]) is used up; when it is
/// used up before the file starts, the file fails without running. A limit
/// too large for the clock (`Duration::MAX`) is no limit. Errors
/// carry the position of the failure (the planned path for the file itself,
/// the real path for a helper), without the position in the message.
pub fn run_file(
    lua: &Lua,
    file: &PlannedFile,
    bytes: &[u8],
    env: Table,
    budget: Option<&mut Budget>,
) -> Result<(), ConfigError> {
    let internal = |e: mlua::Error| ConfigError {
        file: Some(file.path.clone()),
        line: None,
        message: format!("internal error: {e}"),
    };
    let data = state_data(lua);
    data.register_chunk(&file.real_path);
    let function = lua
        .load(bytes)
        .set_name(chunk_name(&file.real_path))
        .set_mode(ChunkMode::Text)
        .set_environment(env)
        .into_function()
        .map_err(|e| error_from_lua(lua, file, &e))?;

    let mut armed: Option<String> = None;
    if let Some(budget) = budget {
        let now = Instant::now();
        let file_message = || {
            format!(
                "stopped: the file ran longer than {} ms",
                budget.limits.per_file.as_millis()
            )
        };
        let generation_message = || {
            format!(
                "stopped: the time limit of {} ms per generation was used up",
                budget.limits.per_generation.as_millis()
            )
        };
        // A limit too large for an Instant is no limit.
        let generation_end = budget.started.checked_add(budget.limits.per_generation);
        if generation_end.is_some_and(|end| now >= end) {
            return Err(ConfigError {
                file: Some(file.path.clone()),
                line: None,
                message: format!(
                    "not evaluated: the time limit of {} ms per generation was used up",
                    budget.limits.per_generation.as_millis()
                ),
            });
        }
        let file_end = now.checked_add(budget.limits.per_file);
        let deadline = match (file_end, generation_end) {
            (Some(file_end), Some(generation_end)) if generation_end < file_end => {
                Some((generation_end, generation_message()))
            }
            (Some(file_end), _) => Some((file_end, file_message())),
            (None, Some(generation_end)) => Some((generation_end, generation_message())),
            (None, None) => None,
        };
        if let Some((deadline, message)) = deadline {
            ensure_hook(lua, &data).map_err(internal)?;
            data.expired.set(false);
            data.stopped_at.borrow_mut().take();
            data.deadline.set(Some(deadline));
            armed = Some(message);
        }
    }

    let result = function.call::<()>(());

    if let Some(message) = armed {
        data.deadline.set(None);
        if data.escalated.replace(false)
            && let Err(e) = set_time_hook(lua, &data, HOOK_INTERVAL)
        {
            log::error!("cannot restore the time-limit hook: {e}");
        }
        let expired = data.expired.replace(false);
        let stopped_at = data.stopped_at.borrow_mut().take();
        if expired {
            let (path, line) = match stopped_at {
                Some((path, line)) => (display_path(file, &path), line),
                None => (file.path.clone(), None),
            };
            return Err(ConfigError {
                file: Some(path),
                line,
                message,
            });
        }
    }
    result.map_err(|e| error_from_lua(lua, file, &e))
}

/// The planned path for the file's own real path, else `path` (a helper).
fn display_path(file: &PlannedFile, path: &Path) -> PathBuf {
    if path == file.real_path {
        file.path.clone()
    } else {
        path.to_path_buf()
    }
}

/// The error a Rust callback raised (through any number of wrappers).
fn root_cause(error: &mlua::Error) -> &mlua::Error {
    let mut current = error;
    loop {
        match current {
            mlua::Error::CallbackError { cause, .. } => current = cause,
            mlua::Error::WithContext { cause, .. } => current = cause,
            other => return other,
        }
    }
}

/// A Lua error as a [`ConfigError`] about `file`.
fn error_from_lua(lua: &Lua, file: &PlannedFile, error: &mlua::Error) -> ConfigError {
    let data = state_data(lua);
    let message = match root_cause(error) {
        mlua::Error::MemoryError(_) => {
            let limit = data.memory_limit.get();
            return ConfigError {
                file: Some(file.path.clone()),
                line: None,
                message: match limit {
                    Some(limit) => format!(
                        "not enough memory: the limit of {} MiB was reached",
                        limit >> 20
                    ),
                    None => "not enough memory".to_owned(),
                },
            };
        }
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::RuntimeError(message) => message.clone(),
        other => other.to_string(),
    };
    // mlua appends a traceback to errors raised by Lua code; the position
    // already says where.
    let message = match message.find("\nstack traceback:") {
        Some(end) => message[..end].to_owned(),
        None => message,
    };
    // The file's own chunk first: a shortened name that ends like several
    // known paths most likely means the file that failed.
    let mut known: Vec<PathBuf> = vec![file.real_path.clone()];
    known.extend(
        data.chunks
            .borrow()
            .iter()
            .filter(|path| **path != file.real_path)
            .cloned(),
    );
    match split_position(&message, &known) {
        Some((path, line, text)) => ConfigError {
            file: Some(display_path(file, &path)),
            line: Some(line),
            message: text,
        },
        None => ConfigError {
            file: Some(file.path.clone()),
            line: None,
            message,
        },
    }
}

/// Splits Lua's `"<chunk>:<line>: text"` when `<chunk>` names a file:
/// a known chunk path, an absolute path, or Lua's shortened form
/// `"...<end of a known path>"`.
fn split_position(message: &str, known: &[PathBuf]) -> Option<(PathBuf, u32, String)> {
    let (index, _) = message.match_indices(':').find(|(index, _)| {
        let rest = &message[index + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(':')
    })?;
    let source = &message[..index];
    let rest = &message[index + 1..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let line: u32 = rest[..digits].parse().ok()?;
    let text = rest[digits + 1..].trim_start().to_owned();
    let path = if let Some(tail) = source.strip_prefix("...") {
        known
            .iter()
            .find(|path| path.to_string_lossy().ends_with(tail))?
            .clone()
    } else if let Some(path) = known.iter().find(|path| path.as_os_str() == source) {
        path.clone()
    } else if Path::new(source).is_absolute() {
        PathBuf::from(source)
    } else {
        return None;
    };
    Some((path, line, text))
}

/// The time budget of one generation; made when the generation starts.
pub struct Budget {
    limits: Limits,
    started: Instant,
}

impl Budget {
    /// A budget whose generation time starts now.
    pub fn new(limits: &Limits) -> Budget {
        Budget {
            limits: *limits,
            started: Instant::now(),
        }
    }
}

/// File and line of the first Lua (non-C) caller; chunk names "@/abs" give the path.
///
/// The line is the current line of that frame: for a call, the line Lua
/// records for it, which is where the call's argument starts (usually the
/// call's first line; `f` and `{` on separate lines give the line of `{`).
/// Frames of this module's own Lua code
/// are skipped. A chunk not named after a file gives Lua's short source
/// name as the path. None outside any Lua call.
pub fn caller(lua: &Lua) -> Option<(PathBuf, Option<u32>)> {
    for level in 0..MAX_CALLER_LEVELS {
        let (what, source, short, line) = lua.inspect_stack(level, |debug| {
            let source = debug.source();
            (
                source.what,
                source.source.map(|s| s.into_owned()),
                source.short_src.map(|s| s.into_owned()),
                debug.current_line(),
            )
        })?;
        if what == "C" {
            continue;
        }
        let line = line.and_then(|l| u32::try_from(l).ok());
        match source {
            Some(name) if name.starts_with(INTERNAL_PREFIX) => continue,
            Some(name) if name.starts_with('@') => return Some((PathBuf::from(&name[1..]), line)),
            _ => return Some((PathBuf::from(short.unwrap_or_default()), line)),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_split_from_full_and_shortened_chunk_names() {
        let known = vec![PathBuf::from(
            "/a/very/long/dir/cfg/hyper-shell.lua.d/10-x.lua",
        )];
        assert_eq!(
            split_position(
                "/a/very/long/dir/cfg/hyper-shell.lua.d/10-x.lua:40: boom",
                &known
            ),
            Some((known[0].clone(), 40, "boom".to_owned()))
        );
        assert_eq!(
            split_position("...cfg/hyper-shell.lua.d/10-x.lua:3: bad: thing", &known),
            Some((known[0].clone(), 3, "bad: thing".to_owned()))
        );
        assert_eq!(
            split_position("/other/file.lua:7: x", &known),
            Some((PathBuf::from("/other/file.lua"), 7, "x".to_owned()))
        );
        assert_eq!(split_position("[string \"x\"]:1: y", &known), None);
        assert_eq!(split_position("no position here", &known), None);
        assert_eq!(split_position("...unknown.lua:1: z", &known), None);
    }

    #[test]
    fn read_only_messages_name_the_table_or_use_the_given_text() {
        let lua = Lua::new();
        let key = mlua::Value::String(lua.create_string("x").unwrap());
        assert_eq!(
            read_only_message("hypershell", &key),
            "hypershell is read-only (cannot set 'x')"
        );
        assert_eq!(read_only_message(BASE_READ_ONLY, &key), BASE_READ_ONLY);
    }

    #[test]
    fn explicit_paths_are_normalised_lexically() {
        assert_eq!(
            lexically_normal(Path::new("/c/hyperwm.lua.d/../../shared/./util.lua")),
            PathBuf::from("/shared/util.lua")
        );
        assert_eq!(lexically_normal(Path::new("/../x")), PathBuf::from("/x"));
    }

    #[test]
    fn refusals_name_the_module_directory() {
        assert_eq!(
            refusal(Path::new("/c/hyperwm.lua.d/00-b.lua"), Program::HyperWm),
            "modules of hyperwm.lua.d load automatically; shared code belongs in a \
             sub-directory such as hyperwm.lua.d/lib/"
        );
        assert!(
            refusal(Path::new("/c/hyperde.lua"), Program::HyperDe)
                .contains("sub-directory such as hyperde.lua.d/lib/")
        );
    }
}
