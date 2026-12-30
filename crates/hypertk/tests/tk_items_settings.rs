//! HyperTK, no upstream counterpart: a `Setting<bool>` against a private
//! D-Bus (group A's integration test). The bus is a private `dbus-daemon`
//! (from `PATH`; "skipped" without it), the writer is `hypertk-dconf`'s
//! service (the code of `hypertk-dconf-service`, run on a thread), the
//! user database lives in this test's directory under
//! `CARGO_TARGET_TMPDIR`. Checks: the effective value at creation, an
//! external change reaching the prop, a write through the prop.

#![cfg(feature = "dconf")]

use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hypertk::core::testing::ShortTempDir;
use hypertk::core::{EventLoop, Interest, Timer};
use hypertk::dconf::{
    Bus, Change, Client, ClientOptions, CompiledSchemas, DconfPaths, Profile, Settings,
};
use hypertk::gvariant::ToVariant;
use hypertk::reactive::Subscription;
use hypertk::{Prop, Setting};

const SCHEMA: &str = r#"<schemalist>
  <schema id="org.hypertk.TkItemsTest" path="/org/hypertk/tk-items-test/">
    <key name="enabled" type="b">
      <default>false</default>
    </key>
  </schema>
</schemalist>
"#;

/// What `Setting::with_watcher` hands to its watch.
type ChangeHandler = Rc<dyn Fn(&Change)>;

const KEY_PATH: &str = "/org/hypertk/tk-items-test/enabled";

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Kills and reaps the bus on drop.
struct DbusDaemon(Child);

impl Drop for DbusDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The test's directory under the target's temporary directory.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start_bus(runtime: &Path, dir: &Path) -> (DbusDaemon, String) {
    let config = dir.join("session.conf");
    std::fs::write(
        &config,
        format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
            runtime.join("bus").display()
        ),
    )
    .unwrap();
    let mut child = Command::new(which("dbus-daemon").unwrap())
        .arg(format!("--config-file={}", config.display()))
        .arg("--nofork")
        .arg("--print-address=1")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start dbus-daemon");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let address = line.trim().to_owned();
    assert!(!address.is_empty(), "dbus-daemon printed no address");
    (DbusDaemon(child), address)
}

fn client(paths: &DconfPaths, address: &str) -> Rc<Client> {
    Rc::new(
        Client::new(ClientOptions {
            profile: Some(Profile::default_profile()),
            paths: Some(paths.clone()),
            bus: Bus::Address(address.to_owned()),
        })
        .expect("dconf client"),
    )
}

/// Runs the loop until `prop` equals `want` (or 10 s pass).
fn run_until(event_loop: &EventLoop, prop: &Prop<bool>, want: bool) {
    if prop.get() == want {
        return;
    }
    let quit = event_loop.clone();
    let _sub = prop.on_change(move |value| {
        if *value == want {
            quit.quit(0);
        }
    });
    let watchdog_loop = event_loop.clone();
    let watchdog = Timer::new(event_loop, move || watchdog_loop.quit(1)).unwrap();
    watchdog.start(Duration::from_secs(10));
    assert_eq!(event_loop.run().unwrap(), 0, "the prop became {want}");
}

#[test]
fn setting_reads_follows_and_writes_its_key() {
    if which("dbus-daemon").is_none() {
        println!("skipped: dbus-daemon is not installed");
        return;
    }
    let dir = TempDir(
        Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("tk-items-settings-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(dir.0.join("config")).unwrap();
    let runtime = ShortTempDir::new("tkitems").expect("runtime directory");
    let (_bus, address) = start_bus(runtime.path(), &dir.0);
    let paths = DconfPaths {
        config_home: dir.0.join("config"),
        runtime_dir: runtime.path().to_owned(),
        sysconf_dir: dir.0.join("etc"),
        data_dirs: vec![dir.0.join("share")],
    };

    let stop = Arc::new(AtomicBool::new(false));
    let service = {
        let (paths, address, stop) = (paths.clone(), address.clone(), stop.clone());
        std::thread::spawn(move || {
            hypertk::dconf::service::run(
                hypertk::dconf::service::ServiceOptions {
                    paths,
                    bus: Bus::Address(address),
                },
                Some(stop),
            )
        })
    };
    struct StopService(Arc<AtomicBool>);
    impl Drop for StopService {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let stopper = StopService(stop);

    let ours = client(&paths, &address);
    // Wait until the service writes the database: a fresh client reads
    // the probe back from the file.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ours.write("/org/hypertk/probe", Some(true.to_variant()))
            .unwrap();
        let _ = ours.sync();
        let written = client(&paths, &address)
            .read("/org/hypertk/probe")
            .and_then(|v| v.as_bool())
            == Some(true);
        if written {
            break;
        }
        assert!(Instant::now() < deadline, "the dconf service did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Errors of probes sent before the service owned its name (they reach
    // the client with its next dispatch).
    std::thread::sleep(Duration::from_millis(50));
    let _ = ours.dispatch();
    while ours.take_error().is_some() {}

    let file = hypertk::dconf::schema::parse_schema_xml(SCHEMA, "test.gschema.xml").unwrap();
    let compiled =
        CompiledSchemas::from_bytes(hypertk::dconf::schema::compile(&[file]).unwrap()).unwrap();
    let schema = compiled.schema("org.hypertk.TkItemsTest").expect("schema");
    let settings = Rc::new(Settings::new(ours.clone(), schema, None).unwrap());

    let event_loop = EventLoop::new().unwrap();
    let handlers: Rc<RefCell<Vec<ChangeHandler>>> = Rc::default();
    let _registration = {
        let (ours, handlers) = (ours.clone(), handlers.clone());
        event_loop
            .add_fd(ours.clone().fd(), Interest::READABLE, move |_| {
                let changes = ours.dispatch();
                let handlers = handlers.borrow().clone();
                hypertk::batch(|| {
                    for change in &changes {
                        for handler in &handlers {
                            handler(change);
                        }
                    }
                });
            })
            .unwrap()
    };
    let setting: Setting<bool> = {
        let (ours, handlers) = (ours.clone(), handlers.clone());
        Setting::with_watcher(settings.clone(), "enabled", move |dir, handler| {
            ours.watch(dir);
            handlers.borrow_mut().push(handler);
            let ours = ours.clone();
            let dir = dir.to_owned();
            Subscription::new(move || ours.unwatch(&dir))
        })
        .unwrap()
    };
    assert!(setting.is_writable());

    // Read: the schema's default.
    assert!(!setting.get());

    // An external change reaches the prop (and is not written back).
    let other = client(&paths, &address);
    other.write(KEY_PATH, Some(true.to_variant())).unwrap();
    other.sync().unwrap();
    run_until(&event_loop, setting.prop(), true);
    assert_eq!(settings.get("enabled").unwrap().as_bool(), Some(true));

    // A write through the prop reaches the key.
    setting.set(false);
    ours.sync().unwrap();
    let error = ours.take_error();
    assert!(error.is_none(), "{error:?}");
    let fresh = client(&paths, &address);
    assert_eq!(
        fresh.read(KEY_PATH).and_then(|v| v.as_bool()),
        Some(false),
        "the user value is written"
    );

    // A wrong-typed key is an error at creation.
    assert!(
        Setting::<String>::with_watcher(settings.clone(), "enabled", |_, _| Subscription::empty())
            .is_err()
    );
    assert!(
        Setting::<bool>::with_watcher(settings, "missing", |_, _| Subscription::empty()).is_err()
    );

    drop(setting);
    drop(stopper);
    let _ = service.join();
}
