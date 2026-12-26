//! HyperTK, no upstream counterpart: schema parsing and compilation,
//! compared with GLib's `glib-compile-schemas` through our reader.

mod common;

use std::path::{Path, PathBuf};

use common::{Env, TempDir};
use hypertk_dconf::schema::{SchemaFile, apply_override, compile, compile_dir, parse_schema_xml};
use hypertk_dconf::{CompiledSchemas, SchemaSource, Variant};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schemas")
}

fn fixture_text() -> String {
    std::fs::read_to_string(fixtures().join("org.hypertk.test.gschema.xml")).unwrap()
}

#[test]
fn parses_the_fixture() {
    let file = parse_schema_xml(&fixture_text(), "fixture").unwrap();
    assert_eq!(file.enums.len(), 2);
    let main = file
        .schemas
        .iter()
        .find(|s| s.id == "org.hypertk.test")
        .unwrap();
    assert_eq!(main.path.as_deref(), Some("/org/hypertk/test/"));
    assert_eq!(main.gettext_domain.as_deref(), Some("hypertk-test"));
    assert_eq!(
        main.children,
        [("panel".to_owned(), "org.hypertk.test.panel".to_owned())]
    );
    let height = main.keys.iter().find(|k| k.name == "height").unwrap();
    assert_eq!(height.default, Variant::Int32(48));
    assert_eq!(
        height.range,
        Some((Variant::Int32(16), Variant::Int32(128)))
    );
    let position = main.keys.iter().find(|k| k.name == "position").unwrap();
    assert_eq!(position.value_type.as_str(), "s");
    assert_eq!(position.choices, ["top", "bottom", "left", "right"]);
    assert_eq!(position.enum_values[3], ("right".to_owned(), 7));
    assert_eq!(position.aliases, [("up".to_owned(), "top".to_owned())]);
    let name = main.keys.iter().find(|k| k.name == "name").unwrap();
    assert_eq!(name.l10n, Some(('m', "'hello'".to_owned())));
    let enabled = main.keys.iter().find(|k| k.name == "enabled").unwrap();
    assert_eq!(enabled.summary.as_deref(), Some("Enabled"));
    let extended = file
        .schemas
        .iter()
        .find(|s| s.id == "org.hypertk.test.extended")
        .unwrap();
    let label = extended.keys.iter().find(|k| k.name == "label").unwrap();
    assert_eq!(label.default, Variant::String("extended".into()));
    assert_eq!(extended.keys.len(), 2);
}

#[test]
fn rejects_invalid_schemas() {
    let cases = [
        (
            "<schemalist><schema id='a' path='/a/'><key name='k' type='i'><default>x</default></key></schema></schemalist>",
            "unparsable default",
        ),
        (
            "<schemalist><schema id='a' path='/a/'><key name='K' type='i'><default>1</default></key></schema></schemalist>",
            "bad key name",
        ),
        (
            "<schemalist><schema id='a' path='/a/'><key name='k' type='i'><range min='5' max='9'/><default>1</default></key></schema></schemalist>",
            "default out of range",
        ),
        (
            "<schemalist><schema id='a' path='/a/'><key name='k' type='s'><choices><choice value='x'/></choices><default>'y'</default></key></schema></schemalist>",
            "default not a choice",
        ),
        (
            "<schemalist><schema id='a' path='a'><key name='k' type='b'><default>true</default></key></schema></schemalist>",
            "bad path",
        ),
        (
            "<schemalist><schema id='a' path='/a/'><key name='k' type='b'/></schema></schemalist>",
            "no default",
        ),
        (
            "<schemalist><schema id='a' path='/a/'><key name='k' type='b'><default l10n='messages'>true</default></key></schema></schemalist>",
            "l10n without domain",
        ),
        (
            "<schemalist><enum id='e'><value nick='a' value='1'/></enum></schemalist>",
            "short nick",
        ),
    ];
    for (text, what) in cases {
        assert!(parse_schema_xml(text, "case").is_err(), "accepted: {what}");
    }
}

#[test]
fn overrides_apply_and_are_checked() {
    let mut files: Vec<SchemaFile> = vec![parse_schema_xml(&fixture_text(), "fixture").unwrap()];
    apply_override(
        &mut files,
        "# vendor\n[org.hypertk.test]\nheight=100\nposition='left'\nname[de]='hallo'\n",
        "vendor.gschema.override",
    )
    .unwrap();
    let compiled = CompiledSchemas::from_bytes(compile(&files).unwrap()).unwrap();
    let schema = compiled.schema("org.hypertk.test").unwrap();
    assert_eq!(schema.key("height").unwrap().default, Variant::Int32(100));
    assert_eq!(
        schema.key("position").unwrap().default,
        Variant::String("left".into())
    );
    assert!(apply_override(&mut files, "[org.hypertk.test]\nheight=1000\n", "bad").is_err());
    assert!(apply_override(&mut files, "[org.hypertk.test]\nnope=1\n", "bad").is_err());
}

#[test]
fn compiled_output_matches_glib_compile_schemas() {
    if !common::have(&["glib-compile-schemas"]) {
        return;
    }
    let tmp = TempDir::new("glibschemas");
    std::fs::copy(
        fixtures().join("org.hypertk.test.gschema.xml"),
        tmp.0.join("org.hypertk.test.gschema.xml"),
    )
    .unwrap();
    let out = std::process::Command::new(common::which("glib-compile-schemas").unwrap())
        .arg("--strict")
        .arg(&tmp.0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let glib = CompiledSchemas::open(&tmp.0.join("gschemas.compiled")).unwrap();
    let ours = CompiledSchemas::from_bytes(compile_dir(&fixtures()).unwrap()).unwrap();
    assert_eq!(ours.list(), glib.list());
    assert_eq!(ours.list().len(), 5);
    for id in glib.list() {
        assert_eq!(ours.schema(&id), glib.schema(&id), "schema {id}");
    }
    let main = glib.schema("org.hypertk.test").unwrap();
    assert_eq!(main.gettext_domain.as_deref(), Some("hypertk-test"));
    assert_eq!(
        main.key("mode").unwrap().aliases,
        [("default".to_owned(), "auto".to_owned())]
    );
    assert_eq!(main.key("features").unwrap().enum_values.len(), 3);
}

#[test]
fn gsettings_reads_our_compiled_schemas() {
    if !common::have(&["gsettings"]) {
        return;
    }
    let env = Env::files("gsschemas");
    std::fs::write(
        env.schema_dir.join("gschemas.compiled"),
        compile_dir(&fixtures()).unwrap(),
    )
    .unwrap();
    let mut command = env.command("gsettings");
    // No bus here: the memory backend reads the defaults only.
    command.env("GSETTINGS_BACKEND", "memory");
    let list = command.arg("list-schemas").output().unwrap();
    let list = String::from_utf8(list.stdout).unwrap();
    for id in [
        "org.hypertk.test",
        "org.hypertk.test.panel",
        "org.hypertk.test.extended",
    ] {
        assert!(list.lines().any(|l| l == id), "{id} missing from {list:?}");
    }
    let get = |args: &[&str]| {
        let out = env
            .command("gsettings")
            .env("GSETTINGS_BACKEND", "memory")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(get(&["get", "org.hypertk.test", "height"]), "48\n");
    assert_eq!(get(&["get", "org.hypertk.test", "position"]), "'bottom'\n");
    assert_eq!(
        get(&["get", "org.hypertk.test", "features"]),
        "['blur', 'rounded']\n"
    );
    assert_eq!(get(&["get", "org.hypertk.test", "opacity"]), "0.75\n");
    assert_eq!(
        get(&["get", "org.hypertk.test.extended", "label"]),
        "'extended'\n"
    );
    assert_eq!(
        get(&["range", "org.hypertk.test", "height"]),
        "range i 16 128\n"
    );
    assert_eq!(
        get(&["range", "org.hypertk.test", "position"]),
        "enum\n'top'\n'bottom'\n'left'\n'right'\n"
    );
    assert_eq!(
        get(&["range", "org.hypertk.test", "mode"]),
        "enum\n'auto'\n'light'\n'dark'\n"
    );
    assert_eq!(
        get(&["list-children", "org.hypertk.test"]),
        "panel   org.hypertk.test.panel\n"
    );
    assert_eq!(
        get(&[
            "get",
            "org.hypertk.test.item:/org/hypertk/test/items:/one/",
            "label"
        ]),
        "''\n"
    );
    let source = SchemaSource::from_dirs(vec![env.schema_dir.clone()]);
    assert!(source.lookup("org.hypertk.test").is_some());
    assert_eq!(source.list().len(), 5);
}
