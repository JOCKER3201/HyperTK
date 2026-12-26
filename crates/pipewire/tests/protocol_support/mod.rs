//! HyperTK, no upstream counterpart: support for the protocol layer's
//! integration tests: a private `pipewire` daemon (the installed binary,
//! with a configuration the test writes, its socket in a short private
//! runtime directory, `env_clear`, stopped by its PID), the system's tools
//! (`pw-dump`, `pw-metadata`, `pw-link`) as independent references bounded
//! by the test, and helpers that drive a `hypertk_core::EventLoop` with
//! timeouts.

#![allow(dead_code, reason = "each test binary uses a part of the support")]

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_core::testing::ShortTempDir;
use hypertk_pipewire::ConnectOptions;

/// How long a test waits for anything.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// The configuration of `docs/api/hypertk-pipewire.md` section 7: native
/// protocol, unrestricted access on both sockets, metadata, adapter, link
/// factory, the `default` metadata and three null-audio nodes; no device
/// monitors, no session manager.
pub const PW_CONF: &str = r#"context.properties = {
    core.daemon = true
    core.name = pipewire-0
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access args = { access.socket = { pipewire-0 = "unrestricted", pipewire-0-manager = "unrestricted" } } }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
context.objects = [
    { factory = metadata args = { metadata.name = default } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-sink" node.description = "Test Sink" media.class = "Audio/Sink" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-source" node.description = "Test Source" media.class = "Audio/Source" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = true position = preserve } } }
    { factory = adapter args = { factory.name = support.null-audio-sink node.name = "test-recorder" media.class = "Stream/Input/Audio" application.name = "Recorder" audio.position = [ FL FR ] adapter.auto-port-config = { mode = dsp monitor = false position = preserve } } }
]
"#;

/// Makes directory names unique within the test process.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// `name` found in `PATH`.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The test process's `PATH` for children.
fn path_var() -> OsString {
    std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"))
}

/// A private PipeWire daemon.
pub struct Daemon {
    child: Option<Child>,
    runtime: ShortTempDir,
    config_dir: PathBuf,
}

impl Daemon {
    /// Starts one, or `None` (the caller prints "skipped") when `pipewire`
    /// or the tools are not installed.
    pub fn start(tag: &str) -> Option<Daemon> {
        let program = find_program("pipewire")?;
        for tool in ["pw-dump", "pw-metadata", "pw-link"] {
            find_program(tool)?;
        }
        let runtime = ShortTempDir::new(tag).expect("runtime directory");
        let config_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "pipewire-protocol-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&config_dir);
        fs::create_dir_all(&config_dir).expect("configuration directory");
        fs::write(config_dir.join("pw.conf"), PW_CONF).expect("pw.conf");
        let log = fs::File::create(config_dir.join("daemon.log")).expect("daemon log");
        let mut command = Command::new(program);
        command
            .arg("-c")
            .arg("pw.conf")
            .env_clear()
            .env("PATH", path_var())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_CONFIG_DIR", &config_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log);
        hypertk_core::reset_mask_in_child(&mut command);
        let child = command.spawn().expect("start pipewire");
        let daemon = Daemon {
            child: Some(child),
            runtime,
            config_dir,
        };
        let deadline = Instant::now() + TIMEOUT;
        while !daemon.socket().exists() || !daemon.manager_socket().exists() {
            assert!(
                Instant::now() < deadline,
                "the private pipewire did not create its sockets; log: {}",
                daemon.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Some(daemon)
    }

    /// The daemon's socket.
    pub fn socket(&self) -> PathBuf {
        self.runtime.path().join("pipewire-0")
    }

    fn manager_socket(&self) -> PathBuf {
        self.runtime.path().join("pipewire-0-manager")
    }

    /// The runtime directory.
    pub fn runtime_dir(&self) -> &Path {
        self.runtime.path()
    }

    /// Options that connect to this daemon only.
    pub fn options(&self) -> ConnectOptions {
        ConnectOptions {
            remote: Some(self.socket().to_string_lossy().into_owned()),
            ..ConnectOptions::default()
        }
    }

    /// The daemon's output so far.
    pub fn log(&self) -> String {
        fs::read_to_string(self.config_dir.join("daemon.log")).unwrap_or_default()
    }

    /// Runs one of the system's tools against this daemon (`env_clear`,
    /// `PATH`, `PIPEWIRE_REMOTE`), killed by its PID after [`TIMEOUT`];
    /// returns its stdout and whether it exited successfully.
    pub fn tool(&self, program: &str, args: &[&str]) -> (String, bool) {
        let mut command = Command::new(find_program(program).expect("tool"));
        command
            .args(args)
            .env_clear()
            .env("PATH", path_var())
            .env("PIPEWIRE_REMOTE", self.socket())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hypertk_core::reset_mask_in_child(&mut command);
        let mut child = command.spawn().expect("start tool");
        let mut stdout = child.stdout.take().expect("stdout");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for tool") {
                break Some(status);
            }
            if Instant::now() >= deadline {
                stop_child(&mut child);
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let text = reader.join().unwrap_or_default();
        (text, status.is_some_and(|status| status.success()))
    }

    /// `pw-dump` as JSON.
    pub fn dump(&self) -> serde_json::Value {
        let (text, ok) = self.tool("pw-dump", &["--no-colors"]);
        assert!(ok, "pw-dump failed");
        serde_json::from_str(&text).expect("pw-dump output is JSON")
    }

    /// Stops the daemon (SIGTERM by PID, reaped; SIGKILL after the
    /// timeout).
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            stop_child(&mut child);
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
        let _ = fs::remove_dir_all(&self.config_dir);
    }
}

/// SIGTERM, wait (bounded), SIGKILL; always reaped.
fn stop_child(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Dispatches `event_loop` until `done()` holds; panics after [`TIMEOUT`]
/// naming `what`.
pub fn wait_for(event_loop: &EventLoop, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        event_loop
            .dispatch(Some(Duration::from_millis(20)))
            .expect("dispatch");
    }
}

/// Runs `future` on `event_loop`; panics after [`TIMEOUT`] naming `what`.
pub fn block_on<T: 'static>(
    event_loop: &EventLoop,
    what: &str,
    future: impl std::future::Future<Output = T> + 'static,
) -> T {
    let bounded = futures_lite::future::or(async move { Some(future.await) }, async {
        hypertk_core::sleep(TIMEOUT).await;
        None
    });
    event_loop
        .block_on(bounded)
        .expect("block_on")
        .unwrap_or_else(|| panic!("timed out waiting for {what}"))
}
