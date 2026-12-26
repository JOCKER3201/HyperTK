// HyperTK, no upstream counterpart.
//
// Compatibility with GLib's and dconf's own tools: our reader on files that
// `glib-compile-schemas` and `dconf compile` write, and our files read by
// `gsettings` (memory backend) and `dconf` (a `file-db` profile). Every tool
// runs with a cleared environment in a temporary directory, so no setting
// or database of the user is touched. A missing tool makes its test print
// "skipped" and pass.

use hypertk_gvariant::{ByteOrder, Variant, VariantType};
use hypertk_gvdb::{GvdbFile, Item, Table, TableBuilder, ValueRef, write_file};
use std::path::{Path, PathBuf};
use std::process::Command;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let p = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("gvdb-compat-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn sub(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tool in the test's `PATH`, if installed.
fn tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// A command with a cleared environment: only `PATH` and a home, config,
/// data and runtime directory inside the test's directory.
fn command(program: &Path, dir: &TempDir) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir.sub("home"))
        .env("XDG_CONFIG_HOME", dir.sub("config"))
        .env("XDG_DATA_HOME", dir.sub("data"))
        .env("XDG_DATA_DIRS", dir.sub("data-dirs"))
        .env("XDG_CACHE_HOME", dir.sub("cache"))
        .env("XDG_RUNTIME_DIR", dir.sub("runtime"))
        .current_dir(&dir.0);
    c
}

fn run(mut c: Command) -> String {
    let out = c.output().expect("run tool");
    assert!(
        out.status.success(),
        "{c:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn order_of(swapped: bool) -> ByteOrder {
    match (ByteOrder::NATIVE, swapped) {
        (o, false) => o,
        (ByteOrder::Little, true) => ByteOrder::Big,
        (ByteOrder::Big, true) => ByteOrder::Little,
    }
}

fn decode(v: ValueRef<'_>) -> Variant {
    let (ty, bytes) = v.split_variant().expect("a v value");
    Variant::from_bytes(
        &VariantType::new(ty).unwrap(),
        bytes,
        order_of(v.byteswapped),
    )
}

fn encode(v: &Variant, swapped: bool) -> Vec<u8> {
    Variant::Variant(Box::new(v.clone())).to_bytes(order_of(swapped))
}

fn text(s: &str) -> Variant {
    Variant::parse(s, None).unwrap_or_else(|e| panic!("{s}: {e}"))
}

#[test]
fn reads_glib_compile_schemas_output() {
    let Some(compiler) = tool("glib-compile-schemas") else {
        println!("skipped: glib-compile-schemas is not installed");
        return;
    };
    let dir = TempDir::new("read-schemas");
    let schemas = dir.sub("schemas");
    std::fs::copy(
        Path::new(FIXTURES).join("org.hypertk.Test.gschema.xml"),
        schemas.join("org.hypertk.Test.gschema.xml"),
    )
    .unwrap();
    let mut c = command(&compiler, &dir);
    c.arg(&schemas);
    run(c);

    let file = GvdbFile::open(&schemas.join("gschemas.compiled")).unwrap();
    assert!(!file.byteswapped() || ByteOrder::NATIVE == ByteOrder::Big);
    let root = file.root();
    let names = root.names();
    assert!(names.contains(&"org.hypertk.Test".to_owned()), "{names:?}");
    assert!(names.contains(&"org.hypertk.Test.Sub".to_owned()));
    let schema = root.table("org.hypertk.Test").unwrap();
    let key = |k: &str| decode(schema.value(k).unwrap_or_else(|| panic!("key {k}")));

    // Each key is a tuple: the default first, then options.
    assert_eq!(key("flag"), text("(true,)"));
    assert_eq!(key("scale"), text("(0.1,)"));
    assert_eq!(key("name"), text("(\"it's\",)"));
    assert_eq!(key("list"), text("(['a', 'b'],)"));
    assert_eq!(key("dict"), text("({'k': <int64 3>},)"));
    assert_eq!(key("optional"), text("(@mi nothing,)"));
    // A range: option 'r' with (min, max).
    assert_eq!(
        key("count"),
        text("(uint32 7, (byte 0x72, (uint32 1, uint32 10)))")
    );
    let Variant::Tuple(mode) = key("mode") else {
        panic!("mode is not a tuple")
    };
    assert_eq!(mode[0], Variant::String("two".into()));
    assert_eq!(
        decode(schema.value(".path").unwrap()),
        Variant::String("/org/hypertk/test/".into())
    );
    assert_eq!(
        decode(schema.value("sub/").unwrap()),
        Variant::String("org.hypertk.Test.Sub".into())
    );
    let sub = root.table("org.hypertk.Test.Sub").unwrap();
    assert_eq!(decode(sub.value("level").unwrap()), text("(byte 0x11,)"));

    // Every item of every table is reachable by its full name.
    walk(&root, 0);
}

fn walk(table: &Table<'_>, depth: usize) {
    assert!(depth < 4);
    for name in table.names() {
        assert!(table.has(&name), "{name}");
        if let Some(t) = table.table(&name) {
            walk(&t, depth + 1);
        } else if let Some(v) = table.value(&name) {
            decode(v);
        } else {
            assert!(table.list(&name).is_some(), "{name}");
        }
    }
}

/// A compiled schema built from scratch the way `glib-compile-schemas`
/// lays it out: a table per schema, keys mapping to `(default, options...)`,
/// `.path`, and child schemas as `name/` keys. `with_lists` adds the empty
/// root list item GLib's tool writes (all items name it as their parent).
fn written_schemas(swapped: bool, with_lists: bool) -> TableBuilder {
    let mut keys: Vec<(&str, Variant)> = vec![
        ("flag", text("(false,)")),
        ("scale", text("(2.5,)")),
        (
            "count",
            text("(uint32 3, (byte 0x72, (uint32 1, uint32 10)))"),
        ),
        ("name", text("('hello ż',)")),
        ("list", text("(['x', 'y', 'z'],)")),
        ("dict", text("({'a': <(1, 'b')>, 'c': <@ms nothing>},)")),
        ("optional", text("(@mi 5,)")),
        ("bytes", text("(b'raw',)")),
        ("big", text("(uint64 18446744073709551615,)")),
        ("pair", text("((int16 -2, objectpath '/o'),)")),
        ("path", text("(objectpath '/a/b',)")),
    ];
    keys.sort_by(|a, b| a.0.cmp(b.0));
    let mut schema = TableBuilder::new();
    let parent = with_lists.then_some("");
    if with_lists {
        schema.insert("", Item::Directory, None);
    }
    for (k, v) in &keys {
        schema.insert(k, Item::Value(encode(v, swapped)), parent);
    }
    // Metadata keys (`.path`, ...) are not children of the list item.
    schema.insert(
        ".path",
        Item::Value(encode(
            &Variant::String("/org/hypertk/written/".into()),
            swapped,
        )),
        None,
    );
    schema.insert(
        "child/",
        Item::Value(encode(
            &Variant::String("org.hypertk.Written.Child".into()),
            swapped,
        )),
        parent,
    );
    let mut child = TableBuilder::new();
    if with_lists {
        child.insert("", Item::Directory, None);
    }
    child.insert(
        "level",
        Item::Value(encode(&text("(byte 0x2a,)"), swapped)),
        parent,
    );
    let mut root = TableBuilder::new();
    if with_lists {
        root.insert("", Item::Directory, None);
    }
    root.insert("org.hypertk.Written", Item::Table(schema), parent);
    root.insert("org.hypertk.Written.Child", Item::Table(child), parent);
    root
}

#[test]
fn gsettings_reads_our_schemas() {
    let Some(gsettings) = tool("gsettings") else {
        println!("skipped: gsettings is not installed");
        return;
    };
    let expected = [
        ("flag", "false"),
        ("scale", "2.5"),
        ("count", "uint32 3"),
        ("name", "'hello ż'"),
        ("list", "['x', 'y', 'z']"),
        ("dict", "{'a': <(1, 'b')>, 'c': <@ms nothing>}"),
        ("optional", "@mi 5"),
        ("bytes", "b'raw'"),
        ("big", "uint64 18446744073709551615"),
        ("pair", "(int16 -2, objectpath '/o')"),
        ("path", "objectpath '/a/b'"),
    ];
    // GLib reads schema values raw on little-endian machines and swaps them
    // on big-endian ones: gschemas.compiled always holds little-endian
    // values (glib-compile-schemas byteswaps on big-endian machines).
    let swapped = ByteOrder::NATIVE == ByteOrder::Big;
    for with_lists in [false, true] {
        let dir = TempDir::new(&format!("gsettings-{with_lists}"));
        let schemas = dir.sub("schemas");
        write_file(
            &schemas.join("gschemas.compiled"),
            &written_schemas(swapped, with_lists),
            swapped,
        )
        .unwrap();
        let gs = |args: &[&str]| {
            let mut c = command(&gsettings, &dir);
            c.env("GSETTINGS_SCHEMA_DIR", &schemas)
                .env("GSETTINGS_BACKEND", "memory")
                .args(args);
            run(c)
        };
        // GLib lists schemas through the root list item "" (as
        // `gvdb_table_list(root, "")`), so only files that have it list.
        let schema_list = gs(&["list-schemas"]);
        assert_eq!(
            schema_list.lines().any(|l| l == "org.hypertk.Written"),
            with_lists,
            "{schema_list}"
        );
        let mut listed: Vec<String> = gs(&["list-keys", "org.hypertk.Written"])
            .lines()
            .map(str::to_owned)
            .collect();
        listed.sort();
        let mut want: Vec<&str> = expected.iter().map(|(k, _)| *k).collect();
        want.sort();
        if !with_lists {
            // Key listing also goes through the "" list item.
            want.clear();
        }
        assert_eq!(listed, want, "swapped={swapped} lists={with_lists}");
        for (key, printed) in expected {
            let out = gs(&["get", "org.hypertk.Written", key]);
            assert_eq!(
                out.trim_end(),
                printed,
                "{key} swapped={swapped} lists={with_lists}"
            );
        }
        assert_eq!(
            gs(&["range", "org.hypertk.Written", "count"]).trim_end(),
            "range u 1 10"
        );
        let children = gs(&["list-children", "org.hypertk.Written"]);
        let children: Vec<&str> = children.split_whitespace().collect();
        if with_lists {
            assert_eq!(
                children,
                [
                    "child",
                    "org.hypertk.Written.Child:/org/hypertk/written/child/"
                ]
            );
        } else {
            assert!(children.is_empty());
        }
        assert_eq!(
            gs(&[
                "get",
                "org.hypertk.Written.Child:/org/hypertk/written/child/",
                "level"
            ])
            .trim_end(),
            "byte 0x2a"
        );
    }
}

#[test]
fn reads_dconf_compile_output() {
    let Some(dconf) = tool("dconf") else {
        println!("skipped: dconf is not installed");
        return;
    };
    let dir = TempDir::new("dconf-compile");
    let keyfiles = dir.sub("keyfiles");
    let entries = [
        ("org/example", "flag", "true"),
        ("org/example", "scale", "0.10000000000000001"),
        ("org/example", "count", "uint32 7"),
        ("org/example", "variant", "<(1, 'x')>"),
        ("org/example", "nothing", "@mi nothing"),
        ("org/example", "bytes", "b'hi'"),
        (
            "org/example",
            "dict",
            "{'k': <int64 -3>, 'l': <[1.5, 2.0]>}",
        ),
        ("org/other/deep", "name", "\"it's\""),
        ("org/other/deep", "strv", "['a', 'b']"),
        // Values as GLib prints them (`dconf read` of these keys gives the
        // same text back): our reading and printing must match it.
        ("print", "a", "@a{sv} {}"),
        ("print", "b", "@ay []"),
        ("print", "c", "[byte 0x01, 0x02]"),
        ("print", "d", "@mmi just nothing"),
        ("print", "e", "(uint32 1,)"),
        ("print", "f", "'a\\u0001b\\tc\\u00adz\\u200bq'"),
        ("print", "g", "b'ax01\\377'"),
        ("print", "h", "@mi 5"),
        ("print", "i", "1.0000000000000001e+300"),
        ("print", "j", "[@mi nothing, 5]"),
        ("print", "k", "{uint32 1: <2>}"),
        ("print", "l", "<@mv <1>>"),
        ("print", "m", "[(uint32 1, 'a'), (2, 'b')]"),
        ("print", "n", "objectpath '/'"),
        ("print", "o", "-0.0"),
        ("print", "p", "{1, 'a'}"),
        ("print", "q", "@mas []"),
        ("print", "r", "b\"it's\""),
        ("print", "s", "1.0000000000000001e-05"),
    ];
    let mut keyfile = String::new();
    let mut group = "";
    for (g, k, v) in entries {
        if g != group {
            keyfile.push_str(&format!("[{g}]\n"));
            group = g;
        }
        keyfile.push_str(&format!("{k}={v}\n"));
    }
    std::fs::write(keyfiles.join("00-test"), keyfile).unwrap();
    let db = dir.0.join("db");
    let mut c = command(&dconf, &dir);
    c.arg("compile").arg(&db).arg(&keyfiles);
    run(c);

    let file = GvdbFile::open(&db).unwrap();
    let root = file.root();
    for (g, k, v) in entries {
        let key = format!("/{g}/{k}");
        let value = decode(root.value(&key).unwrap());
        assert_eq!(value, text(v), "{key}");
        if g == "print" {
            assert_eq!(value.print(true), v, "{key}");
        }
    }
    let mut top = root.list("/").unwrap();
    top.sort();
    assert_eq!(top, ["org/", "print/"]);
    let mut org = root.list("/org/").unwrap();
    org.sort();
    assert_eq!(org, ["example/", "other/"]);
    assert_eq!(root.list("/org/other/").unwrap(), ["deep/"]);
    walk(&root, 0);
}

#[test]
fn dconf_reads_our_database() {
    let Some(dconf) = tool("dconf") else {
        println!("skipped: dconf is not installed");
        return;
    };
    let values = [
        ("/org/example/flag", "true"),
        ("/org/example/count", "uint32 7"),
        ("/org/example/scale", "0.10000000000000001"),
        ("/org/example/variant", "<(1, 'x')>"),
        ("/org/example/nothing", "@mi nothing"),
        ("/org/example/bytes", "b'hi'"),
        ("/org/example/dict", "{'k': <int64 -3>, 'l': <[1.5, 2.0]>}"),
        (
            "/org/example/tuple",
            "(byte 0x01, int16 -2, uint16 3, handle 4, int64 5, uint64 6)",
        ),
        ("/org/other/deep/name", "\"it's\""),
        ("/org/other/deep/strv", "['a', 'b']"),
        ("/org/other/deep/empty", "@as []"),
        ("/org/other/deep/ao", "[objectpath '/a', '/b']"),
        ("/top", "'value'"),
    ];
    for swapped in [false, true] {
        let dir = TempDir::new(&format!("dconf-read-{swapped}"));
        let mut root = TableBuilder::new();
        for (k, v) in values {
            root.insert_path(k, encode(&text(v), swapped));
        }
        let db = dir.0.join("db");
        write_file(&db, &root, swapped).unwrap();
        let profile = dir.0.join("profile");
        std::fs::write(&profile, format!("file-db:{}\n", db.display())).unwrap();
        let dc = |args: &[&str]| {
            let mut c = command(&dconf, &dir);
            c.env("DCONF_PROFILE", &profile).args(args);
            run(c)
        };
        for (k, v) in values {
            assert_eq!(dc(&["read", k]).trim_end(), v, "{k} swapped={swapped}");
        }
        assert_eq!(dc(&["list", "/"]), "org/\ntop\n");
        assert_eq!(dc(&["list", "/org/"]), "example/\nother/\n");
        let dump = dc(&["dump", "/org/other/"]);
        assert_eq!(
            dump,
            "[deep]\nao=[objectpath '/a', '/b']\nempty=@as []\nname=\"it's\"\nstrv=['a', 'b']\n"
        );
    }
}
