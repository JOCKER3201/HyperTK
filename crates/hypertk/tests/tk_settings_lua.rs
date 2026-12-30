//! HyperTK, no upstream counterpart: `Setting<T>` on the luaconf backend
//! (`LuaSettings` and its writer). Every test works in its own directory
//! under `CARGO_TARGET_TMPDIR` with `Locations::from_vars` and a small
//! catalogue of the shell's program. Checks: the effective value through
//! the layers, an edit on disk reaching the prop through the watcher,
//! writes only to the user's main file (a literal there is replaced; a value
//! a module or a helper sets is locked with "Set in <file>"), inserts into
//! the main file, removal instead of pinning, locks with reasons, no
//! external change for the source's own writes, a conflicting editor change
//! resolved once or refused, the state file, safe mode.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hypertk::Setting;
use hypertk::core::EventLoop;
use hypertk::luaconf::catalogue::{Apply, Catalogue, KeyDesc, Storage, Strictness, ValueType};
use hypertk::luaconf::data::DataApi;
use hypertk::luaconf::paths::{Locations, Program};
use hypertk::luaconf::plan::LayerKind;
use hypertk::luaconf::report::ConfigError;
use hypertk::luaconf::value::{KeyPath, Value};
use hypertk::luaconf::watch::Debounce;
use hypertk::settings::writer::{SAFE_MODE_REASON, WriteOutcome};
use hypertk::settings::{LuaSettings, LuaSettingsOptions, Provenance, SettingError, Writability};

/// A fresh, empty directory under CARGO_TARGET_TMPDIR (its real path).
fn tmp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tk-settings-lua-{name}"));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("remove the old test directory");
    }
    fs::create_dir_all(dir.join("cfg")).expect("create the test directory");
    for sub in ["", "cfg"] {
        fs::set_permissions(dir.join(sub), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::canonicalize(&dir).expect("resolve the test directory")
}

/// Writes `text` to `path` (mode 0644), creating the parents (0755).
fn write(path: &Path, text: &str) {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// `$CFG = root/cfg`, `$STATE = root/state`, `$DEFAULTS = root/defaults`.
fn locations(root: &Path, safe: bool) -> Locations {
    let mut vars: HashMap<&str, OsString> = HashMap::from([
        ("HYPERDE_CONFIG_DIR", root.join("cfg").into_os_string()),
        ("HYPERDE_STATE_DIR", root.join("state").into_os_string()),
        (
            "HYPERDE_DEFAULTS_DIR",
            root.join("defaults").into_os_string(),
        ),
    ]);
    if safe {
        vars.insert("HYPERDE_SAFE_MODE", "1".into());
    }
    Locations::from_vars(&|name| vars.get(name).cloned()).expect("locations")
}

fn key(path: &str, ty: ValueType, default: Value, storage: Storage, secret: bool) -> KeyDesc {
    KeyDesc {
        path: KeyPath(path.split('.').map(str::to_owned).collect()),
        ty,
        default,
        summary: String::new(),
        description: String::new(),
        apply: Apply::Live,
        storage,
        legacy_id: None,
        secret,
        bridge: None,
    }
}

fn catalogue() -> Arc<Catalogue> {
    let setting = Storage::Setting;
    let keys = vec![
        key(
            "dark_mode",
            ValueType::Bool,
            Value::Bool(false),
            setting,
            false,
        ),
        key(
            "seed_color",
            ValueType::Str,
            Value::Str("#3465a4".into()),
            setting,
            false,
        ),
        key(
            "idle.dim_ac",
            ValueType::Int { min: 0, max: 86400 },
            Value::Int(120),
            setting,
            false,
        ),
        key(
            "clock.format",
            ValueType::Enum(vec!["12h".into(), "24h".into()]),
            Value::Str("24h".into()),
            setting,
            false,
        ),
        key(
            "notifications.apps.*.enable",
            ValueType::Bool,
            Value::Bool(true),
            setting,
            false,
        ),
        key(
            "proxy.password",
            ValueType::Str,
            Value::Str(String::new()),
            setting,
            true,
        ),
        key(
            "do_not_disturb",
            ValueType::Bool,
            Value::Bool(false),
            Storage::State,
            false,
        ),
        key(
            "recent_colors",
            ValueType::Array(Box::new(ValueType::Str)),
            Value::List(Vec::new()),
            Storage::State,
            false,
        ),
    ];
    Arc::new(Catalogue::new(keys, Strictness::Strict).expect("catalogue"))
}

fn source(root: &Path, safe: bool) -> LuaSettings {
    let api = DataApi {
        program: Program::HyperShell,
        catalogue: catalogue(),
        lists: Vec::new(),
    };
    let mut options = LuaSettingsOptions::new(api, locations(root, safe));
    options.debounce = Debounce {
        quiet: Duration::from_millis(30),
        max: Duration::from_millis(300),
    };
    LuaSettings::new(options)
}

fn path(dotted: &str) -> KeyPath {
    KeyPath::parse_dotted(dotted)
}

/// Runs the loop until `done` (at most 5 s); whether it got there.
fn pump(event_loop: &EventLoop, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    true
}

/// Runs the loop for `time`.
fn run_for(event_loop: &EventLoop, time: Duration) {
    let end = Instant::now() + time;
    while Instant::now() < end {
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
}

/// The files of the layering tests: defaults, two modules, main.
fn layered(root: &Path) {
    write(
        &root.join("defaults/hyper-shell.lua"),
        "hypershell.config{ dark_mode = true, idle = { dim_ac = 60 } }\n",
    );
    write(
        &root.join("cfg/hyper-shell.lua.d/50-low.lua"),
        "hypershell.config{ idle = { dim_ac = 300 } }\n",
    );
    write(
        &root.join("cfg/hyper-shell.lua.d/10-high.lua"),
        "hypershell.config{ idle = { dim_ac = 200 } }\n",
    );
    write(
        &root.join("cfg/hyper-shell.lua"),
        "-- my settings\nhypershell.config{\n  seed_color = \"#112233\", -- accent\n}\n",
    );
}

#[test]
fn reads_the_effective_value_through_the_layers() {
    let root = tmp_dir("layers");
    layered(&root);
    let source = source(&root, false);
    assert!(
        source.snapshot().errors().is_empty(),
        "{:?}",
        source.snapshot().errors()
    );

    let dark: Setting<bool> = Setting::lua_dotted(&source, "dark_mode").unwrap();
    assert!(dark.get(), "the packaged default beats the built-in");
    assert_eq!(
        dark.provenance(),
        Provenance::File {
            path: root.join("defaults/hyper-shell.lua"),
            line: Some(1),
            layer: LayerKind::Defaults,
        }
    );

    let dim: Setting<i32> = Setting::lua_dotted(&source, "idle.dim_ac").unwrap();
    assert_eq!(
        dim.get(),
        200,
        "10-high beats 50-low, the main file and the defaults"
    );
    assert_eq!(
        dim.provenance(),
        Provenance::File {
            path: root.join("cfg/hyper-shell.lua.d/10-high.lua"),
            line: Some(1),
            layer: LayerKind::Module,
        }
    );
    // An integer key backs a prop of another integer type.
    let dim_u32: Setting<u32> = Setting::lua_dotted(&source, "idle.dim_ac").unwrap();
    assert_eq!(dim_u32.get(), 200);

    let seed: Setting<String> = Setting::lua_dotted(&source, "seed_color").unwrap();
    assert_eq!(seed.get(), "#112233");
    let clock: Setting<String> = Setting::lua_dotted(&source, "clock.format").unwrap();
    assert_eq!(clock.get(), "24h");
    assert_eq!(clock.provenance(), Provenance::Builtin);

    assert!(matches!(
        Setting::<String>::lua_dotted(&source, "dark_mode"),
        Err(SettingError::Type(_))
    ));
    assert!(matches!(
        Setting::<bool>::lua_dotted(&source, "no_such_key"),
        Err(SettingError::UnknownKey(_))
    ));
}

#[test]
fn an_edit_on_disk_reaches_the_prop_through_the_watcher() {
    let root = tmp_dir("watch");
    layered(&root);
    let event_loop = EventLoop::new().unwrap();
    let source = source(&root, false);
    source.attach(&event_loop).unwrap();
    let external = Rc::new(Cell::new(0));
    let _external = {
        let external = external.clone();
        source.watch_external_changes(move |_| external.set(external.get() + 1))
    };
    let dim: Setting<i32> = Setting::lua_dotted(&source, "idle.dim_ac").unwrap();
    assert_eq!(dim.get(), 200);

    write(
        &root.join("cfg/hyper-shell.lua.d/10-high.lua"),
        "hypershell.config{ idle = { dim_ac = 250 } }\n",
    );
    assert!(
        pump(&event_loop, || dim.get() == 250),
        "the edit reached the prop"
    );
    assert!(
        external.get() >= 1,
        "an editor's change is an external change"
    );

    // A new module with a higher priority.
    write(
        &root.join("cfg/hyper-shell.lua.d/05-new.lua"),
        "hypershell.config{ idle = { dim_ac = 10 } }\n",
    );
    assert!(
        pump(&event_loop, || dim.get() == 10),
        "the new module applies"
    );

    // Its removal brings 10-high back.
    fs::remove_file(root.join("cfg/hyper-shell.lua.d/05-new.lua")).unwrap();
    assert!(
        pump(&event_loop, || dim.get() == 250),
        "the removal applies"
    );
}

#[test]
fn set_writes_the_main_file_and_locks_what_other_files_set() {
    let root = tmp_dir("write");
    layered(&root);
    write(
        &root.join("cfg/hyper-shell.lua.d/20-code.lua"),
        "local format = \"12h\"\nhypershell.config{ clock = { format = format } }\n",
    );
    let main = root.join("cfg/hyper-shell.lua");
    let high = root.join("cfg/hyper-shell.lua.d/10-high.lua");
    let low = root.join("cfg/hyper-shell.lua.d/50-low.lua");
    let code = root.join("cfg/hyper-shell.lua.d/20-code.lua");
    let event_loop = EventLoop::new().unwrap();
    let source = source(&root, false);
    source.attach(&event_loop).unwrap();
    let external = Rc::new(Cell::new(0));
    let _external = {
        let external = external.clone();
        source.watch_external_changes(move |_| external.set(external.get() + 1))
    };

    // A value set in a module is locked: the module ranks above the main
    // file, so writing the main file would not change the effective value.
    let dim: Setting<i32> = Setting::lua_dotted(&source, "idle.dim_ac").unwrap();
    assert!(!dim.is_writable());
    assert_eq!(
        dim.writability(),
        Writability::Locked("Set in hyper-shell.lua.d/10-high.lua".to_owned())
    );
    let main_before = read(&main);
    dim.set(250);
    assert_eq!(dim.get(), 200, "a refused write puts the prop back");
    match source.set(&path("idle.dim_ac"), Value::Int(250)) {
        Err(SettingError::Locked { reason, .. }) => {
            assert_eq!(reason, "Set in hyper-shell.lua.d/10-high.lua");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(dim.reset(), Err(SettingError::Locked { .. })));
    assert_eq!(
        read(&high),
        "hypershell.config{ idle = { dim_ac = 200 } }\n"
    );
    assert_eq!(read(&low), "hypershell.config{ idle = { dim_ac = 300 } }\n");
    assert_eq!(read(&main), main_before, "the main file is untouched");

    // A value from the defaults: inserted into the main file, which keeps
    // its comments.
    let dark: Setting<bool> = Setting::lua_dotted(&source, "dark_mode").unwrap();
    dark.set(false);
    let text = read(&main);
    assert!(text.contains("dark_mode = false"), "{text}");
    assert!(
        text.contains("seed_color = \"#112233\", -- accent"),
        "{text}"
    );
    assert!(text.starts_with("-- my settings\n"), "{text}");
    assert!(!dark.get());
    assert!(matches!(
        dark.provenance(),
        Provenance::File {
            layer: LayerKind::Main,
            ..
        }
    ));
    // No pinning: the value the defaults give removes the main file's field.
    dark.set(true);
    assert!(!read(&main).contains("dark_mode"), "{}", read(&main));
    assert!(dark.get());
    assert!(matches!(
        dark.provenance(),
        Provenance::File {
            layer: LayerKind::Defaults,
            ..
        }
    ));
    dark.set(false);
    assert!(read(&main).contains("dark_mode = false"));

    // No pinning: the built-in value removes the main file's field.
    let seed: Setting<String> = Setting::lua_dotted(&source, "seed_color").unwrap();
    seed.set("#3465a4".to_owned());
    let text = read(&main);
    assert!(!text.contains("seed_color"), "{text}");
    assert!(text.contains("dark_mode = false"), "{text}");
    assert_eq!(seed.get(), "#3465a4");
    assert_eq!(seed.provenance(), Provenance::Builtin);
    // Setting it again to a value that differs inserts it again.
    seed.set("#aabbcc".to_owned());
    assert!(read(&main).contains("seed_color = \"#aabbcc\""));

    // A computed value is locked with its file and line; the prop goes back.
    let clock: Setting<String> = Setting::lua_dotted(&source, "clock.format").unwrap();
    assert_eq!(clock.get(), "12h");
    assert_eq!(
        clock.writability(),
        Writability::Locked("Set by code in hyper-shell.lua.d/20-code.lua:2".to_owned())
    );
    let before = read(&code);
    clock.set("24h".to_owned());
    assert_eq!(clock.get(), "12h", "a refused write puts the prop back");
    assert_eq!(read(&code), before);
    match source.set(&path("clock.format"), Value::Str("24h".into())) {
        Err(SettingError::Locked { reason, .. }) => {
            assert_eq!(reason, "Set by code in hyper-shell.lua.d/20-code.lua:2");
        }
        other => panic!("{other:?}"),
    }
    // A computed winner stays locked for a reset too.
    assert!(matches!(clock.reset(), Err(SettingError::Locked { .. })));
    assert_eq!(read(&code), before);

    // The watcher sees the source's own writes as its own: no external
    // change (no conflict), and the values stay.
    run_for(&event_loop, Duration::from_millis(600));
    assert_eq!(external.get(), 0, "own writes are no external change");
    assert_eq!(dim.get(), 200);
    assert!(!dark.get());

    // Reset removes the main file's literal: the defaults apply again.
    dark.reset().unwrap();
    assert!(!read(&main).contains("dark_mode"), "{}", read(&main));
    assert!(dark.get());
    run_for(&event_loop, Duration::from_millis(300));
    assert_eq!(external.get(), 0);

    // An editor's change afterwards is an external change.
    write(&high, "hypershell.config{ idle = { dim_ac = 310 } }\n");
    assert!(pump(&event_loop, || dim.get() == 310));
    assert!(external.get() >= 1);
}

#[test]
fn the_writer_reports_what_it_did() {
    let root = tmp_dir("outcome");
    layered(&root);
    let source = source(&root, false);
    let writer = source.writer();
    let main = root.join("cfg/hyper-shell.lua");
    let mut marks = Vec::new();
    let mut mark = |path: &Path, _hash| marks.push(path.to_owned());

    // A module sets idle.dim_ac: the main file cannot change its value.
    match writer.set(
        &source.snapshot(),
        &path("idle.dim_ac"),
        &Value::Int(5),
        &mut mark,
    ) {
        Err(SettingError::Locked { reason, .. }) => {
            assert_eq!(reason, "Set in hyper-shell.lua.d/10-high.lua");
        }
        other => panic!("{other:?}"),
    }
    // The main file's own literal is replaced in place.
    let outcome = writer
        .set(
            &source.snapshot(),
            &path("seed_color"),
            &Value::Str("#445566".into()),
            &mut mark,
        )
        .unwrap();
    assert_eq!(
        outcome,
        WriteOutcome::Replaced {
            file: main.clone(),
            line: 2
        }
    );
    source.reload();
    assert_eq!(
        writer.reset_value(&source.snapshot(), &path("seed_color")),
        Some(Value::Str("#3465a4".into()))
    );
    let outcome = writer
        .set(
            &source.snapshot(),
            &path("seed_color"),
            &Value::Str("#445566".into()),
            &mut mark,
        )
        .unwrap();
    assert_eq!(outcome, WriteOutcome::Unchanged);
    let outcome = writer
        .set(
            &source.snapshot(),
            &path("dark_mode"),
            &Value::Bool(false),
            &mut mark,
        )
        .unwrap();
    assert_eq!(outcome, WriteOutcome::Inserted { file: main.clone() });
    source.reload();
    // The built-in value of a key the main file sets removes the field.
    let outcome = writer
        .set(
            &source.snapshot(),
            &path("seed_color"),
            &Value::Str("#3465a4".into()),
            &mut mark,
        )
        .unwrap();
    assert_eq!(
        outcome,
        WriteOutcome::Removed {
            file: main.clone(),
            line: 2
        }
    );
    source.reload();
    // A reset of a value from the defaults changes nothing.
    let outcome = writer
        .reset(&source.snapshot(), &path("clock.format"), &mut mark)
        .unwrap();
    assert_eq!(outcome, WriteOutcome::Unchanged);
    assert_eq!(marks, vec![main.clone(), main.clone(), main]);
    // A reset cannot change what a module sets: the current value.
    assert_eq!(
        writer.reset_value(&source.snapshot(), &path("idle.dim_ac")),
        Some(Value::Int(200))
    );
    // An invalid value is refused before anything is read.
    assert!(matches!(
        writer.set(
            &source.snapshot(),
            &path("idle.dim_ac"),
            &Value::Int(-1),
            &mut |_, _| {}
        ),
        Err(SettingError::Type(_))
    ));
}

#[test]
fn locks_secrets_unwritable_and_failing_files() {
    let root = tmp_dir("locks");
    layered(&root);
    let source = source(&root, false);

    let secret = path("proxy.password");
    assert!(
        matches!(source.writability(&secret), Writability::Locked(reason) if reason.contains("secret"))
    );
    assert!(matches!(
        source.set(&secret, Value::Str("x".into())),
        Err(SettingError::Locked { .. })
    ));

    // A file without write access.
    let main = root.join("cfg/hyper-shell.lua");
    fs::set_permissions(&main, fs::Permissions::from_mode(0o444)).unwrap();
    let seed = path("seed_color");
    let writability = source.writability(&seed);
    fs::set_permissions(&main, fs::Permissions::from_mode(0o644)).unwrap();
    if rustix_is_root() {
        println!("root ignores file modes: the read-only check is skipped");
    } else {
        assert_eq!(
            writability,
            Writability::Locked("hyper-shell.lua cannot be edited (no write access)".to_owned())
        );
    }

    // A module that cannot be written is still "Set in": the main file is
    // not the place to change what it sets.
    let high = root.join("cfg/hyper-shell.lua.d/10-high.lua");
    let dim = path("idle.dim_ac");
    assert_eq!(
        source.writability(&dim),
        Writability::Locked("Set in hyper-shell.lua.d/10-high.lua".to_owned())
    );

    // A file that fails on reload keeps its last good settings and is
    // locked.
    write(&high, "hypershell.config{ idle = { dim_ac = 200 }\n");
    source.reload();
    assert_eq!(source.get(&dim).unwrap(), Value::Int(200));
    match source.writability(&dim) {
        Writability::Locked(reason) => assert!(
            reason.starts_with("hyper-shell.lua.d/10-high.lua failed to load"),
            "{reason}"
        ),
        other => panic!("{other:?}"),
    }
}

/// Whether the tests run as root (who may write read-only files).
fn rustix_is_root() -> bool {
    fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
        .unwrap_or(false)
}

#[test]
fn a_map_key_with_dots_is_inserted_and_read_back() {
    let root = tmp_dir("map");
    let source = source(&root, false);
    let app = KeyPath(vec![
        "notifications".into(),
        "apps".into(),
        "org.example.App".into(),
        "enable".into(),
    ]);
    let enable: Setting<bool> = Setting::lua(&source, &app).unwrap();
    assert!(enable.get());
    enable.set(false);
    let main = root.join("cfg/hyper-shell.lua");
    assert!(
        read(&main).contains("[\"org.example.App\"]"),
        "{}",
        read(&main)
    );
    assert!(!enable.get());

    // A new source reads it from the file.
    let other = source_again(&root);
    assert_eq!(other.get(&app).unwrap(), Value::Bool(false));

    // Back to the built-in: the field goes, nothing is pinned.
    enable.set(true);
    assert!(!read(&main).contains("enable"), "{}", read(&main));
    assert!(enable.get());
}

fn source_again(root: &Path) -> LuaSettings {
    source(root, false)
}

#[test]
fn a_state_key_goes_to_the_state_file() {
    let root = tmp_dir("state");
    let event_loop = EventLoop::new().unwrap();
    let source = source(&root, false);
    source.attach(&event_loop).unwrap();
    let state = root.join("state/hyper-shell-state.lua");
    assert_eq!(source.state_path(), Some(state.clone()));

    let dnd: Setting<bool> = Setting::lua_dotted(&source, "do_not_disturb").unwrap();
    assert!(!dnd.get());
    assert_eq!(dnd.provenance(), Provenance::Builtin);
    dnd.set(true);
    let text = read(&state);
    assert!(
        text.starts_with("-- machine-written; do not edit"),
        "{text}"
    );
    assert!(text.contains("do_not_disturb = true"), "{text}");
    assert!(
        !root.join("cfg/hyper-shell.lua").exists(),
        "no settings file is written"
    );
    assert_eq!(
        dnd.provenance(),
        Provenance::StateFile {
            path: state.clone()
        }
    );

    let colors: Setting<Vec<String>> = Setting::lua_dotted(&source, "recent_colors").unwrap();
    colors.set(vec!["#ff0000".into()]);

    // Another writer (the settings app) reads and writes the same file.
    let other = source_again(&root);
    assert_eq!(
        other.get(&path("do_not_disturb")).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        other.get(&path("recent_colors")).unwrap(),
        Value::List(vec![Value::Str("#ff0000".into())])
    );
    other
        .set(&path("do_not_disturb"), Value::Bool(false))
        .unwrap();
    assert!(
        pump(&event_loop, || !dnd.get()),
        "the other writer's change arrived"
    );
    assert_eq!(
        colors.get(),
        vec!["#ff0000".to_owned()],
        "its own keys are kept"
    );

    // Reset removes the key.
    colors.reset().unwrap();
    assert!(colors.get().is_empty());
    assert!(!read(&state).contains("recent_colors"));
}

#[test]
fn a_corrupt_state_file_is_reported_at_creation_and_on_reload() {
    // Settings specification 4.4: a state file that fails to evaluate is
    // renamed, the state starts from the built-ins, and the event reaches
    // the program (which notifies the user).
    let root = tmp_dir("state-corrupt");
    let state = root.join("state/hyper-shell-state.lua");
    write(&state, "return { version = 1, values = { do_not_disturb = ");
    let source = source(&root, false);
    let error = source.state_error().expect("the corrupt file is reported");
    assert_eq!(error.file.as_deref(), Some(state.as_path()));
    assert!(!state.exists(), "the corrupt file is renamed");
    assert_eq!(
        source.get(&path("do_not_disturb")).unwrap(),
        Value::Bool(false),
        "the state starts from the built-ins"
    );

    let seen: Rc<RefCell<Vec<ConfigError>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let _watch = source.watch_state_errors(move |error| sink.borrow_mut().push(error.clone()));
    // A good file on reload reports nothing.
    write(
        &state,
        "return { version = 1, values = { do_not_disturb = true } }",
    );
    source.reload_state();
    assert!(seen.borrow().is_empty());
    assert_eq!(
        source.get(&path("do_not_disturb")).unwrap(),
        Value::Bool(true)
    );
    // A corrupt one is reported once, to every watcher.
    write(&state, "this is not a table");
    source.reload_state();
    assert_eq!(seen.borrow().len(), 1, "{:?}", seen.borrow());
    assert_eq!(seen.borrow()[0].file.as_deref(), Some(state.as_path()));
    assert_eq!(source.state_error(), Some(seen.borrow()[0].clone()));
}

#[test]
fn safe_mode_is_read_only() {
    let root = tmp_dir("safe");
    layered(&root);
    let main = root.join("cfg/hyper-shell.lua");
    let before = read(&main);
    let source = source(&root, true);

    // Only the built-ins and the packaged defaults load.
    let seed: Setting<String> = Setting::lua_dotted(&source, "seed_color").unwrap();
    assert_eq!(seed.get(), "#3465a4");
    let dim: Setting<i32> = Setting::lua_dotted(&source, "idle.dim_ac").unwrap();
    assert_eq!(dim.get(), 60);

    for key in ["seed_color", "idle.dim_ac", "dark_mode", "clock.format"] {
        assert_eq!(
            source.writability(&path(key)),
            Writability::Locked(SAFE_MODE_REASON.to_owned()),
            "{key}"
        );
    }
    seed.set("#000000".to_owned());
    assert_eq!(
        seed.get(),
        "#3465a4",
        "the refused write puts the prop back"
    );
    assert!(matches!(
        source.set(&path("dark_mode"), Value::Bool(false)),
        Err(SettingError::Locked { .. })
    ));
    assert_eq!(read(&main), before, "nothing is written");
    assert!(!root.join("cfg/hyper-shell.lua.d/90-x.lua").exists());
    assert!(
        !root.join("cfg/.settings.lock").exists(),
        "a refused write does not even take the lock"
    );
}

/// A source over `config_dir` (state and defaults under `root`).
fn source_in(root: &Path, config_dir: &Path) -> LuaSettings {
    let vars: HashMap<&str, OsString> = HashMap::from([
        ("HYPERDE_CONFIG_DIR", config_dir.as_os_str().to_owned()),
        ("HYPERDE_STATE_DIR", root.join("state").into_os_string()),
        (
            "HYPERDE_DEFAULTS_DIR",
            root.join("defaults").into_os_string(),
        ),
    ]);
    let locations = Locations::from_vars(&|name| vars.get(name).cloned()).expect("locations");
    let api = DataApi {
        program: Program::HyperShell,
        catalogue: catalogue(),
        lists: Vec::new(),
    };
    LuaSettings::new(LuaSettingsOptions::new(api, locations))
}

#[test]
fn a_value_set_in_a_helper_is_locked_and_the_main_file_is_written() {
    let root = tmp_dir("helper");
    // $CFG is a symlink, as dotfile managers make it: the helper's origin is
    // its real path, which is still inside the configuration directory.
    fs::remove_dir(root.join("cfg")).unwrap();
    let real = root.join("real-cfg");
    std::os::unix::fs::symlink(&real, root.join("cfg")).unwrap();
    let main = real.join("hyper-shell.lua");
    let helper = real.join("hyper-shell.lua.d/lib/theme.lua");
    write(&main, "-- main\nrequire(\"theme\")\n");
    write(&helper, "hypershell.config{ seed_color = \"#123456\" }\n");
    let source = source_in(&root, &root.join("cfg"));
    assert!(
        source.snapshot().errors().is_empty(),
        "{:?}",
        source.snapshot().errors()
    );

    let seed: Setting<String> = Setting::lua_dotted(&source, "seed_color").unwrap();
    assert_eq!(seed.get(), "#123456");
    assert_eq!(
        seed.provenance(),
        Provenance::File {
            path: helper.clone(),
            line: Some(1),
            layer: LayerKind::Main,
        }
    );
    assert_eq!(
        source.writer().display_path(&helper),
        "hyper-shell.lua.d/lib/theme.lua"
    );
    // The helper's write is not in the main file itself: writing the main
    // file would not change the effective value, so the key is locked.
    assert_eq!(
        seed.writability(),
        Writability::Locked("Set in hyper-shell.lua.d/lib/theme.lua".to_owned())
    );
    seed.set("#654321".to_owned());
    assert_eq!(seed.get(), "#123456", "a refused write puts the prop back");
    assert_eq!(
        read(&helper),
        "hypershell.config{ seed_color = \"#123456\" }\n"
    );
    assert_eq!(read(&main), "-- main\nrequire(\"theme\")\n");

    // A statement of the main file itself after the `require` wins over the
    // helper and is replaced in place, through the symlinked directory.
    write(
        &main,
        "-- main\nrequire(\"theme\")\nhypershell.config{ seed_color = \"#abcdef\" }\n",
    );
    source.reload();
    assert_eq!(seed.get(), "#abcdef");
    assert_eq!(seed.writability(), Writability::Writable);
    seed.set("#654321".to_owned());
    assert_eq!(
        read(&main),
        "-- main\nrequire(\"theme\")\nhypershell.config{ seed_color = \"#654321\" }\n"
    );
    assert_eq!(
        read(&helper),
        "hypershell.config{ seed_color = \"#123456\" }\n"
    );
    assert_eq!(seed.get(), "#654321");
}

/// The files of the conflict tests: the main file, which sets two keys.
fn conflict_files(root: &Path) -> PathBuf {
    let main = root.join("cfg/hyper-shell.lua");
    write(
        &main,
        "hypershell.config{ idle = { dim_ac = 200 }, seed_color = \"#000001\" }\n",
    );
    main
}

#[test]
fn a_conflicting_edit_is_resolved_again_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tmp_dir("conflict");
    let main = conflict_files(&root);
    let source = source(&root, false);
    let dim = path("idle.dim_ac");
    let edited =
        "hypershell.config{ idle = { dim_ac = 200 }, seed_color = \"#000002\" }\n-- edited\n";

    // An editor saves another key of the same file between the read and the
    // write: the write resolves again and applies to the new content.
    let calls = Arc::new(AtomicUsize::new(0));
    let writer = {
        let (calls, main) = (calls.clone(), main.clone());
        source.writer().clone().with_before_write(move |_| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                fs::write(&main, edited).unwrap();
            }
        })
    };
    let mut marks = Vec::new();
    let outcome = writer
        .set(&source.snapshot(), &dim, &Value::Int(5), &mut |path, _| {
            marks.push(path.to_owned())
        })
        .unwrap();
    assert_eq!(
        outcome,
        WriteOutcome::Replaced {
            file: main.clone(),
            line: 1
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        read(&main),
        "hypershell.config{ idle = { dim_ac = 5 }, seed_color = \"#000002\" }\n-- edited\n"
    );
    assert_eq!(marks, vec![main.clone()]);

    // The editor changes the key itself: the change is refused and the
    // editor's value stays.
    conflict_files(&root);
    source.reload();
    let editor = "hypershell.config{ idle = { dim_ac = 7 }, seed_color = \"#000001\" }\n";
    let writer = {
        let main = main.clone();
        source
            .writer()
            .clone()
            .with_before_write(move |_| fs::write(&main, editor).unwrap())
    };
    match writer.set(&source.snapshot(), &dim, &Value::Int(5), &mut |_, _| {}) {
        Err(error @ SettingError::Conflict { .. }) => assert_eq!(
            error.to_string(),
            "hyper-shell.lua changed on disk; your change was not saved"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(read(&main), editor);

    // The editor already saved the new value: nothing more to write.
    conflict_files(&root);
    source.reload();
    let same = "hypershell.config{ idle = { dim_ac = 5 }, seed_color = \"#000001\" }\n";
    let writer = {
        let main = main.clone();
        source
            .writer()
            .clone()
            .with_before_write(move |_| fs::write(&main, same).unwrap())
    };
    assert_eq!(
        writer
            .set(&source.snapshot(), &dim, &Value::Int(5), &mut |_, _| {})
            .unwrap(),
        WriteOutcome::Unchanged
    );
    assert_eq!(read(&main), same);

    // A second conflict fails.
    conflict_files(&root);
    source.reload();
    let calls = Arc::new(AtomicUsize::new(0));
    let writer = {
        let (calls, main) = (calls.clone(), main.clone());
        source.writer().clone().with_before_write(move |_| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            let text = format!(
                "hypershell.config{{ idle = {{ dim_ac = 200 }}, seed_color = \"#00001{n}\" }}\n"
            );
            fs::write(&main, text).unwrap();
        })
    };
    assert!(matches!(
        writer.set(&source.snapshot(), &dim, &Value::Int(5), &mut |_, _| {}),
        Err(SettingError::Conflict { .. })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(read(&main).contains("dim_ac = 200"), "{}", read(&main));
}
