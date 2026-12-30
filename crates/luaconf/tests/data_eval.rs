//! Integration tests of data-file evaluation (`data::evaluate`). HyperTK, no
//! upstream counterpart.

#![cfg(feature = "eval")]

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use common::{locations, set_mode, tmp_dir, write_file};
use hypertk_luaconf::catalogue::{Apply, Catalogue, KeyDesc, Storage, Strictness, ValueType};
use hypertk_luaconf::data::{DataApi, Snapshot, evaluate};
use hypertk_luaconf::lua::Limits;
use hypertk_luaconf::paths::Program;
use hypertk_luaconf::plan::{LayerKind, Plan};
use hypertk_luaconf::report::ConfigError;
use hypertk_luaconf::stage::{Combine, FileStatus, Identity, InFile, ListOrder, ListSpec};
use hypertk_luaconf::value::{KeyPath, Value};

fn key(path: &str, ty: ValueType, default: Value) -> KeyDesc {
    KeyDesc {
        path: KeyPath(path.split('.').map(str::to_owned).collect()),
        ty,
        default,
        summary: String::new(),
        description: String::new(),
        apply: Apply::Live,
        storage: Storage::Setting,
        legacy_id: None,
        secret: false,
        bridge: None,
    }
}

fn catalogue(strictness: Strictness) -> Arc<Catalogue> {
    let keys = vec![
        key("name", ValueType::Str, Value::Str("builtin".into())),
        key("dark_mode", ValueType::Bool, Value::Bool(false)),
        key("count", ValueType::Int { min: 0, max: 1000 }, Value::Int(0)),
        key(
            "idle.dim_ac",
            ValueType::Int { min: 0, max: 3600 },
            Value::Int(120),
        ),
        key(
            "gap",
            ValueType::Double {
                min: 0.0,
                max: 100.0,
            },
            Value::Float(5.0),
        ),
        key(
            "notifications.apps.*.enable",
            ValueType::Bool,
            Value::Bool(true),
        ),
        key(
            "background.never_stop",
            ValueType::Array(Box::new(ValueType::Str)),
            Value::List(Vec::new()),
        ),
        key("probe1", ValueType::Any, Value::Nil),
        key("probe2", ValueType::Any, Value::Nil),
        key("probe3", ValueType::Any, Value::Nil),
        key("probe4", ValueType::Any, Value::Nil),
    ];
    Arc::new(Catalogue::new(keys, strictness).expect("a valid catalogue"))
}

fn identity_by_name(fields: &[(String, Value)]) -> Result<Option<Identity>, String> {
    for (field, value) in fields {
        if field == "name" {
            return match value {
                Value::Str(name) => Ok(Some(Identity(BTreeMap::from([(
                    "name".to_owned(),
                    name.clone(),
                )])))),
                _ => Err("service: 'name' must be a string".to_owned()),
            };
        }
    }
    Err("service: 'name' is required".to_owned())
}

fn parse_by_name(value: &Value) -> Result<Identity, String> {
    match value {
        Value::Map(map) => {
            let mut identity = BTreeMap::new();
            for (field, value) in map {
                match value {
                    Value::Str(text) => {
                        identity.insert(field.clone(), text.clone());
                    }
                    _ => return Err(format!("identity field '{field}' must be a string")),
                }
            }
            Ok(Identity(identity))
        }
        _ => Err("an identity is a table".to_owned()),
    }
}

fn services() -> ListSpec {
    ListSpec {
        name: "services",
        aliases: &["service"],
        order: ListOrder::LastWins,
        across: Combine::Replace,
        in_file: InFile::Error,
        identity_fields: &["name"],
        identity: identity_by_name,
        parse_identity: parse_by_name,
    }
}

fn api(strictness: Strictness) -> DataApi {
    DataApi {
        program: Program::HyperShell,
        catalogue: catalogue(strictness),
        lists: vec![services()],
    }
}

fn plan(root: &Path) -> Plan {
    Plan::build(Program::HyperShell, &locations(root, None, false), None)
}

fn main_file(root: &Path) -> PathBuf {
    root.join("cfg/hyper-shell.lua")
}

fn module(root: &Path, name: &str) -> PathBuf {
    root.join("cfg/hyper-shell.lua.d").join(name)
}

fn lib(root: &Path, name: &str) -> PathBuf {
    root.join("cfg/hyper-shell.lua.d/lib").join(name)
}

fn run(root: &Path) -> Snapshot {
    evaluate(&api(Strictness::Strict), &plan(root), None, &Limits::DATA)
}

fn text(snapshot: &Snapshot, key: &str) -> String {
    match snapshot.get_dotted(key) {
        Some(Value::Str(text)) => text.clone(),
        other => panic!("{key}: expected a string, got {other:?}"),
    }
}

fn status<'a>(snapshot: &'a Snapshot, path: &Path) -> &'a FileStatus {
    &snapshot
        .generation()
        .files
        .iter()
        .find(|(file, _)| file.path == path)
        .unwrap_or_else(|| panic!("{} is not planned", path.display()))
        .1
}

fn failure(snapshot: &Snapshot, path: &Path) -> ConfigError {
    match status(snapshot, path) {
        FileStatus::Skipped { error }
        | FileStatus::Refused { error }
        | FileStatus::ReusedLastGood { error, .. } => error.clone(),
        FileStatus::Ok => panic!("{} did not fail", path.display()),
    }
}

fn map(pairs: &[(&str, Value)]) -> Value {
    Value::Map(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

/// Runs `f` on another thread and fails the test when it takes longer
/// than 30 s (a time limit that does not work would hang otherwise).
fn bounded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the evaluation finished within 30 s")
}

#[test]
fn modules_beat_the_main_file_which_beats_the_defaults() {
    let root = tmp_dir("data-priority");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ name = 'defaults' }\n",
    );
    write_file(
        &module(&root, "99-z.lua"),
        "hypershell.config{ name = '99' }\n",
    );
    write_file(
        &module(&root, "10-y.lua"),
        "hypershell.config{ name = '10' }\n",
    );
    write_file(
        &module(&root, "00-x.lua"),
        "hypershell.config{ name = '00' }\n",
    );
    write_file(&main_file(&root), "hypershell.config{ name = 'main' }\n");
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(text(&snapshot, "name"), "00");
    let resolved = snapshot.resolved(&KeyPath::parse_dotted("name")).unwrap();
    assert_eq!(resolved.origin.kind, LayerKind::Module);
    let chain: Vec<Value> = resolved.chain.iter().map(|(v, _)| v.clone()).collect();
    assert_eq!(
        chain,
        vec![
            Value::Str("10".into()),
            Value::Str("99".into()),
            Value::Str("main".into()),
            Value::Str("defaults".into()),
        ]
    );

    // Without the modules the main file wins over the defaults.
    for name in ["00-x.lua", "10-y.lua", "99-z.lua"] {
        std::fs::remove_file(module(&root, name)).unwrap();
    }
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "main");
    let resolved = snapshot.resolved(&KeyPath::parse_dotted("name")).unwrap();
    assert_eq!(resolved.origin.kind, LayerKind::Main);

    write_file(&main_file(&root), "-- nothing\n");
    assert_eq!(text(&run(&root), "name"), "defaults");
    // A key no file sets falls back to the built-in.
    assert_eq!(
        run(&root).get_dotted("dark_mode"),
        Some(&Value::Bool(false))
    );
    assert!(
        run(&root)
            .resolved(&KeyPath::parse_dotted("dark_mode"))
            .is_none()
    );
}

#[test]
fn a_file_reads_only_what_lower_ranks_set() {
    let root = tmp_dir("data-visibility");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ name = 'defaults' }\n",
    );
    // The main file sees the defaults, not the module above it.
    write_file(
        &main_file(&root),
        "hypershell.config{ name = hypershell.get('name') .. '+main', count = 1 }\n",
    );
    // The module sees the main file's values.
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ name = hypershell.get('name') .. '+module', count = hypershell.get('count') + 1 }\n",
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(text(&snapshot, "name"), "defaults+main+module");
    assert_eq!(snapshot.get_dotted("count"), Some(&Value::Int(2)));
    let resolved = snapshot.resolved(&KeyPath::parse_dotted("name")).unwrap();
    assert_eq!(resolved.origin.kind, LayerKind::Module);
    assert_eq!(
        resolved.chain[0].0,
        Value::Str("defaults+main".into()),
        "the main file's value is the next item of the chain"
    );
}

#[test]
fn provenance_is_the_first_line_of_the_call() {
    let root = tmp_dir("data-provenance");
    write_file(
        &main_file(&root),
        "-- header\n\nhypershell.config{\n  dark_mode = true,\n  idle = {\n    dim_ac = 30,\n  },\n}\n",
    );
    let snapshot = run(&root);
    for key in ["dark_mode", "idle.dim_ac"] {
        let resolved = snapshot.resolved(&KeyPath::parse_dotted(key)).unwrap();
        assert_eq!(resolved.origin.line, Some(3), "{key}");
        assert_eq!(&*resolved.origin.file, main_file(&root).as_path());
    }
}

#[test]
fn a_symlinked_file_is_named_by_its_planned_path() {
    let root = tmp_dir("data-symlink");
    write_file(
        &root.join("dotfiles/shell.lua"),
        "hypershell.config{ name = 'linked' }\nhypershell.config{ bogus = 1 }\n",
    );
    common::make_dir(&root.join("cfg"));
    symlink(root.join("dotfiles/shell.lua"), main_file(&root)).unwrap();
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "linked");
    // Provenance and messages name the file where the plan found it (the
    // settings app edits it there; the writer follows the symlink).
    let resolved = snapshot.resolved(&KeyPath::parse_dotted("name")).unwrap();
    assert_eq!(&*resolved.origin.file, main_file(&root).as_path());
    assert_eq!(resolved.origin.line, Some(1));
    assert_eq!(snapshot.errors().len(), 1, "{:?}", snapshot.errors());
    let error = &snapshot.errors()[0];
    assert_eq!(error.file.as_deref(), Some(main_file(&root).as_path()));
    assert_eq!(error.line, Some(2));
    assert_eq!(error.message, "unknown config key 'bogus'");
}

#[test]
fn calls_with_a_colon_are_reported_instead_of_ignored() {
    let root = tmp_dir("data-colon");
    write_file(
        &main_file(&root),
        "hypershell:config{ name = 'colon' }\nhypershell:service{ name = 'a' }\nhypershell:reset_list('services')\nhypershell:remove('services', { name = 'a' })\nhypershell.config{ dark_mode = true }\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ count = 1 }\n\nlocal name = hypershell:get('name')\n",
    );
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "builtin");
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(true)));
    let main = main_file(&root);
    let shown: Vec<String> = snapshot.errors().iter().map(ToString::to_string).collect();
    for (line, function, expected, got) in [
        (1, "config", "1 argument", 2),
        (2, "service", "1 argument", 2),
        (3, "reset_list", "1 argument", 2),
        (4, "remove", "2 arguments", 3),
    ] {
        let message = format!(
            "{}:{line}: hypershell.{function} expects {expected}, got {got} (call it with \
             '.', as in hypershell.{function}(...), not with ':')",
            main.display()
        );
        assert!(shown.contains(&message), "{message} not in {shown:?}");
    }
    // get() returns a value, so a wrong call fails the file.
    let error = failure(&snapshot, &module(&root, "10-x.lua"));
    assert_eq!(error.line, Some(3));
    assert_eq!(
        error.message,
        "hypershell.get expects 1 argument, got 2 (call it with '.', as in \
         hypershell.get(...), not with ':')"
    );
    assert_eq!(snapshot.get_dotted("count"), Some(&Value::Int(0)));
}

#[test]
fn a_loop_over_a_bad_key_lists_at_most_100_errors_per_file() {
    let root = tmp_dir("data-error-cap");
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ bogus = 1 }\n",
    );
    write_file(
        &main_file(&root),
        "for i = 1, 250 do hypershell.config{ bogus = i } end\nhypershell.config{ name = 'after' }\n",
    );
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "after");
    let main = main_file(&root);
    let of_main: Vec<&ConfigError> = snapshot
        .errors()
        .iter()
        .filter(|e| e.file.as_deref() == Some(main.as_path()))
        .collect();
    assert_eq!(of_main.len(), 101);
    assert!(
        of_main[..100]
            .iter()
            .all(|e| e.line == Some(1) && e.message == "unknown config key 'bogus'")
    );
    assert_eq!(of_main[100].line, None);
    assert_eq!(
        of_main[100].message,
        "150 more errors of this file not listed"
    );
    // The cap counts per file.
    let module_errors = snapshot
        .errors()
        .iter()
        .filter(|e| e.file.as_deref() == Some(module(&root, "10-x.lua").as_path()))
        .count();
    assert_eq!(module_errors, 1);
}

#[test]
fn keys_flatten_through_nesting_colons_dots_and_map_positions() {
    let root = tmp_dir("data-flatten");
    write_file(
        &main_file(&root),
        r#"hypershell.config{
  ["idle:dim_ac"] = 10,
  gap = 2,
  background = { never_stop = { "org.example.Player" } },
  notifications = { apps = { ["org.example.App"] = { enable = false } } },
}
hypershell.config{ ["notifications.apps"] = { ["org.other.App"] = { enable = false } } }
"#,
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(snapshot.get_dotted("idle.dim_ac"), Some(&Value::Int(10)));
    // The catalogue normalises an integer written for a double.
    assert_eq!(snapshot.get_dotted("gap"), Some(&Value::Float(2.0)));
    assert_eq!(
        snapshot.get_dotted("background.never_stop"),
        Some(&Value::List(vec![Value::Str("org.example.Player".into())]))
    );
    let app = |id: &str| {
        KeyPath(vec![
            "notifications".into(),
            "apps".into(),
            id.into(),
            "enable".into(),
        ])
    };
    assert_eq!(
        snapshot.get(&app("org.example.App")),
        Some(&Value::Bool(false))
    );
    assert_eq!(
        snapshot.get(&app("org.other.App")),
        Some(&Value::Bool(false))
    );
    // An app no file names gets the built-in of the map position.
    assert_eq!(snapshot.get(&app("org.none.App")), Some(&Value::Bool(true)));
}

#[test]
fn unknown_keys_and_invalid_values_skip_only_that_key_with_file_and_line() {
    let root = tmp_dir("data-bad-values");
    write_file(
        &main_file(&root),
        "hypershell.config{ dark_mode = true }\nhypershell.config{ bogus = 1, idle = { dim_ac = 'x' }, name = 'ok' }\n",
    );
    let snapshot = run(&root);
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(true)));
    assert_eq!(text(&snapshot, "name"), "ok");
    assert_eq!(snapshot.get_dotted("idle.dim_ac"), Some(&Value::Int(120)));
    let main = main_file(&root);
    let shown: Vec<String> = snapshot.errors().iter().map(ToString::to_string).collect();
    assert!(
        shown.contains(&format!("{}:2: unknown config key 'bogus'", main.display())),
        "{shown:?}"
    );
    assert!(
        shown.contains(&format!(
            "{}:2: error setting 'idle.dim_ac': expected an integer, got a string",
            main.display()
        )),
        "{shown:?}"
    );
    assert!(matches!(status(&snapshot, &main), FileStatus::Ok));
}

#[test]
fn a_lenient_catalogue_ignores_unknown_keys_silently() {
    let root = tmp_dir("data-lenient");
    write_file(
        &main_file(&root),
        "hypershell.config{ bogus = 1, other = { deep = true }, dark_mode = true, idle = { dim_ac = 'x' } }\n",
    );
    let snapshot = evaluate(&api(Strictness::Lenient), &plan(&root), None, &Limits::DATA);
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(true)));
    let messages: Vec<&str> = snapshot
        .errors()
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    // Invalid values of known keys are still reported.
    assert_eq!(
        messages,
        vec!["error setting 'idle.dim_ac': expected an integer, got a string"]
    );
}

#[test]
fn globals_stay_in_their_file() {
    let root = tmp_dir("data-globals");
    write_file(
        &module(&root, "20-y.lua"),
        "hypershell.config{ probe1 = { leaked = shared ~= nil } }\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "shared = 'leak'\n_G.other = 'leak'\nhypershell.config{ probe2 = { own = shared == 'leak' and other == 'leak' } }\n",
    );
    write_file(
        &module(&root, "05-w.lua"),
        "hypershell.config{ probe3 = { leaked = shared ~= nil or other ~= nil } }\n",
    );
    write_file(
        &main_file(&root),
        "hypershell.config{ probe4 = { leaked = shared ~= nil or _G.other ~= nil, g = _G == _ENV } }\n",
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    let leaked = map(&[("leaked", Value::Bool(false))]);
    assert_eq!(snapshot.get_dotted("probe1"), Some(&leaked));
    assert_eq!(
        snapshot.get_dotted("probe2"),
        Some(&map(&[("own", Value::Bool(true))]))
    );
    assert_eq!(snapshot.get_dotted("probe3"), Some(&leaked));
    assert_eq!(
        snapshot.get_dotted("probe4"),
        Some(&map(&[
            ("g", Value::Bool(true)),
            ("leaked", Value::Bool(false))
        ]))
    );
}

#[test]
fn the_api_table_is_read_only() {
    let root = tmp_dir("data-api-read-only");
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ name = 'x' }\nhypershell.extra = 1\n",
    );
    write_file(&module(&root, "20-y.lua"), "hypershell.config = nil\n");
    write_file(
        &main_file(&root),
        "hypershell.config{ dark_mode = hypershell.extra == nil }\n",
    );
    let snapshot = run(&root);
    let error = failure(&snapshot, &module(&root, "10-x.lua"));
    assert_eq!(error.line, Some(2));
    assert_eq!(
        error.message,
        "hypershell is read-only (cannot set 'extra')"
    );
    let error = failure(&snapshot, &module(&root, "20-y.lua"));
    assert_eq!(
        error.message,
        "hypershell is read-only (cannot set 'config')"
    );
    // The failing file's earlier write is discarded; the API still works.
    assert_eq!(text(&snapshot, "name"), "builtin");
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(true)));
}

#[test]
fn the_restricted_environment_offers_only_spec_9_1() {
    let root = tmp_dir("data-restricted");
    write_file(
        &main_file(&root),
        r#"hypershell.config{ probe1 = {
  io = io == nil, load = load == nil, dofile = dofile == nil, loadfile = loadfile == nil,
  getmetatable = getmetatable == nil, setmetatable = setmetatable == nil,
  rawget = rawget == nil, rawset = rawset == nil, debug = debug == nil,
  package = package == nil, coroutine = coroutine == nil, collectgarbage = collectgarbage == nil,
  execute = os.execute == nil, remove = os.remove == nil, rename = os.rename == nil,
  exit = os.exit == nil, tmpname = os.tmpname == nil,
  getenv = type(os.getenv) == "function", time = type(os.time) == "function",
  date = type(os.date) == "function", clock = type(os.clock) == "function",
  base = type(pairs) == "function" and type(ipairs) == "function" and type(next) == "function"
    and type(tostring) == "function" and type(tonumber) == "function" and type(select) == "function"
    and type(error) == "function" and type(assert) == "function" and type(pcall) == "function"
    and type(xpcall) == "function" and type(rawequal) == "function" and type(rawlen) == "function"
    and type(print) == "function" and type(require) == "function",
  libs = type(string.format) == "function" and type(table.concat) == "function"
    and type(math.floor) == "function" and type(utf8.char) == "function",
  string_metatable = ("x").__index == nil,
} }
print("printing goes to the log", 1, true)
"#,
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    let Some(Value::Map(results)) = snapshot.get_dotted("probe1") else {
        panic!("probe1 is not a table");
    };
    assert_eq!(results.len(), 24);
    for (name, value) in results {
        assert_eq!(value, &Value::Bool(true), "{name}");
    }
}

#[test]
fn a_module_cannot_change_string_methods_for_later_files() {
    let root = tmp_dir("data-string-copies");
    write_file(
        &module(&root, "99-a.lua"),
        "string.upper = function() return 'hacked' end\nstring.lower = nil\nhypershell.config{ probe1 = { method = ('x'):upper() } }\n",
    );
    write_file(
        &module(&root, "10-b.lua"),
        "hypershell.config{ name = string.upper('a') .. ('b'):upper() .. string.lower('C') }\n",
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(text(&snapshot, "name"), "ABc");
    assert_eq!(
        snapshot.get_dotted("probe1"),
        Some(&map(&[("method", Value::Str("X".into()))]))
    );
}

#[test]
fn the_per_file_time_limit_stops_endless_loops_even_under_pcall() {
    let root = tmp_dir("data-time-file");
    write_file(
        &module(&root, "30-z.lua"),
        "while true do pcall(function() while true do end end) end\n",
    );
    write_file(
        &module(&root, "20-y.lua"),
        "hypershell.config{ dark_mode = true }\nwhile true do end\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ name = 'x' }\n",
    );
    let plan = plan(&root);
    let limits = Limits {
        per_file: Duration::from_millis(100),
        per_generation: Duration::from_secs(5),
        memory: Some(32 << 20),
    };
    let snapshot = bounded(move || evaluate(&api(Strictness::Strict), &plan, None, &limits));
    for name in ["30-z.lua", "20-y.lua"] {
        let error = failure(&snapshot, &module(&root, name));
        assert_eq!(
            error.message, "stopped: the file ran longer than 100 ms",
            "{name}"
        );
        assert!(error.line.is_some(), "{name}");
    }
    assert_eq!(text(&snapshot, "name"), "x");
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(false)));
}

#[test]
fn the_generation_time_limit_fails_the_files_left_over() {
    let root = tmp_dir("data-time-generation");
    write_file(&module(&root, "30-a.lua"), "while true do end\n");
    write_file(&module(&root, "20-b.lua"), "while true do end\n");
    write_file(
        &module(&root, "10-c.lua"),
        "hypershell.config{ name = 'c' }\n",
    );
    let plan = plan(&root);
    // 30-a uses 200 ms, which leaves 20-b less than a file's time (100 ms
    // of margin for a busy machine).
    let limits = Limits {
        per_file: Duration::from_millis(200),
        per_generation: Duration::from_millis(300),
        memory: Some(32 << 20),
    };
    let snapshot = bounded(move || evaluate(&api(Strictness::Strict), &plan, None, &limits));
    assert_eq!(
        failure(&snapshot, &module(&root, "30-a.lua")).message,
        "stopped: the file ran longer than 200 ms"
    );
    assert_eq!(
        failure(&snapshot, &module(&root, "20-b.lua")).message,
        "stopped: the time limit of 300 ms per generation was used up"
    );
    assert_eq!(
        failure(&snapshot, &module(&root, "10-c.lua")).message,
        "not evaluated: the time limit of 300 ms per generation was used up"
    );
    assert_eq!(text(&snapshot, "name"), "builtin");
}

#[test]
fn the_memory_limit_fails_only_the_file_that_hits_it() {
    let root = tmp_dir("data-memory");
    write_file(
        &module(&root, "20-y.lua"),
        "hypershell.config{ dark_mode = true }\nlocal s = string.rep('x', 64 * 1024 * 1024)\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "local t = {}\nfor i = 1, 1000 do t[i] = string.rep('y', 1000) end\nhypershell.config{ name = 'x' }\n",
    );
    let snapshot = bounded({
        let plan = plan(&root);
        move || evaluate(&api(Strictness::Strict), &plan, None, &Limits::DATA)
    });
    let error = failure(&snapshot, &module(&root, "20-y.lua"));
    assert_eq!(
        error.message,
        "not enough memory: the limit of 32 MiB was reached"
    );
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(false)));
    assert_eq!(text(&snapshot, "name"), "x");
}

#[test]
fn an_error_at_line_40_leaves_no_writes_of_lines_1_to_39() {
    let root = tmp_dir("data-error-line-40");
    let mut source =
        String::from("hypershell.config{ name = 'early' }\nhypershell.service{ name = 'early' }\n");
    for _ in 3..40 {
        source.push_str("-- filler\n");
    }
    source.push_str("error('boom')\n");
    write_file(&main_file(&root), &source);
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "builtin");
    assert!(snapshot.list("services").is_empty());
    let error = failure(&snapshot, &main_file(&root));
    assert!(matches!(
        status(&snapshot, &main_file(&root)),
        FileStatus::Skipped { .. }
    ));
    assert_eq!(error.file.as_deref(), Some(main_file(&root).as_path()));
    assert_eq!(error.line, Some(40));
    assert_eq!(error.message, "boom");
}

#[test]
fn a_failing_file_is_skipped_first_and_keeps_its_last_good_record_later() {
    let root = tmp_dir("data-reuse");
    let file = module(&root, "10-x.lua");
    write_file(&file, "hypershell.config{ name = 'broken' \n");
    let first = run(&root);
    assert!(matches!(status(&first, &file), FileStatus::Skipped { .. }));
    assert_eq!(text(&first, "name"), "builtin");
    assert_eq!(failure(&first, &file).line, Some(2));

    write_file(
        &file,
        "hypershell.config{ name = 'good' }\nhypershell.service{ name = 'kept' }\n",
    );
    let good = evaluate(
        &api(Strictness::Strict),
        &plan(&root),
        Some(&first),
        &Limits::DATA,
    );
    assert_eq!(text(&good, "name"), "good");

    write_file(&file, "hypershell.config{ name = 'new' }\nerror('later')\n");
    let reused = evaluate(
        &api(Strictness::Strict),
        &plan(&root),
        Some(&good),
        &Limits::DATA,
    );
    assert!(matches!(
        status(&reused, &file),
        FileStatus::ReusedLastGood { .. }
    ));
    assert_eq!(text(&reused, "name"), "good");
    assert_eq!(reused.list("service").len(), 1);
    assert!(
        reused
            .errors()
            .iter()
            .any(|e| e.message == "later; last good settings kept" && e.line == Some(2)),
        "{:?}",
        reused.errors()
    );
    assert_eq!(reused.generation().id, good.generation().id + 1);
}

#[test]
fn on_reload_a_higher_file_reads_what_a_failing_module_keeps() {
    // Spec 2.2 and 3.1: get() in a higher file sees the last good value a
    // failing lower file keeps; spec 2.3 and 3.5: the helper that made the
    // file fail stays in the watch set.
    let root = tmp_dir("data-reuse-get");
    let file = main_file(&root);
    write_file(&file, "hypershell.config{ count = 10 }\n");
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ count = hypershell.get('count') + 2 }\n",
    );
    let first = run(&root);
    assert_eq!(first.get_dotted("count"), Some(&Value::Int(12)));

    let helper = lib(&root, "broken.lua");
    write_file(&helper, "error('broken helper')\n");
    write_file(
        &file,
        "hypershell.config{ count = 99 }\nrequire('broken')\n",
    );
    let second = evaluate(
        &api(Strictness::Strict),
        &plan(&root),
        Some(&first),
        &Limits::DATA,
    );
    assert!(
        matches!(status(&second, &file), FileStatus::ReusedLastGood { .. }),
        "{:?}",
        status(&second, &file)
    );
    assert_eq!(
        second.get_dotted("count"),
        Some(&Value::Int(12)),
        "the kept 10 plus 2, not the failed 99 or the built-in 0"
    );
    let canonical = std::fs::canonicalize(&helper).unwrap();
    let watched = second.generation().required_paths();
    assert!(
        watched.iter().any(|p| *p == helper || *p == canonical),
        "{watched:?}"
    );
}

#[test]
fn evaluation_on_another_thread_gives_the_same_snapshot() {
    let root = tmp_dir("data-thread");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ name = 'd' }\nhypershell.service{ name = 'a' }\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ dark_mode = true, idle = { dim_ac = 7 } }\n",
    );
    write_file(
        &main_file(&root),
        "hypershell.config{ bogus = 1, name = hypershell.get('name') .. '+main' }\n",
    );
    let api = api(Strictness::Strict);
    let plan = plan(&root);
    let here = evaluate(&api, &plan, None, &Limits::DATA);
    let there = std::thread::scope(|scope| {
        scope
            .spawn(|| evaluate(&api, &plan, None, &Limits::DATA))
            .join()
            .expect("the thread finished")
    });
    assert_eq!(format!("{here:?}"), format!("{there:?}"));
    assert_eq!(text(&there, "name"), "d+main");
    // The snapshot itself crosses threads.
    let moved = std::thread::spawn(move || text(&there, "name"))
        .join()
        .unwrap();
    assert_eq!(moved, "d+main");
}

#[test]
fn get_sees_the_staged_values_of_lower_ranks() {
    let root = tmp_dir("data-get");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ count = 2 }\n",
    );
    write_file(
        &main_file(&root),
        r#"hypershell.config{ count = hypershell.get("count") + 3 }
hypershell.config{ probe1 = {
  own = hypershell.get("count"),
  builtin = hypershell.get("idle:dim_ac"),
  segments = hypershell.get({ "notifications", "apps", "org.example.App", "enable" }),
  unknown = hypershell.get("nope") == nil,
} }
"#,
    );
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(snapshot.get_dotted("count"), Some(&Value::Int(5)));
    assert_eq!(
        snapshot.get_dotted("probe1"),
        Some(&map(&[
            ("builtin", Value::Int(120)),
            ("own", Value::Int(5)),
            ("segments", Value::Bool(true)),
            ("unknown", Value::Bool(true)),
        ]))
    );
}

#[test]
fn lib_helpers_resolve_with_a_require_cache_per_file() {
    let root = tmp_dir("data-require");
    write_file(
        &lib(&root, "h.lua"),
        "helper_global = true\nhypershell.config{ count = hypershell.get('count') + 1 }\nreturn { tag = 'h' }\n",
    );
    write_file(&lib(&root, "pkg/init.lua"), "return { tag = 'pkg' }\n");
    write_file(&lib(&root, "a/b.lua"), "return { tag = 'ab' }\n");
    write_file(
        &module(&root, "20-y.lua"),
        r#"local h = require("h")
local again = require("h")
hypershell.config{ probe1 = {
  same = h == again, tag = h.tag, global = helper_global == nil,
  pkg = require("pkg").tag, ab = require("a.b").tag,
} }
"#,
    );
    write_file(&module(&root, "10-x.lua"), "require('h')\nrequire('h')\n");
    let snapshot = run(&root);
    assert!(snapshot.errors().is_empty(), "{:?}", snapshot.errors());
    assert_eq!(
        snapshot.get_dotted("probe1"),
        Some(&map(&[
            ("ab", Value::Str("ab".into())),
            ("global", Value::Bool(true)),
            ("pkg", Value::Str("pkg".into())),
            ("same", Value::Bool(true)),
            ("tag", Value::Str("h".into())),
        ]))
    );
    // The helper ran once in 20-y (0 + 1) and once in 10-x (1 + 1).
    assert_eq!(snapshot.get_dotted("count"), Some(&Value::Int(2)));
    let resolved = snapshot.resolved(&KeyPath::parse_dotted("count")).unwrap();
    assert_eq!(&*resolved.origin.file, lib(&root, "h.lua").as_path());
    assert_eq!(resolved.origin.line, Some(2));
    let ten = plan(&root).file(&module(&root, "10-x.lua")).unwrap().rank;
    assert_eq!(resolved.origin.rank, ten);
    assert_eq!(resolved.origin.kind, LayerKind::Module);
    let required = snapshot.generation().required_paths();
    assert!(required.contains(&lib(&root, "h.lua")), "{required:?}");
    assert!(
        required.contains(&lib(&root, "pkg/init.lua")),
        "{required:?}"
    );
}

#[test]
fn requiring_a_module_of_a_d_directory_is_refused_and_ranks_still_hold() {
    let root = tmp_dir("data-require-module");
    write_file(
        &module(&root, "00-b.lua"),
        "hypershell.config{ name = 'b' }\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.config{ name = 'x' }\n",
    );
    write_file(
        &module(&root, "99-a.lua"),
        "hypershell.config{ dark_mode = true }\nrequire('b')\n",
    );
    common::make_dir(&lib(&root, ""));
    symlink("../00-b.lua", lib(&root, "b.lua")).unwrap();
    let snapshot = run(&root);
    let error = failure(&snapshot, &module(&root, "99-a.lua"));
    assert_eq!(error.line, Some(2));
    assert_eq!(
        error.message,
        "modules of hyper-shell.lua.d load automatically; shared code belongs in a \
         sub-directory such as hyper-shell.lua.d/lib/"
    );
    assert_eq!(text(&snapshot, "name"), "b");
    assert_eq!(snapshot.get_dotted("dark_mode"), Some(&Value::Bool(false)));
    assert!(matches!(
        status(&snapshot, &module(&root, "00-b.lua")),
        FileStatus::Ok
    ));
}

#[test]
fn requiring_a_main_file_is_refused() {
    let root = tmp_dir("data-require-main");
    write_file(&main_file(&root), "hypershell.config{ name = 'main' }\n");
    write_file(
        &root.join("cfg/hyperwm.lua"),
        "-- another program's main file\n",
    );
    write_file(&module(&root, "10-x.lua"), "require('own')\n");
    write_file(&module(&root, "20-y.lua"), "require('other')\n");
    common::make_dir(&lib(&root, ""));
    symlink("../../hyper-shell.lua", lib(&root, "own.lua")).unwrap();
    symlink("../../hyperwm.lua", lib(&root, "other.lua")).unwrap();
    let snapshot = run(&root);
    for (name, main) in [("10-x.lua", "hyper-shell.lua"), ("20-y.lua", "hyperwm.lua")] {
        let error = failure(&snapshot, &module(&root, name));
        assert_eq!(
            error.message,
            format!(
                "{} is a settings file that loads automatically; shared code belongs in a \
                 sub-directory such as hyper-shell.lua.d/lib/",
                root.join("cfg").join(main).display()
            ),
            "{name}"
        );
    }
    assert_eq!(text(&snapshot, "name"), "main");
}

#[test]
fn data_files_load_helpers_only_from_their_lib_directory() {
    let root = tmp_dir("data-require-paths");
    write_file(&lib(&root, "h.lua"), "return true\n");
    write_file(&module(&root, "10-x.lua"), "require('./lib/h')\n");
    write_file(&module(&root, "20-y.lua"), "require('missing')\n");
    let snapshot = run(&root);
    let error = failure(&snapshot, &module(&root, "10-x.lua"));
    assert!(
        error
            .message
            .starts_with("cannot require './lib/h': data files load helpers only from"),
        "{}",
        error.message
    );
    let error = failure(&snapshot, &module(&root, "20-y.lua"));
    assert!(
        error.message.starts_with("module 'missing' not found:"),
        "{}",
        error.message
    );
}

#[test]
fn list_entries_remove_and_reset_follow_the_spec() {
    let root = tmp_dir("data-lists");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.service{ name = 'a', command = { 'a' } }\nhypershell.service{ name = 'b' }\n",
    );
    write_file(
        &module(&root, "10-x.lua"),
        "hypershell.remove('services', { name = 'a' })\nhypershell.services{ name = 'c' }\n",
    );
    write_file(
        &main_file(&root),
        "hypershell.service{ name = 'b', command = { 'b2' } }\nhypershell.remove('nope', { name = 'x' })\nhypershell.service{ name = 'd' }\nhypershell.service{ name = 'd' }\nhypershell.service{ 'positional' }\nhypershell.remove('services', { flavour = 'x' })\n",
    );
    let snapshot = run(&root);
    let names: Vec<Value> = snapshot
        .list("services")
        .iter()
        .map(|a| {
            a.entry
                .fields
                .iter()
                .find(|(f, _)| f == "name")
                .unwrap()
                .1
                .clone()
        })
        .collect();
    assert_eq!(
        names,
        vec![
            Value::Str("b".into()),
            Value::Str("d".into()),
            Value::Str("c".into())
        ]
    );
    let b = &snapshot.list("service")[0].entry;
    assert_eq!(
        b.fields,
        vec![
            (
                "command".to_owned(),
                Value::List(vec![Value::Str("b2".into())])
            ),
            ("name".to_owned(), Value::Str("b".into())),
        ]
    );
    assert_eq!(b.origin.line, Some(1));
    let main = main_file(&root);
    let shown: Vec<String> = snapshot.errors().iter().map(ToString::to_string).collect();
    for expected in [
        format!("{}:2: unknown list 'nope'", main.display()),
        format!(
            "{}:4: duplicate services entry {{ name = \"d\" }}",
            main.display()
        ),
        format!(
            "{}:5: services: fields must be named, got [1]",
            main.display()
        ),
        format!(
            "{}:6: services: unknown identity field 'flavour'",
            main.display()
        ),
    ] {
        assert!(shown.contains(&expected), "{expected} not in {shown:?}");
    }

    write_file(
        &main_file(&root),
        "hypershell.reset_list('service')\nhypershell.service{ name = 'z' }\n",
    );
    let reset = run(&root);
    // The module above the main file still adds its entry.
    let names: Vec<Value> = reset
        .list("services")
        .iter()
        .map(|a| {
            a.entry
                .fields
                .iter()
                .find(|(f, _)| f == "name")
                .unwrap()
                .1
                .clone()
        })
        .collect();
    assert_eq!(names, vec![Value::Str("z".into()), Value::Str("c".into())]);
    assert!(reset.list("unknown").is_empty());
}

#[test]
fn non_table_arguments_are_reported_not_fatal() {
    let root = tmp_dir("data-arguments");
    write_file(
        &main_file(&root),
        "hypershell.config('x')\nhypershell.service(3)\nhypershell.config{ idle = 5, [1] = true }\nhypershell.config{ name = 'still' }\n",
    );
    let snapshot = run(&root);
    assert_eq!(text(&snapshot, "name"), "still");
    let messages: Vec<&str> = snapshot
        .errors()
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(
        messages,
        vec![
            "hypershell.config expects a table, got a string",
            "services: expected a table of fields, got an integer",
            "keys of config must be strings, got [1]",
            "error setting 'idle': 'idle' is a section; expected a table, got an integer",
        ]
    );
}

#[test]
fn refused_files_are_not_evaluated() {
    let root = tmp_dir("data-refused");
    let file = module(&root, "10-x.lua");
    write_file(&file, "hypershell.config{ name = 'x' }\n");
    set_mode(&file, 0o666);
    let snapshot = run(&root);
    assert!(matches!(
        status(&snapshot, &file),
        FileStatus::Refused { .. }
    ));
    assert_eq!(text(&snapshot, "name"), "builtin");
}

#[test]
fn changed_lists_keys_whose_value_or_origin_moved() {
    let root = tmp_dir("data-changed");
    write_file(
        &main_file(&root),
        "hypershell.config{ name = 'a', dark_mode = true }\n",
    );
    let first = run(&root);
    write_file(
        &main_file(&root),
        "hypershell.config{ name = 'b', dark_mode = true, gap = 1 }\n",
    );
    let second = evaluate(
        &api(Strictness::Strict),
        &plan(&root),
        Some(&first),
        &Limits::DATA,
    );
    let changed: Vec<String> = second
        .changed(&first)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(changed, vec!["gap".to_owned(), "name".to_owned()]);
}

#[cfg(feature = "serde")]
#[test]
fn reports_describe_sources_and_files_and_round_trip() {
    use hypertk_luaconf::report::{FileStatusReport, FilesReport, SourcesReport};

    let root = tmp_dir("data-reports");
    write_file(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ name = 'd' }\nhypershell.service{ name = 'a' }\n",
    );
    write_file(&module(&root, "10-x.lua"), "error('x')\n");
    write_file(&main_file(&root), "hypershell.config{ name = 'm' }\n");
    let snapshot = run(&root);

    let sources = snapshot.sources_report();
    assert_eq!(sources.program, Program::HyperShell);
    let name = sources.options.iter().find(|o| o.key == "name").unwrap();
    assert_eq!(name.value, Value::Str("m".into()));
    assert_eq!(name.chain.len(), 1);
    assert_eq!(name.origin.layer, LayerKind::Main);
    assert_eq!(sources.lists.len(), 1);
    assert_eq!(sources.lists[0].list, "services");
    assert_eq!(sources.lists[0].index, 0);
    let json = serde_json::to_string(&sources).unwrap();
    assert_eq!(
        serde_json::from_str::<SourcesReport>(&json).unwrap(),
        sources
    );

    let files = snapshot.files_report();
    assert_eq!(files.main_file, main_file(&root));
    assert_eq!(files.config_dir, root.join("cfg"));
    assert!(files.autoreload);
    assert_eq!(files.files.len(), 3);
    let failed = files
        .files
        .iter()
        .find(|f| f.path == module(&root, "10-x.lua"))
        .unwrap();
    assert_eq!(failed.status, FileStatusReport::Skipped);
    assert_eq!(failed.error.as_ref().unwrap().line, Some(1));
    let json = serde_json::to_string(&files).unwrap();
    assert_eq!(serde_json::from_str::<FilesReport>(&json).unwrap(), files);
}
