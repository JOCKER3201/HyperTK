//! Integration tests of the Lua side (`lua`): states, environments,
//! read-only proxies, the trusted require, budgets and caller positions.
//! HyperTK, no upstream counterpart.

#![cfg(feature = "eval")]

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use common::{locations, tmp_dir, write_file};
use hypertk_luaconf::lua::{
    BASE_READ_ONLY, Budget, EnvKind, Limits, caller, file_env, install_require, new_state,
    precheck, read_only, run_file,
};
use hypertk_luaconf::paths::Program;
use hypertk_luaconf::plan::{Plan, PlannedFile};
use hypertk_luaconf::report::ConfigError;

/// Results a test file hands back through `record(key, value)`.
type Records = Rc<RefCell<Vec<(String, String)>>>;

/// Each planned file's result.
type FileResults = Vec<(PathBuf, Result<(), ConfigError>)>;

/// A position [`caller`] returned.
type Position = Option<(PathBuf, Option<u32>)>;

/// A trusted state whose base is a read-only view of the globals plus
/// `record`.
fn trusted(limits: &Limits) -> (mlua::Lua, mlua::Table, Records) {
    let lua = new_state(EnvKind::Trusted, limits).expect("a state");
    let records: Records = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&records);
    let record = lua
        .create_function(move |_, (key, value): (String, mlua::Value)| {
            let text = value.to_string().unwrap_or_default();
            sink.borrow_mut().push((key, text));
            Ok(())
        })
        .unwrap();
    let base = lua.create_table().unwrap();
    lua.globals()
        .for_each(|k: mlua::Value, v: mlua::Value| base.raw_set(k, v))
        .unwrap();
    base.raw_set("_G", mlua::Value::Nil).unwrap();
    base.raw_set("record", record).unwrap();
    let base = read_only(&lua, base, BASE_READ_ONLY).unwrap();
    (lua, base, records)
}

fn get(records: &Records, key: &str) -> Option<String> {
    records
        .borrow()
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

fn hyperwm_plan(root: &Path) -> Plan {
    Plan::build(Program::HyperWm, &locations(root, None, false), None)
}

/// Runs every planned file of `plan` in its own environment, with the
/// trusted require installed; returns each file's result.
fn run_plan(
    lua: &mlua::Lua,
    base: &mlua::Table,
    plan: &Plan,
    budget: Option<&mut Budget>,
) -> (FileResults, Vec<PathBuf>) {
    let resolved: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&resolved);
    let require = install_require(
        lua,
        Rc::new(plan.clone()),
        EnvKind::Trusted,
        Rc::new(move |path: &Path| sink.borrow_mut().push(path.to_path_buf())),
    )
    .unwrap();
    let mut budget = budget;
    let mut results = Vec::new();
    for file in &plan.files {
        let result = precheck(lua, file).and_then(|bytes| {
            let env = file_env(lua, base, EnvKind::Trusted).unwrap();
            require.enter_file(file, &env);
            run_file(lua, file, &bytes, env, budget.as_deref_mut())
        });
        results.push((file.path.clone(), result));
    }
    let resolved = resolved.borrow().clone();
    (results, resolved)
}

fn result_of<'a>(
    results: &'a [(PathBuf, Result<(), ConfigError>)],
    path: &Path,
) -> &'a Result<(), ConfigError> {
    &results.iter().find(|(p, _)| p == path).unwrap().1
}

#[test]
fn a_trusted_state_has_the_safe_libraries_without_loaders() {
    let lua = new_state(EnvKind::Trusted, &Limits::HYPERWM).unwrap();
    let checks: Vec<bool> = lua
        .load(
            r#"return {
  type(io) == "table", type(os.execute) == "function", type(package) == "table",
  debug == nil, package.loadlib == nil, package.path == "", package.cpath == "",
  #package.searchers == 0, type(require) == "function", type(coroutine) == "table",
  type(load) == "function",
}"#,
        )
        .eval()
        .unwrap();
    assert_eq!(checks, vec![true; 11]);
}

#[test]
fn data_and_empty_states_load_only_their_libraries() {
    let lua = new_state(EnvKind::Data, &Limits::DATA).unwrap();
    let checks: Vec<bool> = lua
        .load("return { io == nil, package == nil, debug == nil, coroutine == nil, type(string) == 'table', type(os) == 'table' }")
        .eval()
        .unwrap();
    assert_eq!(checks, vec![true; 6]);
    let lua = new_state(EnvKind::Empty, &Limits::DATA).unwrap();
    let checks: Vec<bool> = lua
        .load("return { string == nil, os == nil, io == nil, type(pairs) == 'function' }")
        .eval()
        .unwrap();
    assert_eq!(checks, vec![true; 4]);
}

#[test]
fn read_only_proxies_refuse_writes_and_still_read_and_iterate() {
    let lua = new_state(EnvKind::Trusted, &Limits::HYPERWM).unwrap();
    let inner = lua.create_table().unwrap();
    inner.raw_set("a", 1).unwrap();
    inner.raw_set(1, "x").unwrap();
    let proxy = read_only(&lua, inner, "hyperwm").unwrap();
    lua.globals().raw_set("api", proxy).unwrap();
    let (a, count, len, meta): (i64, i64, i64, String) = lua
        .load("local n = 0 for _ in pairs(api) do n = n + 1 end return api.a, n, #api, getmetatable(api)")
        .eval()
        .unwrap();
    assert_eq!((a, count, len, meta.as_str()), (1, 2, 1, "read-only"));
    let error = lua
        .load("api.b = 2")
        .set_name("@/virtual/test.lua")
        .exec()
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("/virtual/test.lua:1: hyperwm is read-only (cannot set 'b')"),
        "{error}"
    );
}

#[test]
fn every_file_gets_its_own_environment_over_a_read_only_base() {
    let root = tmp_dir("lua-env-trusted");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(
        &modules.join("20-y.lua"),
        "record('y_sees', tostring(shared))\n",
    );
    write_file(
        &modules.join("10-x.lua"),
        "shared = 1\nrecord('x_own', tostring(shared))\nrecord('x_g', tostring(_G == _ENV))\n",
    );
    write_file(
        &modules.join("05-w.lua"),
        "record('w_sees', tostring(shared))\ngetmetatable(_ENV).__index.shared = 2\n",
    );
    write_file(
        &root.join("cfg/hyperwm.lua"),
        "record('main_sees', tostring(shared))\n",
    );
    let (lua, base, records) = trusted(&Limits::HYPERWM);
    let plan = hyperwm_plan(&root);
    let (results, _) = run_plan(&lua, &base, &plan, None);
    assert_eq!(get(&records, "y_sees").as_deref(), Some("nil"));
    assert_eq!(get(&records, "x_own").as_deref(), Some("1"));
    assert_eq!(get(&records, "x_g").as_deref(), Some("true"));
    assert_eq!(get(&records, "w_sees").as_deref(), Some("nil"));
    assert_eq!(get(&records, "main_sees").as_deref(), Some("nil"));
    let error = result_of(&results, &modules.join("05-w.lua"))
        .as_ref()
        .unwrap_err();
    assert_eq!(error.line, Some(2));
    assert_eq!(error.message, BASE_READ_ONLY);
}

#[test]
fn an_empty_environment_is_an_empty_table() {
    let lua = new_state(EnvKind::Empty, &Limits::DATA).unwrap();
    let base = lua.create_table().unwrap();
    base.raw_set("x", 1).unwrap();
    let env = file_env(&lua, &base, EnvKind::Empty).unwrap();
    assert!(env.metatable().is_none());
    assert_eq!(env.raw_len(), 0);
    let value: Option<i64> = lua.load("return x").set_environment(env).eval().unwrap();
    assert_eq!(value, None);
}

#[test]
fn caller_names_the_file_and_the_line_lua_records_for_the_call() {
    let lua = new_state(EnvKind::Trusted, &Limits::HYPERWM).unwrap();
    let seen: Rc<RefCell<Position>> = Rc::new(RefCell::new(None));
    let sink = Rc::clone(&seen);
    let probe = lua
        .create_function(move |lua, _: mlua::Value| {
            *sink.borrow_mut() = caller(lua);
            Ok(())
        })
        .unwrap();
    lua.globals().raw_set("probe", probe).unwrap();
    lua.load("local x = 1\n\nprobe{\n  a = 1,\n  b = 2,\n}\n")
        .set_name("@/virtual/dir/file.lua")
        .exec()
        .unwrap();
    assert_eq!(
        seen.borrow().clone(),
        Some((PathBuf::from("/virtual/dir/file.lua"), Some(3)))
    );
    // Called through pcall (the guard's own frame is skipped).
    lua.load("\npcall(probe, {})\n")
        .set_name("@/virtual/other.lua")
        .exec()
        .unwrap();
    assert_eq!(
        seen.borrow().clone(),
        Some((PathBuf::from("/virtual/other.lua"), Some(2)))
    );
    // Lua records a call at the line where its argument starts, which the
    // editor accepts as the call's provenance line too.
    lua.load("probe\n\n{\n  a = 1,\n}\n")
        .set_name("@/virtual/later.lua")
        .exec()
        .unwrap();
    assert_eq!(
        seen.borrow().clone(),
        Some((PathBuf::from("/virtual/later.lua"), Some(3)))
    );
    assert_eq!(caller(&lua), None);
}

#[test]
fn precheck_reports_syntax_errors_and_refuses_binary_chunks() {
    let root = tmp_dir("lua-env-precheck");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(&modules.join("10-bad.lua"), "local a = 1\nlocal b = = 2\n");
    std::fs::write(modules.join("20-binary.lua"), b"\x1bLua\x55\x00binary").unwrap();
    write_file(&modules.join("30-good.lua"), "return 1\n");
    let lua = new_state(EnvKind::Trusted, &Limits::HYPERWM).unwrap();
    let plan = hyperwm_plan(&root);
    let file = |name: &str| -> &PlannedFile { plan.file(&modules.join(name)).unwrap() };
    let error = precheck(&lua, file("10-bad.lua")).unwrap_err();
    assert_eq!(
        error.file.as_deref(),
        Some(modules.join("10-bad.lua").as_path())
    );
    assert_eq!(error.line, Some(2));
    assert!(
        error.message.contains("unexpected symbol"),
        "{}",
        error.message
    );
    let error = precheck(&lua, file("20-binary.lua")).unwrap_err();
    assert!(error.message.contains("binary"), "{}", error.message);
    assert_eq!(precheck(&lua, file("30-good.lua")).unwrap(), b"return 1\n");
}

#[test]
fn the_trusted_require_takes_relative_and_absolute_paths() {
    let root = tmp_dir("lua-env-require");
    let modules = root.join("cfg/hyperwm.lua.d");
    let shared = root.join("shared");
    write_file(
        &shared.join("util.lua"),
        "return { name = 'util', dir = require('./sibling') }\n",
    );
    write_file(&shared.join("sibling.lua"), "return 'sibling'\n");
    write_file(&modules.join("lib/h.lua"), "return 'lib'\n");
    std::os::unix::fs::symlink("../../../shared/util.lua", modules.join("lib/link.lua")).unwrap();
    write_file(
        &modules.join("10-x.lua"),
        &format!(
            "local u = require('../../shared/util')\nrecord('rel', u.name .. '/' .. u.dir)\nrecord('abs', require('{}').name)\nrecord('lib', require('h'))\nrecord('link', require('link').name)\n",
            shared.join("util.lua").display()
        ),
    );
    let (lua, base, records) = trusted(&Limits::HYPERWM);
    let plan = hyperwm_plan(&root);
    let (results, resolved) = run_plan(&lua, &base, &plan, None);
    assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
    assert_eq!(get(&records, "rel").as_deref(), Some("util/sibling"));
    assert_eq!(get(&records, "abs").as_deref(), Some("util"));
    assert_eq!(get(&records, "lib").as_deref(), Some("lib"));
    assert_eq!(get(&records, "link").as_deref(), Some("util"));
    // The symlink and its target both reach the watcher.
    assert!(
        resolved.contains(&modules.join("lib/link.lua")),
        "{resolved:?}"
    );
    assert!(resolved.contains(&shared.join("util.lua")), "{resolved:?}");
    assert!(
        resolved.contains(&shared.join("sibling.lua")),
        "{resolved:?}"
    );
}

#[test]
fn the_trusted_require_refuses_modules_and_main_files() {
    let root = tmp_dir("lua-env-require-refused");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(&modules.join("00-b.lua"), "record('b', 'ran')\n");
    write_file(&modules.join("99-a.lua"), "require('./00-b.lua')\n");
    write_file(&root.join("cfg/hyperde.lua"), "-- another program\n");
    write_file(
        &modules.join("50-m.lua"),
        &format!("require('{}')\n", root.join("cfg/hyperde.lua").display()),
    );
    let (lua, base, records) = trusted(&Limits::HYPERWM);
    let plan = hyperwm_plan(&root);
    let (results, _) = run_plan(&lua, &base, &plan, None);
    let error = result_of(&results, &modules.join("99-a.lua"))
        .as_ref()
        .unwrap_err();
    assert_eq!(error.line, Some(1));
    assert_eq!(
        error.message,
        "modules of hyperwm.lua.d load automatically; shared code belongs in a \
         sub-directory such as hyperwm.lua.d/lib/"
    );
    let error = result_of(&results, &modules.join("50-m.lua"))
        .as_ref()
        .unwrap_err();
    assert!(
        error
            .message
            .contains("is a settings file that loads automatically"),
        "{}",
        error.message
    );
    // 00-b ran exactly once, in its own turn.
    let runs = records.borrow().iter().filter(|(k, _)| k == "b").count();
    assert_eq!(runs, 1);
    assert!(result_of(&results, &modules.join("00-b.lua")).is_ok());
}

#[test]
fn helper_errors_carry_the_helper_position() {
    let root = tmp_dir("lua-env-helper-error");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(
        &modules.join("lib/bad.lua"),
        "local x = 1\nerror('helper broke')\n",
    );
    write_file(&modules.join("10-x.lua"), "require('bad')\n");
    let (lua, base, _) = trusted(&Limits::HYPERWM);
    let plan = hyperwm_plan(&root);
    let (results, _) = run_plan(&lua, &base, &plan, None);
    let error = result_of(&results, &modules.join("10-x.lua"))
        .as_ref()
        .unwrap_err();
    assert_eq!(
        error.file.as_deref(),
        Some(modules.join("lib/bad.lua").as_path())
    );
    assert_eq!(error.line, Some(2));
    assert_eq!(error.message, "helper broke");
}

/// Runs `f` on another thread and fails when it takes longer than 30 s.
fn bounded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the run finished within 30 s")
}

#[test]
fn budgets_stop_loops_that_catch_errors_or_hide_in_coroutines() {
    let root = tmp_dir("lua-env-budget");
    let modules = root.join("cfg/hyperwm.lua.d");
    // `load` catches the errors of its reader function without any guard.
    write_file(
        &modules.join("50-load.lua"),
        "while true do load(function() while true do end end) end\n",
    );
    write_file(
        &modules.join("40-pcall.lua"),
        "while true do pcall(function() while true do end end) end\n",
    );
    write_file(
        &modules.join("30-xpcall.lua"),
        "while true do xpcall(function() while true do end end, function(e) return e end) end\n",
    );
    write_file(
        &modules.join("20-coroutine.lua"),
        "while true do coroutine.resume(coroutine.create(function() while true do end end)) end\n",
    );
    write_file(&modules.join("10-ok.lua"), "record('ok', 'yes')\n");
    let plan = hyperwm_plan(&root);
    let outcome = bounded(move || {
        let limits = Limits {
            per_file: Duration::from_millis(100),
            per_generation: Duration::from_secs(10),
            memory: None,
        };
        let (lua, base, records) = trusted(&limits);
        let mut budget = Budget::new(&limits);
        let (results, _) = run_plan(&lua, &base, &plan, Some(&mut budget));
        let ok = get(&records, "ok");
        (results, ok)
    });
    let (results, ok) = outcome;
    for name in [
        "50-load.lua",
        "40-pcall.lua",
        "30-xpcall.lua",
        "20-coroutine.lua",
    ] {
        let error = result_of(&results, &modules.join(name))
            .as_ref()
            .unwrap_err();
        assert_eq!(
            error.message, "stopped: the file ran longer than 100 ms",
            "{name}"
        );
        assert_eq!(error.line, Some(1), "{name}");
    }
    assert_eq!(ok.as_deref(), Some("yes"));
}

#[test]
fn without_a_budget_run_file_sets_no_limit() {
    let root = tmp_dir("lua-env-no-budget");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(
        &modules.join("10-x.lua"),
        "local n = 0\nfor i = 1, 3000000 do n = n + i end\nrecord('n', tostring(n))\n",
    );
    let (lua, base, records) = trusted(&Limits::HYPERWM);
    let plan = hyperwm_plan(&root);
    let (results, _) = run_plan(&lua, &base, &plan, None);
    assert!(results[0].1.is_ok(), "{results:?}");
    assert_eq!(get(&records, "n").as_deref(), Some("4500001500000"));
}

#[test]
fn limits_too_large_for_the_clock_are_no_limits() {
    let root = tmp_dir("lua-env-huge-limits");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(&modules.join("10-x.lua"), "record('ran', 'yes')\n");
    let limits = Limits {
        per_file: Duration::MAX,
        per_generation: Duration::MAX,
        memory: None,
    };
    let (lua, base, records) = trusted(&limits);
    let plan = hyperwm_plan(&root);
    let mut budget = Budget::new(&limits);
    let (results, _) = run_plan(&lua, &base, &plan, Some(&mut budget));
    assert!(results[0].1.is_ok(), "{results:?}");
    assert_eq!(get(&records, "ran").as_deref(), Some("yes"));
    // A huge per-file limit still ends at the generation's limit.
    write_file(&modules.join("10-x.lua"), "while true do end\n");
    let limits = Limits {
        per_file: Duration::MAX,
        per_generation: Duration::from_millis(50),
        memory: None,
    };
    let plan = hyperwm_plan(&root);
    let outcome = bounded(move || {
        let (lua, base, _) = trusted(&limits);
        let mut budget = Budget::new(&limits);
        let (results, _) = run_plan(&lua, &base, &plan, Some(&mut budget));
        results[0].1.clone().map_err(|e| e.message)
    });
    assert_eq!(
        outcome,
        Err("stopped: the time limit of 50 ms per generation was used up".to_owned())
    );
}

#[test]
fn the_limits_match_the_spec() {
    assert_eq!(Limits::HYPERWM.per_file, Duration::from_millis(1500));
    assert_eq!(Limits::HYPERWM.per_generation, Duration::from_secs(3));
    assert_eq!(Limits::HYPERWM.memory, None);
    assert_eq!(Limits::DATA.per_file, Duration::from_millis(250));
    assert_eq!(Limits::DATA.per_generation, Duration::from_millis(500));
    assert_eq!(Limits::DATA.memory, Some(32 * 1024 * 1024));
}

#[test]
fn states_made_elsewhere_keep_their_hook_until_a_budget_is_used() {
    let root = tmp_dir("lua-env-foreign-state");
    let modules = root.join("cfg/hyperwm.lua.d");
    write_file(
        &modules.join("20-sum.lua"),
        "local n = 0\nfor i = 1, 100000 do n = n + i end\n",
    );
    write_file(&modules.join("10-loop.lua"), "while true do end\n");
    let plan = hyperwm_plan(&root);
    let outcome = bounded(move || {
        let lua = mlua::Lua::new();
        let count = Rc::new(std::cell::Cell::new(0u32));
        let counter = Rc::clone(&count);
        lua.set_global_hook(
            mlua::HookTriggers::new().every_nth_instruction(100),
            move |_, _| {
                counter.set(counter.get() + 1);
                Ok(mlua::VmState::Continue)
            },
        )
        .unwrap();
        let globals = lua.globals();
        let sum = &plan.files[0];
        let bytes = precheck(&lua, sum).unwrap();
        let env = file_env(&lua, &globals, EnvKind::Trusted).unwrap();
        run_file(&lua, sum, &bytes, env, None).unwrap();
        let own_hook_ran = count.get() > 0;
        // A budget installs the time-limit hook.
        let limits = Limits {
            per_file: Duration::from_millis(50),
            per_generation: Duration::from_secs(5),
            memory: None,
        };
        let mut budget = Budget::new(&limits);
        let endless = &plan.files[1];
        let bytes = precheck(&lua, endless).unwrap();
        let env = file_env(&lua, &globals, EnvKind::Trusted).unwrap();
        let stopped = run_file(&lua, endless, &bytes, env, Some(&mut budget)).unwrap_err();
        (own_hook_ran, stopped.message)
    });
    assert!(outcome.0, "the program's own hook was replaced");
    assert_eq!(outcome.1, "stopped: the file ran longer than 50 ms");
}
