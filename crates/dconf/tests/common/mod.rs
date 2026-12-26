//! HyperTK, no upstream counterpart: the isolated environment of the
//! dconf integration tests (private directories, a private dbus-daemon,
//! our writer service, GLib's tools as external programs).

#![allow(dead_code)]

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hypertk_dconf::{Bus, Client, ClientOptions, DconfPaths, Profile};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A unique number for this process.
pub fn unique() -> usize {
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// A directory under the target's temporary directory, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "dconf-{tag}-{}-{}",
            std::process::id(),
            unique()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A short runtime directory under /tmp (mode 0700), removed on drop.
pub struct ShortTempDir(pub PathBuf);

impl ShortTempDir {
    pub fn new(tag: &str) -> ShortTempDir {
        let path = PathBuf::from(format!(
            "/tmp/htk-{tag}-{}-{}",
            std::process::id(),
            unique()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        ShortTempDir(path)
    }
}

impl Drop for ShortTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Finds a program in `PATH`.
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Whether every program is installed; prints "skipped" otherwise.
pub fn have(programs: &[&str]) -> bool {
    for program in programs {
        if which(program).is_none() {
            eprintln!("skipped: {program} is not installed");
            return false;
        }
    }
    true
}

/// Kills and reaps a child on drop.
pub struct ChildGuard(pub Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The private environment: directories, bus, service.
pub struct Env {
    pub tmp: TempDir,
    pub runtime: ShortTempDir,
    pub home: PathBuf,
    pub config_home: PathBuf,
    pub schema_dir: PathBuf,
    pub profile_file: PathBuf,
    pub address: String,
    bus: Option<ChildGuard>,
    service: Option<ChildGuard>,
}

impl Env {
    /// Directories only (no bus).
    pub fn files(tag: &str) -> Env {
        let tmp = TempDir::new(tag);
        let runtime = ShortTempDir::new(tag);
        let home = tmp.0.join("home");
        let config_home = home.join(".config");
        let schema_dir = tmp.0.join("schemas");
        let profile_file = tmp.0.join("profile");
        for dir in [&home, &config_home, &schema_dir, &tmp.0.join("share")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&profile_file, "user-db:user\n").unwrap();
        Env {
            tmp,
            runtime,
            home,
            config_home,
            schema_dir,
            profile_file,
            address: String::new(),
            bus: None,
            service: None,
        }
    }

    /// Directories, a private dbus-daemon and our service on it; `None`
    /// (after printing "skipped") when dbus-daemon is missing.
    pub fn with_service(tag: &str) -> Option<Env> {
        if !have(&["dbus-daemon"]) {
            return None;
        }
        let mut env = Env::files(tag);
        env.start_bus();
        env.start_service();
        Some(env)
    }

    fn start_bus(&mut self) {
        let socket = self.runtime.0.join("bus");
        let config = self.tmp.0.join("session.conf");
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
                socket.display()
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
        assert!(!line.trim().is_empty(), "dbus-daemon printed no address");
        self.address = line.trim().to_owned();
        self.bus = Some(ChildGuard(child));
    }

    /// Starts our service from the test binary's sibling.
    pub fn start_service(&mut self) {
        let child = Command::new(env!("CARGO_BIN_EXE_hypertk-dconf-service"))
            .arg("--address")
            .arg(&self.address)
            .env_clear()
            .envs(self.base_env())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start hypertk-dconf-service");
        self.service = Some(ChildGuard(child));
        self.wait_for_name("ca.desrt.dconf");
    }

    /// Stops our service.
    pub fn stop_service(&mut self) {
        self.service.take();
    }

    fn wait_for_name(&self, name: &str) {
        let connection = zbus::blocking::connection::Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .unwrap();
        let proxy = zbus::blocking::fdo::DBusProxy::new(&connection).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let bus_name = zbus::names::BusName::try_from(name).unwrap();
            if proxy.name_has_owner(bus_name).unwrap_or(false) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{name} did not appear on the bus"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What every child gets (after `env_clear`).
    pub fn base_env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("HOME", self.home.clone().into()),
            ("XDG_CONFIG_HOME", self.config_home.clone().into()),
            ("XDG_RUNTIME_DIR", self.runtime.0.clone().into()),
            ("XDG_DATA_HOME", self.tmp.0.join("share").into()),
            ("XDG_DATA_DIRS", self.tmp.0.join("share").into()),
            ("DBUS_SESSION_BUS_ADDRESS", self.address.clone().into()),
            ("DCONF_PROFILE", self.profile_file.clone().into()),
            ("GSETTINGS_BACKEND", "dconf".into()),
            ("GSETTINGS_SCHEMA_DIR", self.schema_dir.clone().into()),
            ("LANG", "C".into()),
            ("LC_ALL", "C".into()),
        ]
    }

    /// A GLib tool in the environment.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(which(program).unwrap());
        command
            .env_clear()
            .envs(self.base_env())
            .stdin(Stdio::null());
        command
    }

    /// Runs a GLib tool and returns its stdout; panics on failure.
    pub fn run(&self, program: &str, args: &[&str]) -> String {
        let output: Output = self.command(program).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Our paths for this environment.
    pub fn paths(&self) -> DconfPaths {
        DconfPaths {
            config_home: self.config_home.clone(),
            runtime_dir: self.runtime.0.clone(),
            sysconf_dir: self.tmp.0.join("etc"),
            data_dirs: vec![self.tmp.0.join("share")],
        }
    }

    /// A client on the private bus with `profile`.
    pub fn client_with(&self, profile: Profile) -> Client {
        Client::new(ClientOptions {
            profile: Some(profile),
            paths: Some(self.paths()),
            bus: Bus::Address(self.address.clone()),
        })
        .expect("create client")
    }

    /// A client with the default profile.
    pub fn client(&self) -> Client {
        self.client_with(Profile::default_profile())
    }
}

/// Polls the client's fd and dispatches until `done` accepts the changes
/// collected so far, or panics after `timeout`.
pub fn wait_for_changes(
    client: &Client,
    timeout: Duration,
    mut done: impl FnMut(&[hypertk_dconf::Change]) -> bool,
) -> Vec<hypertk_dconf::Change> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let deadline = Instant::now() + timeout;
    let mut changes = Vec::new();
    loop {
        if done(&changes) {
            return changes;
        }
        let now = Instant::now();
        assert!(now < deadline, "timed out; changes so far: {changes:?}");
        let left = deadline - now;
        let fd = client.fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let timespec = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        let _ = poll(&mut fds, Some(&timespec));
        changes.extend(client.dispatch());
    }
}
