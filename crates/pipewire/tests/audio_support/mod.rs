//! HyperTK, no upstream counterpart: a private PipeWire daemon for the
//! audio model's tests (`docs/api/hypertk-pipewire.md` section 7), and the
//! system's own tools (`pw-dump`, `pw-metadata`, `pw-link`) run against it
//! as the independent reader.
//!
//! The daemon is the installed `pipewire` binary, found in `PATH` (missing:
//! the tests print "skipped" and pass), started with a cleared environment
//! and only `PATH`, `XDG_RUNTIME_DIR` and `PIPEWIRE_RUNTIME_DIR` (a short
//! private directory) and `PIPEWIRE_CONFIG_DIR` (under the target's
//! temporary directory, holding the configuration written here); no device
//! monitors and no session manager. It is stopped by its PID.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_core::testing::ShortTempDir;
use hypertk_pipewire::ConnectOptions;

/// The objects every test daemon has (the configuration verified in the
/// contract phase).
pub const BASE_OBJECTS: &str = r#"
    { factory = metadata args = { metadata.name = default } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-sink" node.description = "Test Sink" media.class = "Audio/Sink" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-source" node.description = "Test Source" media.class = "Audio/Source" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = true position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-recorder" media.class = "Stream/Input/Audio" application.name = "Recorder" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
"#;

/// A recording stream marked as a peak meter (`stream.monitor = true`).
pub const METER_OBJECT: &str = r#"
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-meter" media.class = "Stream/Input/Audio" application.name = "Meter" stream.monitor = true audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
"#;

/// A sink made by `module-filter-chain`, as virtual surround tools make them:
/// its node enumerates two `Props` objects, its adapter's (with
/// `channelVolumes`) and its graph's controls (only `params`). The module
/// exports its streams through `module-client-node`.
pub const FILTER_CHAIN_MODULES: &str = r#"
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-filter-chain args = {
        node.description = "Test Filter"
        filter.graph = { nodes = [ { type = builtin name = mix label = mixer control = { "Gain 1" = 0.5 } } ] }
        audio.position = [ FL FR ]
        capture.props = { node.name = "test-filter" media.class = "Audio/Sink" }
        playback.props = { node.name = "test-filter-output" node.passive = true }
    } }
"#;

const CONFIG_HEAD: &str = r#"
context.properties = {
    core.daemon = true
    core.name = pipewire-0
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
"#;

const BASE_MODULES: &str = r#"
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access args = { access.socket = { pipewire-0 = "unrestricted", pipewire-0-manager = "unrestricted" } } }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
"#;

/// How long a tool may run before it is killed.
const TOOL_TIMEOUT: Duration = Duration::from_secs(10);

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// The executable `name` in `PATH`.
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn search_path() -> OsString {
    std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"))
}

/// A running private daemon.
pub struct Daemon {
    runtime: ShortTempDir,
    config_dir: PathBuf,
    child: Option<Child>,
}

impl Daemon {
    /// Starts a daemon with `objects` as its `context.objects`; `None` (and
    /// "skipped" printed) when `pipewire` or one of the tools is not
    /// installed.
    pub fn start(objects: &str) -> Option<Daemon> {
        Daemon::start_with(objects, "")
    }

    /// As `start`, with `modules` loaded after the base modules.
    pub fn start_with(objects: &str, modules: &str) -> Option<Daemon> {
        for program in ["pipewire", "pw-dump", "pw-metadata", "pw-link"] {
            if find_in_path(program).is_none() {
                eprintln!("skipped: {program} is not installed");
                return None;
            }
        }
        let runtime = ShortTempDir::new("pwaudio").expect("runtime directory");
        let config_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "pw-audio-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&config_dir).expect("configuration directory");
        let config = format!(
            "{CONFIG_HEAD}context.modules = [\n{BASE_MODULES}{modules}\n]\ncontext.objects = [\n{objects}\n]\n"
        );
        std::fs::write(config_dir.join("pw.conf"), config).expect("configuration");
        let log = std::fs::File::create(config_dir.join("daemon.log")).expect("log file");
        let mut command = Command::new("pipewire");
        command
            .args(["-c", "pw.conf"])
            .env_clear()
            .env("PATH", search_path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_CONFIG_DIR", &config_dir)
            .current_dir(runtime.path())
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log file"))
            .stderr(log);
        hypertk_core::reset_mask_in_child(&mut command);
        let child = command.spawn().expect("start pipewire");
        let daemon = Daemon {
            runtime,
            config_dir,
            child: Some(child),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !daemon.socket().exists() {
            assert!(
                Instant::now() < deadline,
                "the daemon did not create its socket"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Some(daemon)
    }

    /// The daemon's socket.
    pub fn socket(&self) -> PathBuf {
        self.runtime.path().join("pipewire-0")
    }

    /// How the client connects: the socket's absolute path as the remote.
    pub fn options(&self) -> ConnectOptions {
        ConnectOptions {
            remote: Some(self.socket().to_string_lossy().into_owned()),
            ..ConnectOptions::default()
        }
    }

    /// Runs a PipeWire tool against this daemon (cleared environment,
    /// `PATH` and `PIPEWIRE_REMOTE`), killed by its PID after 10 s.
    pub fn tool(&self, program: &str, args: &[&str]) -> Output {
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .env("PATH", search_path())
            .env("PIPEWIRE_REMOTE", self.socket())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hypertk_core::reset_mask_in_child(&mut command);
        let child = command.spawn().expect("start the tool");
        let pid = rustix::process::Pid::from_raw(child.id() as i32).expect("a pid");
        // The output is read while the tool runs (a large pw-dump fills the
        // pipe before it exits).
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(child.wait_with_output());
        });
        match receiver.recv_timeout(TOOL_TIMEOUT) {
            Ok(output) => output.expect("tool output"),
            Err(_) => {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                let output = receiver.recv().expect("the reaper thread").expect("reap");
                panic!(
                    "{program} {args:?} did not finish in time: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }

    /// Runs a tool and checks that it succeeded.
    pub fn tool_ok(&self, program: &str, args: &[&str]) -> String {
        let output = self.tool(program, args);
        assert!(
            output.status.success(),
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// `pw-dump`'s objects.
    pub fn dump(&self) -> Vec<serde_json::Value> {
        let text = self.tool_ok("pw-dump", &[]);
        serde_json::from_str(&text).expect("pw-dump prints JSON")
    }

    /// `pw-dump`'s object of the node named `name`.
    pub fn dump_node(&self, name: &str) -> serde_json::Value {
        self.dump()
            .into_iter()
            .find(|object| {
                object["type"] == "PipeWire:Interface:Node"
                    && object["info"]["props"]["node.name"] == name
            })
            .unwrap_or_else(|| panic!("pw-dump lists no node {name}"))
    }

    /// `pw-dump`'s `Props` of the node named `name` (the first entry).
    pub fn dump_props(&self, name: &str) -> serde_json::Value {
        self.dump_node(name)["info"]["params"]["Props"][0].clone()
    }

    /// `pw-dump`'s `channelVolumes` of the node named `name`.
    pub fn dump_channel_volumes(&self, name: &str) -> Vec<f32> {
        self.dump_props(name)["channelVolumes"]
            .as_array()
            .expect("channelVolumes")
            .iter()
            .map(|value| value.as_f64().expect("a number") as f32)
            .collect()
    }

    /// Waits (with the tools) until the daemon lists every node in `names`.
    pub fn wait_for_nodes(&self, names: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let dump = self.dump();
            let all = names.iter().all(|name| {
                dump.iter().any(|object| {
                    object["type"] == "PipeWire:Interface:Node"
                        && object["info"]["props"]["node.name"] == *name
                })
            });
            if all {
                return;
            }
            assert!(Instant::now() < deadline, "the daemon lacks {names:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The lines of `pw-metadata -n default` (`update: id:<subject>
    /// key:'<key>' value:'<value>' type:'<type>'`).
    pub fn default_metadata(&self) -> Vec<String> {
        self.tool_ok("pw-metadata", &["-n", "default"])
            .lines()
            .filter(|line| line.starts_with("update:"))
            .map(str::to_owned)
            .collect()
    }

    /// Stops the daemon (SIGTERM by its PID, then reaped).
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let pid = rustix::process::Pid::from_raw(child.id() as i32).expect("a pid");
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if child.try_wait().ok().flatten().is_some() {
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.config_dir);
    }
}

/// Dispatches `event_loop` until `done` holds; false after `timeout`.
pub fn pump_until(
    event_loop: &EventLoop,
    timeout: Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
    }
    true
}

/// Asserts that two lists of volumes agree to 1e-4.
pub fn assert_volumes(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-4, "{actual:?} vs {expected:?}");
    }
}
