//! HyperTK, no upstream counterpart: the nested test compositor
//! (ARCHITECTURE.md section 16), replacing the QML shell's
//! `tools/nested.sh`.
//!
//! A private environment: a short runtime directory under `/tmp` (Unix
//! socket paths are limited to 108 bytes, and Hyprland puts its sockets
//! under a 61-byte instance signature), a temporary `HOME` and
//! `XDG_CONFIG_HOME` under the workspace's `target/rig/<instance>/`,
//! `env_clear()` for every child, a private `dbus-daemon` with a session
//! configuration written by the rig, a headless labwc
//! (`WLR_BACKENDS=headless`, the renderer chosen by an option, a private
//! configuration) as the parent and Hyprland nested in it
//! (`LIBSEAT_BACKEND=seatd`, a private `hyprland.lua`), outputs created
//! through `hyprctl output create headless` and set in the configuration.
//! Programs are found through `$HYPERTK_RIG_LABWC`, `$HYPERTK_RIG_HYPRLAND`,
//! `$HYPERTK_RIG_HYPRCTL` (else next to the Hyprland binary),
//! `$HYPERTK_RIG_DBUS_DAEMON`, `$HYPERTK_RIG_GRIM`, else `PATH`. The user's
//! session and files are never touched: no variable of the caller reaches a
//! child except the ones [`Rig::client_env`] names.
//!
//! Known pitfalls, handled here:
//!
//! - Hyprland always runs nested inside the private labwc; started on its
//!   own it would ask logind for the user's session.
//! - labwc's first configure of the nested window overrides the mode the
//!   configuration gave, so the monitor rules are applied again once
//!   Hyprland runs.
//! - Ending only the direct children orphans their own children (Xwayland,
//!   a bus started by a client): teardown also ends every process whose
//!   `XDG_RUNTIME_DIR` is the rig's runtime directory, never by matching a
//!   command line (which would match the caller's own shell).
//! - BSD `timeout` reaps children and hangs: every wait here is bounded
//!   inside this program instead.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// An output of the nested compositor.
#[derive(Clone, Debug, PartialEq)]
pub struct RigOutput {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Scale.
    pub scale: f64,
}

/// How to start the rig.
#[derive(Clone, Debug, PartialEq)]
pub struct RigOptions {
    /// The workspace (for `target/rig/`).
    pub workspace_root: PathBuf,
    /// Outputs (default: one 1920×1080 at scale 1). With Hyprland they are
    /// headless outputs named `HTK-1`, `HTK-2`, ... placed left to right.
    pub outputs: Vec<RigOutput>,
    /// Nest Hyprland in labwc (`false`: the clients talk to labwc itself).
    pub hyprland: bool,
    /// Start a private session bus.
    pub dbus: bool,
    /// Seconds to wait for each compositor's socket.
    pub startup_timeout_secs: u64,
    /// labwc's renderer (`WLR_RENDERER`: `gles2`, `vulkan` or `pixman`).
    pub renderer: String,
    /// The instance name: its state lives in `target/rig/<instance>/`, and
    /// its runtime directory is derived from that path, so instances with
    /// different names run side by side.
    pub instance: String,
}

impl RigOptions {
    /// One 1920×1080 output, Hyprland, a private bus, 20 s timeout, labwc
    /// on `gles2`, instance `default`.
    pub fn new(workspace_root: &Path) -> RigOptions {
        RigOptions {
            workspace_root: workspace_root.to_owned(),
            outputs: vec![RigOutput {
                width: 1920,
                height: 1080,
                scale: 1.0,
            }],
            hyprland: true,
            dbus: true,
            startup_timeout_secs: 20,
            renderer: "gles2".to_owned(),
            instance: "default".to_owned(),
        }
    }

    /// `target/rig/<instance>` of the workspace.
    pub fn state_dir(&self) -> PathBuf {
        self.workspace_root
            .join("target")
            .join("rig")
            .join(&self.instance)
    }

    /// The runtime directory: `/tmp/htkr-<8 hex digits of the state
    /// directory's FNV-1a hash>`, short enough for Hyprland's sockets.
    pub fn runtime_dir(&self) -> PathBuf {
        let hash = fnv1a(self.state_dir().as_os_str().as_bytes());
        PathBuf::from(format!(
            "/tmp/htkr-{:08x}",
            hash as u32 ^ (hash >> 32) as u32
        ))
    }
}

/// The name of the `index`th output (0-based) of a Hyprland rig.
pub fn output_name(index: usize) -> String {
    format!("HTK-{}", index + 1)
}

/// The file in the state directory that holds a started rig's client
/// environment (`KEY=value` lines), read by [`Rig::attach`].
const CLIENT_ENV_FILE: &str = "client.env";
/// The file that lists a started rig's output names, one per line.
const OUTPUTS_FILE: &str = "outputs";

/// A running rig. Dropping a rig from [`Rig::start`] stops the children
/// (SIGTERM, then SIGKILL after 5 s) and removes the runtime directory;
/// [`Rig::detach`] leaves them running for a later [`Rig::attach`], whose
/// handle stops the rig only through [`Rig::stop`] (dropping it, also
/// while unwinding from a panic, leaves the rig running).
pub struct Rig {
    runtime_dir: PathBuf,
    state_dir: PathBuf,
    wayland_display: String,
    dbus_address: Option<String>,
    hyprland_signature: Option<String>,
    hyprctl: Option<PathBuf>,
    outputs: Vec<String>,
    /// The client environment, without the variables passed through from
    /// the caller (those are added by [`Rig::client_env`]).
    base_env: Vec<(OsString, OsString)>,
    /// Direct children in start order: dbus-daemon, labwc, Hyprland.
    children: Vec<(&'static str, Child)>,
    /// Started by this handle: dropping it stops the rig. A handle from
    /// [`Rig::attach`] stops it only through [`Rig::stop`].
    owned: bool,
    stopped: bool,
}

impl Rig {
    /// Starts the rig; fails with `NotFound` naming the missing program.
    /// A rig of the same instance that is still running (or its leftovers)
    /// is torn down first.
    pub fn start(options: &RigOptions) -> io::Result<Rig> {
        let labwc = require("labwc", "HYPERTK_RIG_LABWC")?;
        let hyprland = if options.hyprland {
            Some(require("Hyprland", "HYPERTK_RIG_HYPRLAND")?)
        } else {
            None
        };
        let hyprctl = match &hyprland {
            Some(hyprland) => Some(find_hyprctl(hyprland).ok_or_else(|| {
                not_found("hyprctl (set HYPERTK_RIG_HYPRCTL, or put it next to Hyprland)")
            })?),
            None => None,
        };
        let dbus_daemon = if options.dbus {
            Some(require("dbus-daemon", "HYPERTK_RIG_DBUS_DAEMON")?)
        } else {
            None
        };

        if options.hyprland && options.renderer == "pixman" {
            // Hyprland's Wayland backend needs dmabuf buffers from its
            // parent; labwc on pixman offers wl_shm only.
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Hyprland cannot nest in labwc on pixman: use gles2 or vulkan, or --no-hyprland",
            ));
        }
        let state_dir = options.state_dir();
        let runtime_dir = options.runtime_dir();
        teardown_runtime_dir(&runtime_dir, &mut [])?;
        fs::DirBuilder::new().mode(0o700).create(&runtime_dir)?;

        let mut rig = Rig {
            runtime_dir: runtime_dir.clone(),
            state_dir: state_dir.clone(),
            wayland_display: String::new(),
            dbus_address: None,
            hyprland_signature: None,
            hyprctl,
            outputs: Vec::new(),
            base_env: Vec::new(),
            children: Vec::new(),
            owned: true,
            stopped: false,
        };
        // From here on, a failure drops `rig`, which tears everything down.
        let home = state_dir.join("home");
        if home.exists() {
            fs::remove_dir_all(&home)?;
        }
        for dir in [".config/labwc", ".cache", ".local/share", ".local/state"] {
            fs::create_dir_all(home.join(dir))?;
        }
        let _ = fs::remove_file(state_dir.join(CLIENT_ENV_FILE));
        rig.base_env = base_env(&home, &runtime_dir, &rig.client_path());

        let timeout = Duration::from_secs(options.startup_timeout_secs.max(1));

        if let Some(dbus_daemon) = dbus_daemon {
            let socket = runtime_dir.join("bus");
            let config = state_dir.join("dbus.conf");
            let services = state_dir.join("no-services");
            fs::create_dir_all(&services)?;
            fs::write(&config, dbus_config(&socket, &services))?;
            let address = format!("unix:path={}", socket.display());
            let mut command = Command::new(dbus_daemon);
            command.arg(format!("--config-file={}", config.display()));
            command.arg("--nofork").arg("--nopidfile");
            rig.spawn("dbus-daemon", command, &[])?;
            rig.wait_for("dbus-daemon", timeout, || {
                socket_accepts(&socket).then_some(())
            })?;
            rig.dbus_address = Some(address.clone());
            rig.base_env
                .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
        }

        // labwc, headless, with a configuration of its own.
        fs::write(home.join(".config/labwc/rc.xml"), LABWC_RC_XML)?;
        fs::write(home.join(".config/labwc/autostart"), "")?;
        let mut command = Command::new(labwc);
        command.arg("--config-dir").arg(home.join(".config/labwc"));
        let labwc_env = [
            ("WLR_BACKENDS", "headless"),
            ("WLR_RENDERER", options.renderer.as_str()),
            ("WLR_LIBINPUT_NO_DEVICES", "1"),
            ("WLR_HEADLESS_OUTPUTS", "1"),
        ];
        rig.spawn("labwc", command, &labwc_env)?;
        let labwc_display = rig.wait_for("labwc", timeout, || {
            newest_wayland_socket(&runtime_dir, &[])
        })?;

        if let Some(hyprland) = hyprland {
            let config = state_dir.join("hyprland.lua");
            fs::write(&config, hyprland_config(&options.outputs))?;
            let mut command = Command::new(hyprland);
            command.arg("--config").arg(&config);
            let env = [
                ("WAYLAND_DISPLAY", labwc_display.as_str()),
                ("LIBSEAT_BACKEND", "seatd"),
                ("XDG_SESSION_TYPE", "wayland"),
            ];
            rig.spawn("Hyprland", command, &env)?;
            let signature = rig.wait_for("Hyprland", timeout, || {
                let entries = fs::read_dir(runtime_dir.join("hypr")).ok()?;
                entries.flatten().find_map(|entry| {
                    let socket = entry.path().join(".socket.sock");
                    socket_accepts(&socket)
                        .then(|| entry.file_name().to_string_lossy().into_owned())
                })
            })?;
            let display = rig.wait_for("Hyprland", timeout, || {
                newest_wayland_socket(&runtime_dir, std::slice::from_ref(&labwc_display))
            })?;
            rig.hyprland_signature = Some(signature.clone());
            rig.base_env
                .push(("HYPRLAND_INSTANCE_SIGNATURE".into(), signature.into()));
            rig.wayland_display = display;
            rig.create_outputs(&options.outputs, timeout)?;
        } else {
            rig.wayland_display = labwc_display;
        }
        rig.base_env
            .push(("WAYLAND_DISPLAY".into(), rig.wayland_display.clone().into()));
        rig.write_state()?;
        Ok(rig)
    }

    /// The private runtime directory (`XDG_RUNTIME_DIR` of the clients).
    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    /// The state directory (`target/rig/<instance>`: the private `HOME`,
    /// configurations and the children's logs).
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// The socket name clients connect to (`WAYLAND_DISPLAY`).
    pub fn wayland_display(&self) -> &str {
        &self.wayland_display
    }

    /// The private bus address (`DBUS_SESSION_BUS_ADDRESS`).
    pub fn dbus_address(&self) -> Option<&str> {
        self.dbus_address.as_deref()
    }

    /// The names of the outputs, in the order of [`RigOptions::outputs`].
    pub fn outputs(&self) -> &[String] {
        &self.outputs
    }

    /// The environment for a client: `XDG_RUNTIME_DIR`, `WAYLAND_DISPLAY`,
    /// `HOME` and the other XDG directories, `DBUS_SESSION_BUS_ADDRESS`,
    /// `HYPRLAND_INSTANCE_SIGNATURE`, `PATH` (the caller's, with hyprctl's
    /// directory first), plus `VK_*`, `RUST_*`, `CARGO*`, `RUSTUP_*` and
    /// `HYPERTK_*` variables passed through from the caller. `CARGO_HOME`
    /// and `RUSTUP_HOME` are made explicit, because `HOME` is private.
    pub fn client_env(&self) -> Vec<(OsString, OsString)> {
        let mut env = self.base_env.clone();
        env.extend(passthrough_env(std::env::vars_os()));
        env
    }

    /// Runs a command in the rig's environment (`env_clear` + `client_env`)
    /// and returns its exit status.
    pub fn run(&self, program: &OsString, args: &[OsString]) -> io::Result<ExitStatus> {
        self.command(program).args(args).status()
    }

    /// A command prepared to run in the rig's environment (`env_clear` +
    /// `client_env`, working directory unchanged).
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env_clear().envs(self.client_env());
        command
    }

    /// Runs `hyprctl` with `args` in the rig and returns its output.
    pub fn hyprctl(&self, args: &[&str]) -> io::Result<Output> {
        let hyprctl = self
            .hyprctl
            .as_ref()
            .ok_or_else(|| io::Error::other("the rig runs without Hyprland"))?;
        let output = self
            .command(hyprctl)
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        Ok(output)
    }

    /// Takes a screenshot with grim (of one output, or of all) into `file`.
    pub fn screenshot(&self, output: Option<&str>, file: &Path) -> io::Result<()> {
        let grim = require("grim", "HYPERTK_RIG_GRIM")?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut command = self.command(grim);
        if let Some(output) = output {
            command.arg("-o").arg(output);
        }
        let result = command.arg(file).stdin(Stdio::null()).output()?;
        if result.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "grim failed ({}): {}",
                result.status,
                String::from_utf8_lossy(&result.stderr).trim()
            )))
        }
    }

    /// Whether the compositor still accepts connections.
    pub fn is_alive(&self) -> bool {
        socket_accepts(&self.runtime_dir.join(&self.wayland_display))
    }

    /// Leaves the rig running after this handle is gone; [`Rig::attach`]
    /// finds it again and [`Rig::stop`] ends it.
    pub fn detach(mut self) {
        self.stopped = true;
        // The children keep running; their handles are dropped unreaped
        // (they are reparented when this process exits).
        self.children.clear();
    }

    /// The running rig of `options`' instance, started earlier (by
    /// `cargo xtask rig start`) and detached; `NotFound` when none runs.
    /// Dropping the handle leaves the rig running.
    pub fn attach(options: &RigOptions) -> io::Result<Rig> {
        let state_dir = options.state_dir();
        let runtime_dir = options.runtime_dir();
        let env_text = fs::read_to_string(state_dir.join(CLIENT_ENV_FILE)).map_err(|e| {
            io::Error::new(
                e.kind(),
                "no rig of this instance was started (`rig start`)",
            )
        })?;
        if !runtime_dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the rig of this instance is not running",
            ));
        }
        let base_env = parse_env(&env_text);
        let get = |key: &str| {
            base_env
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };
        let hyprland_signature = get("HYPRLAND_INSTANCE_SIGNATURE");
        let hyprctl = if hyprland_signature.is_some() {
            find_program("Hyprland", "HYPERTK_RIG_HYPRLAND")
                .and_then(|hyprland| find_hyprctl(&hyprland))
        } else {
            None
        };
        let outputs = fs::read_to_string(state_dir.join(OUTPUTS_FILE))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        Ok(Rig {
            wayland_display: get("WAYLAND_DISPLAY").unwrap_or_default(),
            dbus_address: get("DBUS_SESSION_BUS_ADDRESS"),
            hyprland_signature,
            hyprctl,
            outputs,
            base_env,
            runtime_dir,
            state_dir,
            children: Vec::new(),
            owned: false,
            stopped: false,
        })
    }

    /// Stops the rig: SIGTERM to Hyprland, labwc and the bus (in that
    /// order) and to every other process of the runtime directory, SIGKILL
    /// to what is left after 5 s, then the runtime directory is removed.
    pub fn stop(mut self) -> io::Result<()> {
        self.stop_inner()
    }

    fn stop_inner(&mut self) -> io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self.children.reverse();
        let result = teardown_runtime_dir(&self.runtime_dir, &mut self.children);
        self.children.clear();
        let _ = fs::remove_file(self.state_dir.join(CLIENT_ENV_FILE));
        result
    }

    /// `PATH` for the children: the caller's (or `/usr/bin:/bin`), with
    /// hyprctl's directory first.
    fn client_path(&self) -> OsString {
        let inherited = std::env::var_os("PATH")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(dir) = self.hyprctl.as_ref().and_then(|p| p.parent()) {
            dirs.push(dir.to_owned());
        }
        dirs.extend(std::env::split_paths(&inherited));
        let mut seen = HashSet::new();
        dirs.retain(|d| seen.insert(d.clone()));
        std::env::join_paths(dirs).unwrap_or(inherited)
    }

    /// Spawns a child of the rig: `env_clear`, the base environment plus
    /// `extra`, stdin from /dev/null, output into `<state>/<name>.log`, its
    /// own process group (a terminal's ^C does not reach it), the state
    /// directory as its working directory.
    fn spawn(
        &mut self,
        name: &'static str,
        mut command: Command,
        extra: &[(&str, &str)],
    ) -> io::Result<()> {
        let log = fs::File::create(self.state_dir.join(format!("{name}.log")))?;
        command
            .env_clear()
            .envs(self.base_env.iter().map(|(k, v)| (k, v)))
            .envs(extra.iter().copied())
            .current_dir(&self.state_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0);
        let child = command
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("starting {name}: {e}")))?;
        self.children.push((name, child));
        Ok(())
    }

    /// Polls `ready` every 50 ms until it gives a value, the child `name`
    /// exits, or `timeout` passes.
    fn wait_for<T>(
        &mut self,
        name: &str,
        timeout: Duration,
        mut ready: impl FnMut() -> Option<T>,
    ) -> io::Result<T> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(value) = ready() {
                return Ok(value);
            }
            if let Some((_, child)) = self.children.iter_mut().find(|(n, _)| *n == name)
                && let Some(status) = child.try_wait()?
            {
                return Err(io::Error::other(format!(
                    "{name} exited during startup ({status}); see {}",
                    self.state_dir.join(format!("{name}.log")).display()
                )));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "{name} did not become ready within {} s; see {}",
                        timeout.as_secs(),
                        self.state_dir.join(format!("{name}.log")).display()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Creates the headless outputs, applies the monitor rules again (the
    /// host's first configure may have undone them) and waits until
    /// Hyprland reports every output with its scale.
    fn create_outputs(&mut self, outputs: &[RigOutput], timeout: Duration) -> io::Result<()> {
        for index in 0..outputs.len() {
            let name = output_name(index);
            let result = self.hyprctl(&["output", "create", "headless", &name])?;
            if !result.status.success() {
                return Err(io::Error::other(format!(
                    "hyprctl output create headless {name}: {}",
                    String::from_utf8_lossy(&result.stdout).trim()
                )));
            }
            self.outputs.push(name);
        }
        let deadline = Instant::now() + timeout;
        loop {
            for rule in monitor_rules(outputs) {
                let _ = self.hyprctl(&["eval", &rule])?;
            }
            let monitors = self.hyprctl(&["monitors", "-j"])?;
            let text = String::from_utf8_lossy(&monitors.stdout);
            if monitors_match(&text, outputs) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Hyprland's outputs did not reach the configured modes: {text}"),
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Writes the client environment and the output names into the state
    /// directory for [`Rig::attach`].
    fn write_state(&self) -> io::Result<()> {
        let mut text = String::new();
        for (key, value) in &self.base_env {
            let _ = writeln!(
                text,
                "{}={}",
                key.to_string_lossy(),
                value.to_string_lossy()
            );
        }
        fs::write(self.state_dir.join(CLIENT_ENV_FILE), text)?;
        fs::write(self.state_dir.join(OUTPUTS_FILE), self.outputs.join("\n"))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        if let Err(e) = self.stop_inner() {
            eprintln!("rig: teardown failed: {e}");
        }
    }
}

/// labwc's configuration: no decorations, no keybindings that could reach
/// the nested window, the nested Hyprland maximised.
const LABWC_RC_XML: &str = r#"<?xml version="1.0"?>
<labwc_config>
  <core>
    <decoration>server</decoration>
    <gap>0</gap>
  </core>
  <keyboard>
    <default />
  </keyboard>
  <windowRules>
    <windowRule identifier="*" serverDecoration="no">
      <action name="Maximize" />
    </windowRule>
  </windowRules>
</labwc_config>
"#;

/// The session bus configuration: a socket in the runtime directory, no
/// service activation (an empty service directory), everyone may own and
/// talk to everything.
fn dbus_config(socket: &Path, services: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <servicedir>{}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        socket.display(),
        services.display()
    )
}

/// `hl.monitor` rules for the headless outputs, placed left to right in
/// logical pixels.
fn monitor_rules(outputs: &[RigOutput]) -> Vec<String> {
    let mut x = 0.0f64;
    let mut rules = Vec::new();
    for (index, output) in outputs.iter().enumerate() {
        rules.push(format!(
            "hl.monitor({{ output = \"{}\", mode = \"{}x{}@60\", position = \"{}x0\", scale = {} }})",
            output_name(index),
            output.width,
            output.height,
            x.round() as i64,
            output.scale
        ));
        x += f64::from(output.width) / output.scale;
    }
    rules
}

/// Hyprland 0.57's configuration (Lua): the headless outputs' rules, the
/// backend's own window output off, no animations (screenshots must not
/// catch a surface half way in), no Xwayland, no splash or nags.
fn hyprland_config(outputs: &[RigOutput]) -> String {
    let mut config = String::from(
        "-- HyperTK test rig: a private configuration, written by `cargo xtask rig`.\n",
    );
    for rule in monitor_rules(outputs) {
        config.push_str(&rule);
        config.push('\n');
    }
    if !outputs.is_empty() {
        // The window in labwc only hosts the session; clients use HTK-n.
        config.push_str("hl.monitor({ output = \"WAYLAND-1\", disabled = true })\n");
    }
    config.push_str(
        "hl.config({ xwayland = { enabled = false }, animations = { enabled = false }, \
         misc = { disable_hyprland_logo = true, disable_splash_rendering = true, \
         disable_watchdog_warning = true }, \
         ecosystem = { no_update_news = true, no_donation_nag = true } })\n",
    );
    config
}

/// Whether `hyprctl monitors -j` lists every configured output with its
/// mode and scale.
fn monitors_match(json: &str, outputs: &[RigOutput]) -> bool {
    let Ok(serde_json::Value::Array(monitors)) = serde_json::from_str::<serde_json::Value>(json)
    else {
        return false;
    };
    outputs.iter().enumerate().all(|(index, output)| {
        let name = output_name(index);
        monitors.iter().any(|m| {
            m["name"].as_str() == Some(name.as_str())
                && m["width"].as_u64() == Some(u64::from(output.width))
                && m["height"].as_u64() == Some(u64::from(output.height))
                && m["scale"]
                    .as_f64()
                    .is_some_and(|s| (s - output.scale).abs() < 0.01)
        })
    })
}

/// The environment every child starts from.
fn base_env(home: &Path, runtime_dir: &Path, path: &OsStr) -> Vec<(OsString, OsString)> {
    let join = |suffix: &str| home.join(suffix).into_os_string();
    vec![
        ("HOME".into(), home.as_os_str().to_owned()),
        ("XDG_CONFIG_HOME".into(), join(".config")),
        ("XDG_CACHE_HOME".into(), join(".cache")),
        ("XDG_DATA_HOME".into(), join(".local/share")),
        ("XDG_STATE_HOME".into(), join(".local/state")),
        ("XDG_RUNTIME_DIR".into(), runtime_dir.as_os_str().to_owned()),
        ("PATH".into(), path.to_owned()),
        ("LANG".into(), "C.UTF-8".into()),
    ]
}

/// The caller's variables a client may see: Vulkan selection, Rust logging
/// and backtraces, cargo and rustup (with their homes made explicit,
/// because the client's `HOME` is private), HyperTK's own test switches.
/// Never `WAYLAND_DISPLAY`, `DISPLAY`, `DBUS_SESSION_BUS_ADDRESS` or other
/// session variables.
fn passthrough_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    let mut home = None;
    let (mut cargo_home, mut rustup_home) = (false, false);
    for (key, value) in vars {
        let Some(name) = key.to_str() else { continue };
        if name == "HOME" {
            home = Some(PathBuf::from(&value));
            continue;
        }
        let passed = name.starts_with("VK_")
            || name.starts_with("RUST_")
            || name.starts_with("CARGO")
            || name.starts_with("RUSTUP_")
            || name.starts_with("HYPERTK_")
            || name == "RUSTC"
            || name == "RUSTFLAGS";
        if passed {
            cargo_home |= name == "CARGO_HOME";
            rustup_home |= name == "RUSTUP_HOME";
            env.push((key, value));
        }
    }
    if let Some(home) = home {
        for (set, key, dir) in [
            (cargo_home, "CARGO_HOME", ".cargo"),
            (rustup_home, "RUSTUP_HOME", ".rustup"),
        ] {
            let dir = home.join(dir);
            if !set && dir.is_dir() {
                env.push((key.into(), dir.into_os_string()));
            }
        }
    }
    env
}

/// `KEY=value` lines.
fn parse_env(text: &str) -> Vec<(OsString, OsString)> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

/// The most recently created `wayland-N` socket of `dir` that accepts
/// connections and is not in `except`.
fn newest_wayland_socket(dir: &Path, except: &[String]) -> Option<String> {
    let mut sockets: Vec<(std::time::SystemTime, String)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            let metadata = entry.metadata().ok()?;
            let wanted = name.starts_with("wayland-")
                && !name.ends_with(".lock")
                && metadata.file_type().is_socket()
                && !except.contains(&name);
            wanted.then_some((metadata.modified().ok()?, name))
        })
        .collect();
    sockets.sort();
    sockets
        .into_iter()
        .rev()
        .map(|(_, name)| name)
        .find(|name| socket_accepts(&dir.join(name)))
}

fn socket_accepts(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

fn not_found(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("{what} not found"))
}

fn require(name: &str, override_var: &str) -> io::Result<PathBuf> {
    find_program(name, override_var)
        .ok_or_else(|| not_found(&format!("{name} (set {override_var} or put it in PATH)")))
}

/// hyprctl: `$HYPERTK_RIG_HYPRCTL`, else next to the Hyprland binary, else
/// in `PATH`.
fn find_hyprctl(hyprland: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("HYPERTK_RIG_HYPRCTL").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let sibling = hyprland.with_file_name("hyprctl");
    if is_executable_file(&sibling) {
        return Some(sibling);
    }
    find_program("hyprctl", "HYPERTK_RIG_HYPRCTL")
}

/// FNV-1a, 64 bits.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The processes (other than this one) whose environment has
/// `XDG_RUNTIME_DIR=<dir>`: everything the rig started, directly or not.
fn processes_of(runtime_dir: &Path) -> Vec<u32> {
    let mut needle = b"XDG_RUNTIME_DIR=".to_vec();
    needle.extend_from_slice(runtime_dir.as_os_str().as_bytes());
    let me = std::process::id();
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&pid| pid != me && is_running(pid))
        .filter(|pid| {
            fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|environ| environ.split(|&b| b == 0).any(|var| var == needle))
        })
        .collect()
}

/// Whether `pid` exists and is not a zombie.
fn is_running(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The state follows the command name, which is in parentheses and may
    // contain anything.
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| state != "Z" && state != "X")
}

/// Sends `signal` (`TERM`, `KILL`) to `pids` with the system's `kill`
/// program (this crate links no libc).
fn send_signal(signal: &str, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let kill =
        find_program("kill", "HYPERTK_RIG_KILL").unwrap_or_else(|| PathBuf::from("/bin/kill"));
    let _ = Command::new(kill)
        .env_clear()
        .arg(format!("-{signal}"))
        .args(pids.iter().map(u32::to_string))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Ends the rig's processes and removes its runtime directory: SIGTERM to
/// the direct `children` (in the given order) and to every process of the
/// runtime directory, SIGKILL after 5 s, then the directory is removed.
fn teardown_runtime_dir(
    runtime_dir: &Path,
    children: &mut [(&'static str, Child)],
) -> io::Result<()> {
    let child_pids: Vec<u32> = children.iter().map(|(_, c)| c.id()).collect();
    for pid in &child_pids {
        send_signal("TERM", std::slice::from_ref(pid));
    }
    send_signal("TERM", &processes_of(runtime_dir));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut killed = false;
    loop {
        for (_, child) in children.iter_mut() {
            let _ = child.try_wait();
        }
        let mut left: Vec<u32> = processes_of(runtime_dir);
        left.extend(
            children
                .iter_mut()
                .filter_map(|(_, child)| match child.try_wait() {
                    Ok(None) => Some(child.id()),
                    _ => None,
                }),
        );
        if left.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            if killed {
                return Err(io::Error::other(format!(
                    "processes {left:?} of {} survived SIGKILL",
                    runtime_dir.display()
                )));
            }
            send_signal("KILL", &left);
            killed = true;
            continue;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    match fs::remove_dir_all(runtime_dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Finds a program: the environment variable `override_var` when set, else
/// `name` in `PATH`.
pub fn find_program(name: &str, override_var: &str) -> Option<PathBuf> {
    find_program_with(name, override_var, |variable| std::env::var_os(variable))
}

/// [`find_program`] with an explicit environment lookup.
pub fn find_program_with(
    name: &str,
    override_var: &str,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if let Some(path) = lookup(override_var).filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let path = lookup("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

const RIG_USAGE: &str = "\
usage: cargo xtask rig <command> [options]

  start [--foreground]          start the rig and print the client environment
                                (KEY=value); without --foreground it keeps
                                running after this command returns
  stop                          stop a started rig (also its orphans)
  status                        show whether a started rig runs, and its outputs
  screenshot [--output NAME] FILE
                                take a screenshot of one output (or all) with grim
  exec -- <command...>          run a command in a started rig's environment
  run -- <command...>           start a rig, run the command in it, stop it,
                                exit with the command's code

options (start, run):
  --renderer gles2|vulkan|pixman   labwc's renderer (default gles2; pixman only
                                   with --no-hyprland)
  --instance NAME                  run several rigs side by side (default `default`)
  --no-dbus                        no private session bus
  --no-hyprland                    clients talk to labwc itself
  --output WxH@SCALE               an output (repeatable); default: 1280x720@1
                                   and 1920x1080@1.5
";

/// Parsed options of `rig` subcommands.
#[derive(Debug, PartialEq)]
struct CliOptions {
    foreground: bool,
    renderer: Option<String>,
    instance: Option<String>,
    no_dbus: bool,
    no_hyprland: bool,
    outputs: Vec<RigOutput>,
    screenshot_output: Option<String>,
    rest: Vec<String>,
}

fn parse_output_spec(spec: &str) -> Option<RigOutput> {
    let (size, scale) = spec.split_once('@').unwrap_or((spec, "1"));
    let (w, h) = size.split_once('x')?;
    let output = RigOutput {
        width: w.parse().ok()?,
        height: h.parse().ok()?,
        scale: scale.parse().ok()?,
    };
    (output.width > 0 && output.height > 0 && output.scale > 0.0).then_some(output)
}

fn parse_cli(args: &[String]) -> Result<CliOptions, String> {
    let mut options = CliOptions {
        foreground: false,
        renderer: None,
        instance: None,
        no_dbus: false,
        no_hyprland: false,
        outputs: Vec::new(),
        screenshot_output: None,
        rest: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut value = |name: &str| {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--" => {
                options.rest.extend(iter.cloned());
                break;
            }
            "--foreground" => options.foreground = true,
            "--renderer" => options.renderer = Some(value("--renderer")?),
            "--instance" => options.instance = Some(value("--instance")?),
            "--no-dbus" => options.no_dbus = true,
            "--no-hyprland" => options.no_hyprland = true,
            "--output" => {
                // `WxH@SCALE` describes an output to create (start, run);
                // anything else names one (screenshot).
                let spec = value("--output")?;
                if let Some(output) = parse_output_spec(&spec) {
                    options.outputs.push(output);
                } else if spec.starts_with(|c: char| c.is_ascii_digit()) {
                    return Err(format!("bad output `{spec}` (WxH@SCALE)"));
                } else {
                    options.screenshot_output = Some(spec);
                }
            }
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            other => options.rest.push(other.to_owned()),
        }
    }
    Ok(options)
}

/// The default outputs of the command line: one at scale 1 and one at 1.5.
fn default_cli_outputs() -> Vec<RigOutput> {
    vec![
        RigOutput {
            width: 1280,
            height: 720,
            scale: 1.0,
        },
        RigOutput {
            width: 1920,
            height: 1080,
            scale: 1.5,
        },
    ]
}

fn rig_options(workspace_root: &Path, cli: &CliOptions) -> RigOptions {
    let mut options = RigOptions::new(workspace_root);
    options.outputs = if cli.outputs.is_empty() {
        default_cli_outputs()
    } else {
        cli.outputs.clone()
    };
    options.hyprland = !cli.no_hyprland;
    options.dbus = !cli.no_dbus;
    if let Some(renderer) = &cli.renderer {
        options.renderer = renderer.clone();
    }
    if let Some(instance) = &cli.instance {
        options.instance = instance.clone();
    }
    options
}

/// `cargo xtask rig <start | stop | status | screenshot | exec | run>`.
pub fn run_cli(args: &[String], workspace_root: &Path) -> ExitCode {
    let Some((command, rest)) = args.split_first() else {
        eprint!("{RIG_USAGE}");
        return ExitCode::from(2);
    };
    let cli = match parse_cli(rest) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("xtask rig: {error}\n\n{RIG_USAGE}");
            return ExitCode::from(2);
        }
    };
    let options = rig_options(workspace_root, &cli);
    match command.as_str() {
        "run" => {
            let Some((program, arguments)) = cli.rest.split_first() else {
                eprintln!("xtask rig run: no command given (`rig run -- <command...>`)");
                return ExitCode::from(2);
            };
            run_in_rig(&options, program, arguments)
        }
        "exec" => {
            let Some((program, arguments)) = cli.rest.split_first() else {
                eprintln!("xtask rig exec: no command given (`rig exec -- <command...>`)");
                return ExitCode::from(2);
            };
            match Rig::attach(&options) {
                Ok(rig) => {
                    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
                    let status = rig.run(&OsString::from(program), &arguments);
                    rig.detach();
                    exit_code_of(status, "exec")
                }
                Err(error) => {
                    eprintln!("xtask rig exec: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        "start" => start(&options, cli.foreground),
        "stop" => match Rig::attach(&options) {
            Ok(rig) => match rig.stop() {
                Ok(()) => {
                    println!("rig stopped");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("xtask rig stop: {error}");
                    ExitCode::FAILURE
                }
            },
            Err(_) => {
                // No state: still end leftovers of the runtime directory.
                match teardown_runtime_dir(&options.runtime_dir(), &mut []) {
                    Ok(()) => {
                        println!("rig stopped (it was not running)");
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("xtask rig stop: {error}");
                        ExitCode::FAILURE
                    }
                }
            }
        },
        "status" => status(&options),
        "screenshot" => {
            let Some(file) = cli.rest.first() else {
                eprintln!("xtask rig screenshot: no file given");
                return ExitCode::from(2);
            };
            match Rig::attach(&options) {
                Ok(rig) => {
                    let result = rig.screenshot(cli.screenshot_output.as_deref(), Path::new(file));
                    rig.detach();
                    match result {
                        Ok(()) => {
                            println!("{file}");
                            ExitCode::SUCCESS
                        }
                        Err(error) => {
                            eprintln!("xtask rig screenshot: {error}");
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(error) => {
                    eprintln!("xtask rig screenshot: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        "__watch" => watch(&options),
        "help" | "--help" | "-h" => {
            print!("{RIG_USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("xtask rig: unknown command `{other}`\n\n{RIG_USAGE}");
            ExitCode::from(2)
        }
    }
}

fn print_env(rig: &Rig) {
    for (key, value) in &rig.base_env {
        println!("{}={}", key.to_string_lossy(), value.to_string_lossy());
    }
    for name in rig.outputs() {
        println!("# output {name}");
    }
}

fn start(options: &RigOptions, foreground: bool) -> ExitCode {
    let rig = match Rig::start(options) {
        Ok(rig) => rig,
        Err(error) => {
            eprintln!("xtask rig start: {error}");
            return ExitCode::FAILURE;
        }
    };
    print_env(&rig);
    if !foreground {
        rig.detach();
        return ExitCode::SUCCESS;
    }
    // Foreground: a watchdog child tears the rig down when this process
    // ends, which SIGINT or SIGTERM does (this crate installs no handlers).
    let watchdog = match spawn_watchdog(options) {
        Ok(watchdog) => watchdog,
        Err(error) => {
            eprintln!("xtask rig start: {error}");
            return ExitCode::FAILURE;
        }
    };
    rig.detach();
    eprintln!("rig running; stop it with ^C, SIGTERM or `cargo xtask rig stop`");
    let _watchdog = watchdog;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// Starts `<this program> rig __watch` with a pipe on its stdin: when this
/// process ends, however it ends, the pipe closes and the watchdog stops
/// the rig. Keep the returned child alive as long as the rig should run.
fn spawn_watchdog(options: &RigOptions) -> io::Result<Child> {
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .arg("rig")
        .arg("__watch")
        .arg("--instance")
        .arg(&options.instance)
        .current_dir(&options.workspace_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .process_group(0);
    // The workspace root comes from the program's own manifest directory;
    // the instance names the rig.
    command.spawn()
}

/// The watchdog: waits for EOF on stdin, then tears the rig down.
fn watch(options: &RigOptions) -> ExitCode {
    let mut buffer = [0u8; 64];
    let mut stdin = io::stdin();
    while matches!(stdin.read(&mut buffer), Ok(n) if n > 0) {}
    let result = match Rig::attach(options) {
        Ok(rig) => rig.stop(),
        Err(_) => teardown_runtime_dir(&options.runtime_dir(), &mut []),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask rig watchdog: {error}");
            ExitCode::FAILURE
        }
    }
}

fn status(options: &RigOptions) -> ExitCode {
    let rig = match Rig::attach(options) {
        Ok(rig) => rig,
        Err(error) => {
            println!("not running ({error})");
            return ExitCode::FAILURE;
        }
    };
    let alive = rig.is_alive();
    println!(
        "{} (runtime directory {}, WAYLAND_DISPLAY={})",
        if alive { "running" } else { "not responding" },
        rig.runtime_dir().display(),
        rig.wayland_display()
    );
    println!("processes: {}", processes_of(rig.runtime_dir()).len());
    if alive && rig.hyprland_signature.is_some() {
        match rig.hyprctl(&["monitors"]) {
            Ok(output) => print!("{}", String::from_utf8_lossy(&output.stdout)),
            Err(error) => println!("hyprctl: {error}"),
        }
    }
    rig.detach();
    if alive {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn exit_code_of(status: io::Result<ExitStatus>, what: &str) -> ExitCode {
    match status {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from),
        Err(error) => {
            eprintln!("xtask rig {what}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_in_rig(options: &RigOptions, program: &str, arguments: &[String]) -> ExitCode {
    let rig = match Rig::start(options) {
        Ok(rig) => rig,
        Err(error) => {
            eprintln!("xtask rig run: {error}");
            return ExitCode::FAILURE;
        }
    };
    // ^C ends this process: the watchdog then stops the rig.
    let watchdog = spawn_watchdog(options);
    if let Err(error) = &watchdog {
        eprintln!("xtask rig run: no watchdog ({error}); ^C would leave the rig running");
    }
    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
    let status = rig.run(&OsString::from(program), &arguments);
    if let Err(error) = rig.stop() {
        eprintln!("xtask rig run: stopping the rig failed: {error}");
    }
    if let Ok(mut watchdog) = watchdog {
        drop(watchdog.stdin.take());
        let _ = watchdog.wait();
    }
    exit_code_of(status, "run")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OsString::from(*value)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn the_override_wins_without_looking_at_the_path() {
        let found = find_program_with(
            "labwc",
            "HYPERTK_RIG_LABWC",
            lookup(&[("HYPERTK_RIG_LABWC", "/opt/labwc"), ("PATH", "/usr/bin")]),
        );
        assert_eq!(found, Some(PathBuf::from("/opt/labwc")));
    }

    #[test]
    fn programs_are_found_in_path_order() {
        // `sh` exists in one of the usual places on every system with a shell.
        let found = find_program_with(
            "sh",
            "HYPERTK_RIG_SH",
            lookup(&[("PATH", "/nonexistent-directory:/bin:/usr/bin")]),
        )
        .expect("a POSIX shell");
        assert!(found.ends_with("sh"));
        assert!(found.starts_with("/bin") || found.starts_with("/usr/bin"));
    }

    #[test]
    fn a_missing_program_is_none() {
        assert_eq!(
            find_program_with(
                "no-such-program-xyz",
                "UNSET_VAR",
                lookup(&[("PATH", "/bin:/usr/bin")])
            ),
            None
        );
        assert_eq!(find_program_with("sh", "UNSET_VAR", lookup(&[])), None);
    }

    #[test]
    fn an_empty_override_is_ignored() {
        let found = find_program_with(
            "sh",
            "HYPERTK_RIG_SH",
            lookup(&[("HYPERTK_RIG_SH", ""), ("PATH", "/bin:/usr/bin")]),
        );
        assert!(found.is_some());
    }

    #[test]
    fn find_program_reads_the_process_environment() {
        // PATH is set whenever cargo runs the tests.
        assert!(find_program("sh", "HYPERTK_RIG_SH_TEST_UNSET").is_some());
    }

    #[test]
    fn rig_run_needs_a_command() {
        let args = vec!["run".to_owned(), "--".to_owned()];
        assert_eq!(run_cli(&args, Path::new("/nonexistent")), ExitCode::from(2));
        let args = vec!["exec".to_owned()];
        assert_eq!(run_cli(&args, Path::new("/nonexistent")), ExitCode::from(2));
    }

    #[test]
    fn unknown_rig_commands_and_options_fail_with_usage() {
        for args in [vec!["frobnicate"], vec!["start", "--bogus"], vec![]] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert_eq!(run_cli(&args, Path::new("/nonexistent")), ExitCode::from(2));
        }
    }

    #[test]
    fn rig_options_default_to_one_full_hd_output() {
        let options = RigOptions::new(Path::new("/w"));
        assert_eq!(options.outputs.len(), 1);
        assert_eq!(
            (options.outputs[0].width, options.outputs[0].height),
            (1920, 1080)
        );
        assert!(options.hyprland && options.dbus);
        assert_eq!(options.renderer, "gles2");
        assert_eq!(options.state_dir(), Path::new("/w/target/rig/default"));
    }

    #[test]
    fn the_runtime_dir_is_short_and_per_instance() {
        let mut options = RigOptions::new(Path::new("/a/very/long/workspace/path/that/goes/on"));
        let first = options.runtime_dir();
        // /tmp/htkr-XXXXXXXX: Hyprland adds /hypr/<61 bytes>/.socket2.sock
        // (80 bytes) and the sum must stay under 108.
        assert_eq!(first.as_os_str().len(), "/tmp/htkr-".len() + 8);
        assert!(first.as_os_str().len() + 80 < 108);
        options.instance = "e2e".into();
        assert_ne!(options.runtime_dir(), first);
        assert_eq!(options.runtime_dir(), options.clone().runtime_dir());
    }

    #[test]
    fn fnv1a_matches_the_reference_values() {
        // FNV-1a 64 test vectors (the specification's examples).
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn monitor_rules_place_outputs_left_to_right_in_logical_pixels() {
        let rules = monitor_rules(&default_cli_outputs());
        assert_eq!(
            rules,
            [
                "hl.monitor({ output = \"HTK-1\", mode = \"1280x720@60\", position = \"0x0\", scale = 1 })",
                "hl.monitor({ output = \"HTK-2\", mode = \"1920x1080@60\", position = \"1280x0\", scale = 1.5 })",
            ]
        );
        let config = hyprland_config(&default_cli_outputs());
        assert!(config.contains("WAYLAND-1\", disabled = true"));
        assert!(config.contains("animations = { enabled = false }"));
    }

    #[test]
    fn monitors_are_matched_by_name_mode_and_scale() {
        let outputs = default_cli_outputs();
        let json = r#"[
            {"name": "HTK-1", "width": 1280, "height": 720, "scale": 1.00},
            {"name": "HTK-2", "width": 1920, "height": 1080, "scale": 1.50}
        ]"#;
        assert!(monitors_match(json, &outputs));
        let wrong_scale = json.replace("1.50", "1.00");
        assert!(!monitors_match(&wrong_scale, &outputs));
        assert!(!monitors_match("[]", &outputs));
        assert!(!monitors_match("not json", &outputs));
    }

    #[test]
    fn session_variables_never_pass_through() {
        let vars = [
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("DISPLAY", ":0"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/x"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "sig"),
            ("HOME", "/nonexistent-home"),
            ("VK_DRIVER_FILES", "/icd.json"),
            ("RUST_LOG", "debug"),
            ("CARGO_TARGET_DIR", "/t"),
            ("HYPERTK_TEST_REAL_GPU", "1"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env = passthrough_env(vars.into_iter());
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.to_str().unwrap()).collect();
        assert_eq!(
            keys,
            [
                "VK_DRIVER_FILES",
                "RUST_LOG",
                "CARGO_TARGET_DIR",
                "HYPERTK_TEST_REAL_GPU"
            ]
        );
    }

    #[test]
    fn cli_options_are_parsed() {
        let args: Vec<String> = [
            "--renderer",
            "vulkan",
            "--instance",
            "x",
            "--output",
            "800x600@2",
            "--no-dbus",
        ]
        .map(str::to_owned)
        .to_vec();
        let cli = parse_cli(&args).unwrap();
        assert_eq!(cli.renderer.as_deref(), Some("vulkan"));
        assert_eq!(cli.instance.as_deref(), Some("x"));
        assert!(cli.no_dbus && !cli.no_hyprland && !cli.foreground);
        assert_eq!(
            cli.outputs,
            [RigOutput {
                width: 800,
                height: 600,
                scale: 2.0
            }]
        );
        let shot: Vec<String> = ["--output", "HTK-2", "shot.png"]
            .map(str::to_owned)
            .to_vec();
        let cli = parse_cli(&shot).unwrap();
        assert_eq!(cli.screenshot_output.as_deref(), Some("HTK-2"));
        assert_eq!(cli.rest, ["shot.png"]);
        let run: Vec<String> = ["--", "cargo", "--output", "x"].map(str::to_owned).to_vec();
        assert_eq!(parse_cli(&run).unwrap().rest, ["cargo", "--output", "x"]);
        assert!(parse_cli(&["--output".to_owned(), "0x5".to_owned()]).is_err());
    }

    #[test]
    fn env_files_round_trip() {
        let env = parse_env("A=1\nB=x=y\n\nnot a pair\n");
        assert_eq!(
            env,
            [
                (OsString::from("A"), OsString::from("1")),
                (OsString::from("B"), OsString::from("x=y"))
            ]
        );
    }

    #[test]
    fn the_own_process_is_running_and_not_a_rig_process() {
        assert!(is_running(std::process::id()));
        assert!(!is_running(u32::MAX));
        assert!(processes_of(Path::new("/nonexistent-rig-dir")).is_empty());
    }
}
