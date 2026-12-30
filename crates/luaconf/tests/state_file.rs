//! The machine-written state file: format, merging writers, corrupt files
//! (spec 1.3, 4.4). HyperTK, no upstream counterpart.

#![cfg(feature = "eval")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use common::{locations, tmp_dir, write_file};
use hypertk_luaconf::catalogue::{Apply, Catalogue, KeyDesc, Storage, Strictness, ValueType};
use hypertk_luaconf::paths::Locations;
use hypertk_luaconf::state::StateFile;
use hypertk_luaconf::value::{KeyPath, Value};
use hypertk_luaconf::write::{SettingsLock, WriteError, content_hash};

fn key(path: &str, ty: ValueType, default: Value, storage: Storage) -> KeyDesc {
    KeyDesc {
        path: KeyPath::parse_dotted(path),
        ty,
        default,
        summary: String::new(),
        description: String::new(),
        apply: Apply::Live,
        storage,
        legacy_id: None,
        secret: false,
        bridge: None,
    }
}

fn catalogue() -> Arc<Catalogue> {
    let keys = vec![
        key(
            "do_not_disturb",
            ValueType::Bool,
            Value::Bool(false),
            Storage::State,
        ),
        key(
            "night_light",
            ValueType::Bool,
            Value::Bool(false),
            Storage::State,
        ),
        key(
            "home_items",
            ValueType::Str,
            Value::Str(String::new()),
            Storage::State,
        ),
        key(
            "keep_awake_until",
            ValueType::Int {
                min: i64::MIN,
                max: i64::MAX,
            },
            Value::Int(0),
            Storage::State,
        ),
        key(
            "last_color_correction",
            ValueType::Double {
                min: 0.0,
                max: 10.0,
            },
            Value::Float(1.0),
            Storage::State,
        ),
        key(
            "recent_colors",
            ValueType::Array(Box::new(ValueType::Str)),
            Value::List(Vec::new()),
            Storage::State,
        ),
        key(
            "keyboard_positions",
            ValueType::Map(Box::new(ValueType::Tuple(vec![
                ValueType::Int {
                    min: -100_000,
                    max: 100_000,
                },
                ValueType::Int {
                    min: -100_000,
                    max: 100_000,
                },
            ]))),
            Value::Map(BTreeMap::new()),
            Storage::State,
        ),
        key(
            "screensaver.mpvbackground_migrated",
            ValueType::Bool,
            Value::Bool(false),
            Storage::State,
        ),
        key(
            "screensaver.timeout",
            ValueType::Int { min: 0, max: 3600 },
            Value::Int(300),
            Storage::Setting,
        ),
    ];
    Arc::new(Catalogue::new(keys, Strictness::Strict).unwrap())
}

fn k(path: &str) -> KeyPath {
    KeyPath::parse_dotted(path)
}

fn lock(loc: &Locations) -> SettingsLock {
    SettingsLock::acquire(loc, Duration::from_secs(2)).unwrap()
}

const NAME: &str = "hyper-shell-state";

#[test]
fn missing_file_is_the_built_ins() {
    let root = tmp_dir("state-missing");
    let loc = locations(&root, None, false);
    let (state, error) = StateFile::load(&loc, NAME, catalogue());
    assert!(error.is_none());
    assert_eq!(state.path(), root.join("state/hyper-shell-state.lua"));
    assert!(state.values().is_empty());
    assert_eq!(state.get(&k("do_not_disturb")), Some(&Value::Bool(false)));
    assert_eq!(state.get(&k("no_such_key")), None);
}

#[test]
fn update_writes_a_file_that_reads_back() {
    let root = tmp_dir("state-roundtrip");
    let loc = locations(&root, None, false);
    let (mut state, _) = StateFile::load(&loc, NAME, catalogue());
    let positions = Value::Map(BTreeMap::from([
        (
            "org.example.App".to_owned(),
            Value::List(vec![Value::Int(10), Value::Int(-20)]),
        ),
        (
            "end".to_owned(),
            Value::List(vec![Value::Int(0), Value::Int(0)]),
        ),
    ]));
    let changes = vec![
        (k("do_not_disturb"), Some(Value::Bool(true))),
        (
            k("home_items"),
            Some(Value::Str("[{\"id\": \"a\\b\"}]\n\ttab \u{1} é".to_owned())),
        ),
        (k("keep_awake_until"), Some(Value::Int(i64::MIN))),
        // An integral number for a Double key stays a float.
        (k("last_color_correction"), Some(Value::Int(2))),
        (
            k("recent_colors"),
            Some(Value::List(vec![
                Value::Str("#ff0000".to_owned()),
                Value::Str("#00ff00".to_owned()),
            ])),
        ),
        (k("keyboard_positions"), Some(positions.clone())),
        (
            k("screensaver.mpvbackground_migrated"),
            Some(Value::Bool(true)),
        ),
    ];
    let hash = state.update(&lock(&loc), &changes).unwrap();
    let text = fs::read_to_string(state.path()).unwrap();
    assert_eq!(hash, content_hash(text.as_bytes()));
    assert!(text.starts_with(
        "-- machine-written; do not edit; settings belong in hyper-shell.lua\nreturn {\n  version = 1,\n"
    ));
    assert!(text.contains("last_color_correction = 2.0,"), "{text}");
    assert!(
        text.contains("[\"org.example.App\"] = { 10, -20 },"),
        "{text}"
    );
    assert!(text.contains("[\"end\"] = { 0, 0 },"), "{text}");
    assert!(
        text.contains("screensaver = {\n      mpvbackground_migrated = true,\n    },"),
        "{text}"
    );

    // $STATE was created private.
    let mode = fs::metadata(root.join("state"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);

    let (fresh, error) = StateFile::load(&loc, NAME, catalogue());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(fresh.values(), state.values());
    assert_eq!(
        fresh.get(&k("last_color_correction")),
        Some(&Value::Float(2.0))
    );
    assert_eq!(
        fresh.get(&k("keep_awake_until")),
        Some(&Value::Int(i64::MIN))
    );
    assert_eq!(fresh.get(&k("keyboard_positions")), Some(&positions));
    assert_eq!(fresh.values().len(), 7);
}

#[test]
fn two_writers_merge_their_keys() {
    let root = tmp_dir("state-merge");
    let loc = locations(&root, None, false);
    let (mut shell, _) = StateFile::load(&loc, NAME, catalogue());
    let (mut settings, _) = StateFile::load(&loc, NAME, catalogue());

    {
        let lock = lock(&loc);
        shell
            .update(&lock, &[(k("do_not_disturb"), Some(Value::Bool(true)))])
            .unwrap();
    }
    {
        let lock = lock(&loc);
        settings
            .update(&lock, &[(k("night_light"), Some(Value::Bool(true)))])
            .unwrap();
    }
    assert_eq!(settings.get(&k("do_not_disturb")), Some(&Value::Bool(true)));
    assert_eq!(settings.get(&k("night_light")), Some(&Value::Bool(true)));

    // The shell sees the other writer's key after a reload.
    assert_eq!(shell.get(&k("night_light")), Some(&Value::Bool(false)));
    assert_eq!(shell.reload(), Ok(true));
    assert_eq!(shell.get(&k("night_light")), Some(&Value::Bool(true)));
    assert_eq!(shell.reload(), Ok(false));

    // Removing a key (None) keeps the other one.
    {
        let lock = lock(&loc);
        shell.update(&lock, &[(k("do_not_disturb"), None)]).unwrap();
    }
    assert_eq!(settings.reload(), Ok(true));
    assert_eq!(settings.values().len(), 1);
    assert_eq!(
        settings.get(&k("do_not_disturb")),
        Some(&Value::Bool(false))
    );
    assert_eq!(settings.get(&k("night_light")), Some(&Value::Bool(true)));
}

#[test]
fn concurrent_writers_under_the_lock_lose_nothing() {
    let root = tmp_dir("state-threads");
    let loc = locations(&root, None, false);
    let writer = |name: &'static str, loc: Locations| {
        std::thread::spawn(move || {
            let (mut state, _) = StateFile::load(&loc, NAME, catalogue());
            for n in 0..20 {
                let lock = SettingsLock::acquire(&loc, Duration::from_secs(5)).unwrap();
                let value = if name == "home_items" {
                    Value::Str(format!("items {n}"))
                } else {
                    Value::List(vec![Value::Str(format!("#{n:06}"))])
                };
                state.update(&lock, &[(k(name), Some(value))]).unwrap();
            }
        })
    };
    let a = writer("home_items", loc.clone());
    let b = writer("recent_colors", loc.clone());
    a.join().unwrap();
    b.join().unwrap();
    let (fresh, error) = StateFile::load(&loc, NAME, catalogue());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        fresh.get(&k("home_items")),
        Some(&Value::Str("items 19".to_owned()))
    );
    assert_eq!(
        fresh.get(&k("recent_colors")),
        Some(&Value::List(vec![Value::Str("#000019".to_owned())]))
    );
}

#[test]
fn keys_merged_by_update_are_reported_by_the_next_reload() {
    let root = tmp_dir("state-merge-report");
    let loc = locations(&root, None, false);
    let (mut shell, _) = StateFile::load(&loc, NAME, catalogue());
    let (mut settings, _) = StateFile::load(&loc, NAME, catalogue());
    settings
        .update(&lock(&loc), &[(k("night_light"), Some(Value::Bool(true)))])
        .unwrap();
    // The shell writes before its watcher reported the other write: the
    // update merges night_light, and the file then hashes to the shell's
    // own write. The reload after that trigger must still say "changed".
    shell
        .update(
            &lock(&loc),
            &[(k("do_not_disturb"), Some(Value::Bool(true)))],
        )
        .unwrap();
    assert_eq!(shell.get(&k("night_light")), Some(&Value::Bool(true)));
    assert_eq!(shell.reload(), Ok(true));
    assert_eq!(shell.reload(), Ok(false));
    // An update that merges nothing new reports nothing.
    shell
        .update(
            &lock(&loc),
            &[(k("do_not_disturb"), Some(Value::Bool(false)))],
        )
        .unwrap();
    assert_eq!(shell.reload(), Ok(false));
}

#[test]
fn corrupt_file_is_renamed_and_reported() {
    let root = tmp_dir("state-corrupt");
    let loc = locations(&root, None, false);
    let path = root.join("state/hyper-shell-state.lua");
    write_file(
        &path,
        "return { version = 1, values = { do_not_disturb = true }\n",
    );

    let (state, error) = StateFile::load(&loc, NAME, catalogue());
    let error = error.expect("an error");
    assert_eq!(error.file.as_deref(), Some(path.as_path()));
    assert!(error.message.contains("corrupt"), "{error}");
    assert!(!path.exists());
    let renamed: Vec<String> = fs::read_dir(root.join("state"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert!(
        renamed[0].starts_with("hyper-shell-state.lua.corrupt-"),
        "{renamed:?}"
    );
    assert!(error.message.contains(&renamed[0]), "{error}");
    assert!(state.values().is_empty());
    assert_eq!(state.get(&k("do_not_disturb")), Some(&Value::Bool(false)));
}

#[test]
fn wrong_shapes_and_code_are_corrupt() {
    let root = tmp_dir("state-shapes");
    let loc = locations(&root, None, false);
    let path = root.join("state/hyper-shell-state.lua");
    for text in [
        "return 1",
        "return { values = {} }",
        "return { version = 2, values = {} }",
        "return { version = 1, values = { 1, 2 } }",
        "return { version = 1, values = { x = function() end } }",
        "os.exit(1)",
        "while true do end",
        "return { version = 1, values = { s = string.rep('x', 10) } }",
    ] {
        write_file(&path, text);
        let (state, error) = StateFile::load(&loc, NAME, catalogue());
        assert!(error.is_some(), "accepted: {text}");
        assert!(!path.exists(), "not renamed: {text}");
        assert!(state.values().is_empty());
    }
}

#[test]
fn reload_after_corruption_reports_and_resets() {
    let root = tmp_dir("state-reload-corrupt");
    let loc = locations(&root, None, false);
    let (mut state, _) = StateFile::load(&loc, NAME, catalogue());
    state
        .update(
            &lock(&loc),
            &[(k("do_not_disturb"), Some(Value::Bool(true)))],
        )
        .unwrap();
    fs::write(state.path(), "garbage(").unwrap();
    assert!(state.reload().is_err());
    assert!(state.values().is_empty());
    assert!(!state.path().exists());
    // The values went back to the built-ins: the next reload (after the
    // trigger of the rename) says so once.
    assert_eq!(state.reload(), Ok(true));
    assert_eq!(state.reload(), Ok(false));
}

#[test]
fn state_file_is_send() {
    fn send<T: Send>() {}
    send::<StateFile>();
}

#[test]
fn invalid_changes_write_nothing() {
    let root = tmp_dir("state-invalid");
    let loc = locations(&root, None, false);
    let (mut state, _) = StateFile::load(&loc, NAME, catalogue());
    let lock = lock(&loc);
    for change in [
        (k("no_such_key"), Some(Value::Bool(true))),
        (k("screensaver.timeout"), Some(Value::Int(10))),
        (k("do_not_disturb"), Some(Value::Str("yes".to_owned()))),
        (k("keep_awake_until"), Some(Value::Function(1))),
    ] {
        let result = state.update(&lock, std::slice::from_ref(&change));
        assert!(
            matches!(result, Err(WriteError::NotWritable { .. })),
            "{change:?}: {result:?}"
        );
    }
    assert!(!state.path().exists());
}

#[test]
fn unknown_entries_are_kept() {
    let root = tmp_dir("state-foreign");
    let loc = locations(&root, None, false);
    let path = root.join("state/hyper-shell-state.lua");
    write_file(
        &path,
        "return { version = 1, values = {\n  future_key = { a = 1.5 },\n  screensaver = { timeout = 5, new_flag = true },\n  do_not_disturb = 'not a boolean',\n  night_light = true,\n} }\n",
    );
    let (mut state, error) = StateFile::load(&loc, NAME, catalogue());
    assert!(error.is_none(), "{error:?}");
    // Only valid state keys are values; the bad one is dropped.
    assert_eq!(
        state.values().keys().cloned().collect::<Vec<_>>(),
        vec![k("night_light")]
    );
    state
        .update(
            &lock(&loc),
            &[(k("recent_colors"), Some(Value::List(Vec::new())))],
        )
        .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("future_key = {\n      a = 1.5,\n    },"),
        "{text}"
    );
    assert!(text.contains("timeout = 5,"), "{text}");
    assert!(text.contains("new_flag = true,"), "{text}");
    assert!(!text.contains("not a boolean"), "{text}");
    assert!(text.contains("recent_colors = {},"), "{text}");
    let (fresh, error) = StateFile::load(&loc, NAME, catalogue());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        fresh.get(&k("recent_colors")),
        Some(&Value::List(Vec::new()))
    );
}

#[test]
fn other_names_get_a_generic_header() {
    let root = tmp_dir("state-generic");
    let loc = locations(&root, None, false);
    let (mut state, _) = StateFile::load(&loc, "misc", catalogue());
    state
        .update(&lock(&loc), &[(k("night_light"), Some(Value::Bool(true)))])
        .unwrap();
    let text = fs::read_to_string(root.join("state/misc.lua")).unwrap();
    assert!(
        text.starts_with("-- machine-written; do not edit\nreturn {"),
        "{text}"
    );
}
