//! HyperTK, no upstream counterpart: the engine over database files
//! (written by our gvdb and by GLib's `dconf compile`), change sets.

mod common;

use std::collections::BTreeMap;

use common::Env;
use hypertk_dconf::{Changeset, DbSource, Engine, Profile, Variant};
use hypertk_gvariant::ByteOrder;
use hypertk_gvdb::{Item, TableBuilder};

fn v(value: &Variant) -> Vec<u8> {
    Variant::Variant(Box::new(value.clone())).to_bytes(ByteOrder::NATIVE)
}

fn write_db(path: &std::path::Path, values: &[(&str, Variant)], locks: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut table = TableBuilder::new();
    for (key, value) in values {
        table.insert_path(key, v(value));
    }
    if !locks.is_empty() {
        let mut lock_table = TableBuilder::new();
        for key in locks {
            lock_table.insert(key, Item::Value(v(&Variant::String(String::new()))), None);
        }
        table.insert(".locks", Item::Table(lock_table), None);
    }
    hypertk_gvdb::write_file(path, &table, false).unwrap();
}

fn stack_profile() -> Profile {
    Profile {
        sources: vec![
            DbSource::User("user".into()),
            DbSource::System("site".into()),
            DbSource::System("vendor".into()),
        ],
    }
}

#[test]
fn stack_order_locks_and_listing() {
    let env = Env::files("stack");
    let paths = env.paths();
    write_db(
        &paths.user_db("user"),
        &[
            ("/a/x", Variant::Int32(1)),
            ("/a/locked", Variant::Int32(10)),
            ("/a/sub/y", Variant::Boolean(true)),
        ],
        &[],
    );
    write_db(
        &paths.system_db("site"),
        &[
            ("/a/x", Variant::Int32(2)),
            ("/a/site-only", Variant::Int32(3)),
        ],
        &["/a/locked"],
    );
    write_db(
        &paths.system_db("vendor"),
        &[
            ("/a/locked", Variant::Int32(30)),
            ("/b/z", Variant::String("z".into())),
        ],
        &[],
    );
    let engine = Engine::new(stack_profile(), paths).unwrap();
    assert_eq!(engine.read("/a/x"), Some(Variant::Int32(1)));
    assert_eq!(engine.read_user("/a/x"), Some(Variant::Int32(1)));
    assert_eq!(engine.read_default("/a/x"), Some(Variant::Int32(2)));
    assert_eq!(engine.read("/a/site-only"), Some(Variant::Int32(3)));
    assert_eq!(engine.read_user("/a/site-only"), None);
    // Locked in "site": the user's value is ignored, "vendor" gives it.
    assert_eq!(engine.read("/a/locked"), Some(Variant::Int32(30)));
    assert!(!engine.is_writable("/a/locked"));
    assert!(engine.is_writable("/a/x"));
    assert_eq!(engine.list_locks("/a/"), ["/a/locked"]);
    assert_eq!(engine.list_locks("/b/"), Vec::<String>::new());
    assert_eq!(engine.list("/a/"), ["locked", "site-only", "sub/", "x"]);
    assert_eq!(engine.list("/"), ["a/", "b/"]);
    assert_eq!(engine.read("/missing"), None);
    assert_eq!(engine.read("not-a-key"), None);
}

#[test]
fn missing_databases_read_as_empty_and_appear_on_refresh() {
    let env = Env::files("missing");
    let paths = env.paths();
    let mut engine = Engine::new(Profile::default_profile(), paths.clone()).unwrap();
    assert_eq!(engine.read("/k"), None);
    assert!(!engine.refresh());
    write_db(&paths.user_db("user"), &[("/k", Variant::Uint32(7))], &[]);
    assert!(engine.refresh());
    assert_eq!(engine.read("/k"), Some(Variant::Uint32(7)));
    assert!(!engine.refresh());
}

#[test]
fn refresh_follows_the_invalidation_flag() {
    let env = Env::files("flag");
    let paths = env.paths();
    write_db(&paths.user_db("user"), &[("/k", Variant::Int32(1))], &[]);
    let mut engine = Engine::new(Profile::default_profile(), paths.clone()).unwrap();
    // The engine created the flag file (one zero byte).
    let flag = paths.shm_flag("user");
    assert_eq!(std::fs::read(&flag).unwrap(), [0]);
    assert!(!engine.refresh());
    // Setting the flag alone (the database file is unchanged) forces a
    // re-map.
    std::fs::write(&flag, [1]).unwrap();
    assert!(engine.refresh());
    assert_eq!(engine.read("/k"), Some(Variant::Int32(1)));
}

#[test]
fn reads_databases_glib_compiles() {
    if !common::have(&["dconf"]) {
        return;
    }
    let env = Env::files("glibdb");
    let keyfiles = env.tmp.0.join("site.d");
    std::fs::create_dir_all(keyfiles.join("locks")).unwrap();
    std::fs::write(
        keyfiles.join("00-defaults"),
        "[org/hypertk/test]\nenabled=false\nheight=64\nname='site'\ntiles=['a', 'b']\nbig=int64 -5\n",
    )
    .unwrap();
    std::fs::write(
        keyfiles.join("locks/00-locks"),
        "/org/hypertk/test/height\n",
    )
    .unwrap();
    let paths = env.paths();
    std::fs::create_dir_all(paths.system_db("x").parent().unwrap()).unwrap();
    let out = env
        .command("dconf")
        .arg("compile")
        .arg(paths.system_db("site"))
        .arg(&keyfiles)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let engine = Engine::new(
        Profile {
            sources: vec![
                DbSource::User("user".into()),
                DbSource::System("site".into()),
            ],
        },
        paths,
    )
    .unwrap();
    assert_eq!(
        engine.read("/org/hypertk/test/enabled"),
        Some(Variant::Boolean(false))
    );
    assert_eq!(
        engine.read("/org/hypertk/test/height"),
        Some(Variant::Int32(64))
    );
    assert_eq!(
        engine.read("/org/hypertk/test/name"),
        Some(Variant::String("site".into()))
    );
    assert_eq!(
        engine.read("/org/hypertk/test/tiles"),
        Some(Variant::string_array(&["a", "b"]))
    );
    assert_eq!(
        engine.read("/org/hypertk/test/big"),
        Some(Variant::Int64(-5))
    );
    assert_eq!(engine.list_locks("/"), ["/org/hypertk/test/height"]);
    assert!(!engine.is_writable("/org/hypertk/test/height"));
    assert_eq!(engine.list("/org/hypertk/test/").len(), 5);
}

#[test]
fn changeset_wire_form_is_a_smv() {
    // Hand-computed GVariant normal forms of a{smv}.
    let mut reset = Changeset::new();
    reset.reset("/a/b");
    assert_eq!(
        reset.serialize(),
        [0x2f, 0x61, 0x2f, 0x62, 0x00, 0x00, 0x00, 0x00, 0x05, 0x09]
    );
    let mut set = Changeset::new();
    set.set("/a", Variant::Boolean(true));
    assert_eq!(
        set.serialize(),
        [
            0x2f, 0x61, 0x00, 0, 0, 0, 0, 0, 0x01, 0x00, b'b', 0x00, 0x03, 0x0d
        ]
    );
    for changeset in [reset, set] {
        assert_eq!(
            Changeset::deserialize(&changeset.serialize()),
            Some(changeset)
        );
    }
    let mut mixed = Changeset::new();
    mixed.set("/x/y", Variant::string_array(&["a"]));
    mixed.reset("/x/");
    mixed.set("/x/z", Variant::Double(0.5));
    assert_eq!(
        Changeset::deserialize(&mixed.serialize()),
        Some(mixed.clone())
    );
    let mut db = BTreeMap::new();
    db.insert("/x/old".to_owned(), Variant::Int32(1));
    mixed.apply(&mut db);
    assert_eq!(db.len(), 2);
    // A value under a directory path is invalid.
    let mut bad = Changeset::new();
    bad.set("/dir/", Variant::Int32(1));
    assert_eq!(Changeset::deserialize(&bad.serialize()), None);
}
