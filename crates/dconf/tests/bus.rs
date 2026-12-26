//! HyperTK, no upstream counterpart: our client and writer service on a
//! private bus, against each other and against GLib's `dconf` and
//! `gsettings` (both directions).

mod common;

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{Env, wait_for_changes};
use hypertk_dconf::migrate::{MigrationSources, OldSetting, migrate};
use hypertk_dconf::schema::compile_dir;
use hypertk_dconf::service::{self, ServiceOptions};
use hypertk_dconf::{
    Bus, Changeset, CompiledSchemas, DbSource, Profile, Settings, SettingsError, Variant,
    WRITER_BUS_NAME, WRITER_INTERFACE,
};
use hypertk_gvariant::VariantType;

const TIMEOUT: Duration = Duration::from_secs(10);

fn install_schemas(env: &Env) -> CompiledSchemas {
    let bytes =
        compile_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schemas")).unwrap();
    std::fs::write(env.schema_dir.join("gschemas.compiled"), &bytes).unwrap();
    CompiledSchemas::from_bytes(bytes).unwrap()
}

#[test]
fn own_writes_are_visible_at_once_and_confirmed() {
    let Some(env) = Env::with_service("own") else {
        return;
    };
    let client = env.client();
    client.watch("/org/hypertk/");
    client
        .write("/org/hypertk/test/height", Some(Variant::Int32(64)))
        .unwrap();
    // The overlay answers before the service does.
    assert_eq!(
        client.read("/org/hypertk/test/height"),
        Some(Variant::Int32(64))
    );
    let changes = wait_for_changes(&client, TIMEOUT, |c| !c.is_empty());
    assert_eq!(changes.len(), 1);
    assert!(changes[0].own);
    assert_eq!(changes[0].full_paths(), ["/org/hypertk/test/height"]);
    assert!(changes[0].tag.contains(':'));
    // Now it comes from the database the service wrote.
    assert_eq!(
        client.read("/org/hypertk/test/height"),
        Some(Variant::Int32(64))
    );
    assert!(env.config_home.join("dconf/user").is_file());

    let mut changeset = Changeset::new();
    changeset.set("/org/hypertk/test/a", Variant::Boolean(true));
    changeset.set("/org/hypertk/test/b", Variant::String("x".into()));
    client.change(changeset).unwrap();
    client.sync().unwrap();
    let changes = wait_for_changes(&client, TIMEOUT, |c| !c.is_empty());
    assert_eq!(changes[0].prefix, "/org/hypertk/test/");
    assert_eq!(changes[0].paths, ["a", "b"]);
    assert_eq!(client.list("/org/hypertk/test/"), ["a", "b", "height"]);

    client.write("/org/hypertk/test/", None).unwrap();
    assert_eq!(client.read("/org/hypertk/test/a"), None);
    wait_for_changes(&client, TIMEOUT, |c| !c.is_empty());
    assert_eq!(client.read("/org/hypertk/test/height"), None);
    assert!(client.take_error().is_none());
    assert!(client.write("not/a/key", Some(Variant::Int32(1))).is_err());
}

#[test]
fn two_clients_see_each_others_changes() {
    let Some(env) = Env::with_service("two") else {
        return;
    };
    let writer = env.client();
    let reader = env.client();
    reader.watch("/");
    writer.write("/x/y", Some(Variant::Uint64(5))).unwrap();
    let changes = wait_for_changes(&reader, TIMEOUT, |c| !c.is_empty());
    assert!(!changes[0].own);
    assert_eq!(changes[0].full_paths(), ["/x/y"]);
    assert_eq!(reader.read("/x/y"), Some(Variant::Uint64(5)));
    // Unwatched paths are not reported.
    reader.unwatch("/");
    reader.watch("/other/");
    writer.write("/x/z", Some(Variant::Uint64(6))).unwrap();
    writer.sync().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(reader.dispatch().is_empty());
    assert_eq!(reader.read("/x/z"), Some(Variant::Uint64(6)));
}

#[test]
fn locked_keys_are_not_writable() {
    let Some(env) = Env::with_service("locks") else {
        return;
    };
    let paths = env.paths();
    let mut table = hypertk_gvdb::TableBuilder::new();
    let mut locks = hypertk_gvdb::TableBuilder::new();
    let empty = Variant::Variant(Box::new(Variant::String(String::new())))
        .to_bytes(hypertk_gvariant::ByteOrder::NATIVE);
    locks.insert(
        "/org/hypertk/test/height",
        hypertk_gvdb::Item::Value(empty),
        None,
    );
    table.insert_path(
        "/org/hypertk/test/height",
        Variant::Variant(Box::new(Variant::Int32(20)))
            .to_bytes(hypertk_gvariant::ByteOrder::NATIVE),
    );
    table.insert(".locks", hypertk_gvdb::Item::Table(locks), None);
    std::fs::create_dir_all(paths.system_db("site").parent().unwrap()).unwrap();
    hypertk_gvdb::write_file(&paths.system_db("site"), &table, false).unwrap();
    let client = env.client_with(Profile {
        sources: vec![
            DbSource::User("user".into()),
            DbSource::System("site".into()),
        ],
    });
    assert!(!client.is_writable("/org/hypertk/test/height"));
    assert!(client.is_writable("/org/hypertk/test/name"));
    let error = client
        .write("/org/hypertk/test/height", Some(Variant::Int32(1)))
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(
        client.read("/org/hypertk/test/height"),
        Some(Variant::Int32(20))
    );

    let schemas = install_schemas(&env);
    let settings = Settings::new(
        Rc::new(client),
        schemas.schema("org.hypertk.test").unwrap(),
        None,
    )
    .unwrap();
    // 20 is in range 16..128, so the locked system value is effective.
    assert_eq!(settings.get_i32("height").unwrap(), 20);
    assert_eq!(
        settings.default_value("height").unwrap(),
        Variant::Int32(20)
    );
    assert!(matches!(
        settings.set("height", Variant::Int32(32)),
        Err(SettingsError::NotWritable(_))
    ));
}

#[test]
fn settings_enforce_types_ranges_and_choices() {
    let Some(env) = Env::with_service("settings") else {
        return;
    };
    let schemas = install_schemas(&env);
    let client = Rc::new(env.client());
    let settings = Settings::new(
        client.clone(),
        schemas.schema("org.hypertk.test").unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(settings.path(), "/org/hypertk/test/");
    assert_eq!(settings.get_i32("height").unwrap(), 48);
    assert!(settings.get_bool("enabled").unwrap());
    assert_eq!(settings.get_u32("count").unwrap(), 3);
    assert_eq!(settings.get_f64("opacity").unwrap(), 0.75);
    assert_eq!(settings.get_string("position").unwrap(), "bottom");
    assert_eq!(settings.get_enum("position").unwrap(), 1);
    assert_eq!(settings.get_strv("features").unwrap(), ["blur", "rounded"]);
    assert_eq!(settings.user_value("height").unwrap(), None);
    assert!(matches!(
        settings.set("height", Variant::Int32(500)),
        Err(SettingsError::Invalid(_))
    ));
    assert!(matches!(
        settings.set("height", Variant::Uint32(50)),
        Err(SettingsError::Invalid(_))
    ));
    assert!(matches!(
        settings.set("mode", Variant::String("purple".into())),
        Err(SettingsError::Invalid(_))
    ));
    assert!(matches!(
        settings.set("nope", Variant::Int32(1)),
        Err(SettingsError::NoKey(_))
    ));
    settings.set("height", Variant::Int32(100)).unwrap();
    settings
        .set("position", Variant::String("right".into()))
        .unwrap();
    assert_eq!(settings.get_i32("height").unwrap(), 100);
    assert_eq!(settings.get_enum("position").unwrap(), 7);
    assert_eq!(
        settings.user_value("height").unwrap(),
        Some(Variant::Int32(100))
    );
    // A stored value of the wrong type reads as the default.
    client
        .write(
            "/org/hypertk/test/count",
            Some(Variant::String("bad".into())),
        )
        .unwrap();
    assert_eq!(settings.get_u32("count").unwrap(), 3);
    settings.reset("height").unwrap();
    assert_eq!(settings.get_i32("height").unwrap(), 48);
    assert_eq!(
        settings.key_for_path("/org/hypertk/test/height"),
        Some("height")
    );
    assert_eq!(settings.key_for_path("/org/hypertk/test/panel/size"), None);
    assert!(settings.range_check("opacity", &Variant::Double(1.0)));
    assert!(!settings.range_check("opacity", &Variant::Double(1.5)));
    let relocatable = schemas.schema("org.hypertk.test.item").unwrap();
    assert!(matches!(
        Settings::new(client.clone(), relocatable.clone(), None),
        Err(SettingsError::Path(_))
    ));
    let item = Settings::new(
        client.clone(),
        relocatable,
        Some("/org/hypertk/test/items:/a/"),
    )
    .unwrap();
    assert_eq!(item.get_string("label").unwrap(), "");
    client.sync().unwrap();
}

#[test]
fn glib_reads_what_we_write() {
    if !common::have(&["dconf", "gsettings"]) {
        return;
    }
    let Some(env) = Env::with_service("glibread") else {
        return;
    };
    install_schemas(&env);
    let client = env.client();
    let mut changeset = Changeset::new();
    changeset.set("/org/hypertk/test/height", Variant::Int32(64));
    changeset.set("/org/hypertk/test/enabled", Variant::Boolean(false));
    changeset.set("/org/hypertk/test/name", Variant::String("it's".into()));
    changeset.set(
        "/org/hypertk/test/tiles",
        Variant::string_array(&["a", "b"]),
    );
    changeset.set("/org/hypertk/test/opacity", Variant::Double(0.5));
    changeset.set("/org/hypertk/test/big", Variant::Int64(-7));
    changeset.set("/org/hypertk/test/position", Variant::String("left".into()));
    changeset.set(
        "/org/hypertk/test/pairs",
        Variant::parse(
            "{'x': 2, 'y': 3}",
            Some(&VariantType::new("a{si}").unwrap()),
        )
        .unwrap(),
    );
    changeset.set(
        "/other/tuple",
        Variant::Tuple(vec![Variant::Uint32(1), Variant::Byte(2)]),
    );
    client.change(changeset).unwrap();
    client.sync().unwrap();

    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/height"]),
        "64\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/enabled"]),
        "false\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/name"]),
        "\"it's\"\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/tiles"]),
        "['a', 'b']\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/opacity"]),
        "0.5\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/big"]),
        "int64 -7\n"
    );
    assert_eq!(
        env.run("dconf", &["read", "/other/tuple"]),
        "(uint32 1, byte 0x02)\n"
    );
    assert_eq!(env.run("dconf", &["list", "/"]), "org/\nother/\n");
    assert_eq!(
        env.run("gsettings", &["get", "org.hypertk.test", "height"]),
        "64\n"
    );
    assert_eq!(
        env.run("gsettings", &["get", "org.hypertk.test", "position"]),
        "'left'\n"
    );
    assert_eq!(
        env.run("gsettings", &["get", "org.hypertk.test", "pairs"]),
        "{'x': 2, 'y': 3}\n"
    );
    // A later write replaces the database; GLib's next process sees it.
    client
        .write("/org/hypertk/test/height", Some(Variant::Int32(65)))
        .unwrap();
    client.sync().unwrap();
    assert_eq!(
        env.run("dconf", &["read", "/org/hypertk/test/height"]),
        "65\n"
    );
}

#[test]
fn glib_writes_through_our_service_and_we_are_notified() {
    if !common::have(&["dconf", "gsettings"]) {
        return;
    }
    let Some(env) = Env::with_service("glibwrite") else {
        return;
    };
    let schemas = install_schemas(&env);
    let client = Rc::new(env.client());
    client.watch("/org/hypertk/");
    env.run("dconf", &["write", "/org/hypertk/test/height", "99"]);
    let changes = wait_for_changes(&client, TIMEOUT, |c| !c.is_empty());
    assert!(!changes[0].own);
    assert_eq!(changes[0].full_paths(), ["/org/hypertk/test/height"]);
    assert_eq!(
        client.read("/org/hypertk/test/height"),
        Some(Variant::Int32(99))
    );

    env.run(
        "gsettings",
        &["set", "org.hypertk.test", "tiles", "['wifi']"],
    );
    wait_for_changes(&client, TIMEOUT, |c| {
        c.iter().any(|c| {
            c.full_paths()
                .contains(&"/org/hypertk/test/tiles".to_owned())
        })
    });
    assert_eq!(
        client.read("/org/hypertk/test/tiles"),
        Some(Variant::string_array(&["wifi"]))
    );
    env.run(
        "gsettings",
        &["set", "org.hypertk.test", "position", "left"],
    );
    env.run(
        "gsettings",
        &["set", "org.hypertk.test", "features", "['shadow']"],
    );
    wait_for_changes(&client, TIMEOUT, |c| {
        c.iter().any(|c| {
            c.full_paths()
                .contains(&"/org/hypertk/test/features".to_owned())
        })
    });
    let settings = Settings::new(
        client.clone(),
        schemas.schema("org.hypertk.test").unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(settings.get_enum("position").unwrap(), 2);
    assert_eq!(settings.get_strv("features").unwrap(), ["shadow"]);

    env.run("dconf", &["reset", "-f", "/org/hypertk/"]);
    let changes = wait_for_changes(&client, TIMEOUT, |c| {
        c.iter().any(|c| c.prefix == "/org/hypertk/")
    });
    assert!(changes.iter().all(|c| !c.own));
    assert_eq!(client.read("/org/hypertk/test/height"), None);
    assert_eq!(settings.get_i32("height").unwrap(), 48);
}

#[test]
fn dconf_watch_sees_our_writes() {
    if !common::have(&["dconf"]) {
        return;
    }
    let Some(env) = Env::with_service("watch") else {
        return;
    };
    let mut watch = common::ChildGuard(
        env.command("dconf")
            .args(["watch", "/"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = watch.0.stdout.take().unwrap();
    let (lines, received) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let client = env.client();
    // dconf watch subscribes asynchronously: write until it reports.
    let deadline = Instant::now() + TIMEOUT;
    let mut seen = Vec::new();
    let mut n = 0;
    while !seen.iter().any(|l: &String| l == "/org/hypertk/test/name") {
        assert!(Instant::now() < deadline, "dconf watch printed {seen:?}");
        n += 1;
        client
            .write(
                "/org/hypertk/test/name",
                Some(Variant::String(format!("x{n}"))),
            )
            .unwrap();
        client.sync().unwrap();
        while let Ok(line) = received.recv_timeout(Duration::from_millis(200)) {
            seen.push(line);
        }
    }
    let at = seen
        .iter()
        .position(|l| l == "/org/hypertk/test/name")
        .unwrap();
    assert!(seen[at + 1].trim().starts_with("'x"), "{seen:?}");
}

#[test]
fn service_api_init_change_and_errors() {
    let Some(env) = Env::with_service("api") else {
        return;
    };
    let connection = zbus::blocking::connection::Builder::address(env.address.as_str())
        .unwrap()
        .build()
        .unwrap();
    let path = "/ca/desrt/dconf/Writer/other";
    connection
        .call_method(
            Some(WRITER_BUS_NAME),
            path,
            Some(WRITER_INTERFACE),
            "Init",
            &(),
        )
        .unwrap();
    assert!(env.config_home.join("dconf/other").is_file());
    let mut changeset = Changeset::new();
    changeset.set("/k", Variant::Int32(1));
    let reply = connection
        .call_method(
            Some(WRITER_BUS_NAME),
            path,
            Some(WRITER_INTERFACE),
            "Change",
            &changeset.serialize(),
        )
        .unwrap();
    let tag: String = reply.body().deserialize().unwrap();
    assert!(tag.starts_with(':') && tag.ends_with(":1"), "{tag}");
    let bad = connection.call_method(
        Some(WRITER_BUS_NAME),
        path,
        Some(WRITER_INTERFACE),
        "Change",
        &vec![0xffu8; 7],
    );
    assert!(bad.is_err());
    let unknown = connection.call_method(
        Some(WRITER_BUS_NAME),
        path,
        Some(WRITER_INTERFACE),
        "Nope",
        &(),
    );
    assert!(unknown.is_err());
    let xml = connection
        .call_method(
            Some(WRITER_BUS_NAME),
            path,
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .unwrap();
    let xml: String = xml.body().deserialize().unwrap();
    assert!(xml.contains("ca.desrt.dconf.Writer"));
    // The database the service wrote has the value.
    let engine = hypertk_dconf::Engine::new(
        Profile {
            sources: vec![DbSource::User("other".into())],
        },
        env.paths(),
    )
    .unwrap();
    assert_eq!(engine.read("/k"), Some(Variant::Int32(1)));
}

#[test]
fn run_stops_on_the_flag_and_refuses_an_owned_name() {
    let Some(env) = Env::with_service("run") else {
        return;
    };
    // Our service already owns the name: a second one must fail.
    let second = service::run(
        ServiceOptions {
            paths: env.paths(),
            bus: Bus::Address(env.address.clone()),
        },
        None,
    );
    assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
    let mut env = env;
    env.stop_service();
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let stop = stop.clone();
        let options = ServiceOptions {
            paths: env.paths(),
            bus: Bus::Address(env.address.clone()),
        };
        std::thread::spawn(move || service::run(options, Some(stop)))
    };
    let client = env.client();
    let deadline = Instant::now() + TIMEOUT;
    // The in-process service may take a moment to own the name.
    loop {
        client
            .write("/run/k", Some(Variant::Boolean(true)))
            .unwrap();
        client.sync().unwrap();
        client.dispatch();
        if client.take_error().is_none() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, Ordering::SeqCst);
    let started = Instant::now();
    while !thread.is_finished() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "run did not stop"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    thread.join().unwrap().unwrap();
}

#[test]
fn migration_runs_once() {
    let Some(env) = Env::with_service("migrate") else {
        return;
    };
    let shell_dir = env.config_home.join("hyperde/hyper-shell");
    std::fs::create_dir_all(&shell_dir).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/settings.json"),
        shell_dir.join("settings.json"),
    )
    .unwrap();
    std::fs::create_dir_all(env.config_home.join("hyperde/hyprland/hyperde")).unwrap();
    std::fs::write(
        env.config_home
            .join("hyperde/hyprland/hyperde/workspaces.lua"),
        "return {}\n",
    )
    .unwrap();
    let sources = MigrationSources::locate(&env.config_home, None);
    assert_eq!(sources.settings_json, Some(shell_dir.join("settings.json")));
    assert_eq!(sources.hyperde_dir, Some(env.config_home.join("hyperde")));
    let explicit = MigrationSources::locate(&env.config_home, Some(&env.tmp.0));
    assert_eq!(explicit.settings_json, None);

    let map = |setting: &OldSetting<'_>| -> Vec<(String, Variant)> {
        match setting {
            OldSetting::Json {
                path: "bar.height",
                value,
            } => vec![(
                "/org/hyperde/shell/bar/height".into(),
                Variant::Int32(value.as_i64().unwrap() as i32),
            )],
            OldSetting::Json {
                path: "dock.pinnedApps",
                value,
            } => vec![(
                "/org/hyperde/shell/dock/pinned".into(),
                Variant::string_array(
                    &value
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap())
                        .collect::<Vec<_>>(),
                ),
            )],
            OldSetting::File { path, content } if path.ends_with("workspaces.lua") => vec![(
                "/org/hyperde/hyprland/workspaces-lua".into(),
                Variant::String(String::from_utf8_lossy(content).into_owned()),
            )],
            _ => Vec::new(),
        }
    };
    let client = env.client();
    let marker = "/org/hyperde/migrated";
    let report = migrate(&client, &sources, marker, &map).unwrap();
    assert!(!report.already_done);
    assert_eq!(
        report.written,
        [
            "/org/hyperde/hyprland/workspaces-lua",
            "/org/hyperde/shell/bar/height",
            "/org/hyperde/shell/dock/pinned",
        ]
    );
    assert_eq!(report.skipped, ["bar.autoHide", "theme", "unknownSetting"]);
    assert_eq!(client.read(marker), Some(Variant::Boolean(true)));
    assert_eq!(
        client.read("/org/hyperde/shell/bar/height"),
        Some(Variant::Int32(48))
    );
    let again = migrate(&client, &sources, marker, &map).unwrap();
    assert!(again.already_done);
    // The old files stay.
    assert!(shell_dir.join("settings.json").is_file());
}
