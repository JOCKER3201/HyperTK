//! HyperTK, no upstream counterpart: the nested test compositor
//! (ARCHITECTURE.md section 16), replacing the QML shell's
//! `tools/nested.sh`.
//!
//! A private environment: a short runtime directory under `/tmp` (Unix
//! socket paths are limited to 108 bytes, and HyperWM puts its sockets in
//! `hyperwm/<instance signature>/` below it), a temporary `HOME` and
//! `XDG_CONFIG_HOME` under the workspace's `target/rig/<instance>/`,
//! `env_clear()` for every child, a private `dbus-daemon` with a session
//! configuration written by the rig, private settings directories
//! (`HYPERDE_CONFIG_DIR`, `HYPERDE_STATE_DIR` and `HYPERDE_DEFAULTS_DIR`
//! of every child, so that no program of the rig reads or writes a
//! settings file of the user or packaged defaults installed on the
//! machine), HyperWM's configuration written as `hyperwm.lua` into the
//! private configuration directory (the outputs' monitor rules, no
//! animations, no Xwayland, no dialog check, no watchdog warning; the
//! private defaults directory holds a comments-only `hyperwm.lua`, so the
//! built-in values apply below it), a headless labwc
//! (`WLR_BACKENDS=headless`, the renderer chosen by an option, a private
//! configuration) as the parent and HyperWM nested in it
//! (`LIBSEAT_BACKEND=seatd` with `SEATD_SOCK` naming a socket that does not
//! exist, no systemd notification), outputs created through `hyperctl
//! output create headless`. A rig whose programs still use dconf (the
//! shell's GTK bridge writes GNOME's keys there) asks for
//! `hypertk-dconf-service` on the private bus with [`RigOptions::dconf`];
//! no other rig starts it.
//!
//! Programs are found through `$HYPERTK_RIG_LABWC`, `$HYPERTK_RIG_HYPERWM`,
//! `$HYPERTK_RIG_HYPERCTL` (else next to the `hyperwm` binary),
//! `$HYPERTK_RIG_DBUS_DAEMON`, `$HYPERTK_RIG_DCONF_SERVICE` (else next to
//! the running program in cargo's target directory) and
//! `$HYPERTK_RIG_DCONF` (both only with [`RigOptions::dconf`]),
//! `$HYPERTK_RIG_GRIM`, else `PATH`. The rig never builds HyperWM. In place
//! of `hyperwm`, [`RigOptions::compositor`] nests another program that is
//! HyperWM inside (such as a shell binary linking HyperWM's compositor): it
//! gets the same configuration, environment protection, waits and outputs,
//! with [`RigOptions::compositor_env`] added, and hyperctl then comes from
//! `$HYPERTK_RIG_HYPERCTL`, else `PATH`. A dialog
//! program from [`RigOptions::dialog`] or `$HYPERTK_RIG_HYPERWM_DIALOG`
//! (such as `hyper-dialog`) is offered to HyperWM as `hyperwm-dialog`
//! through a symlink in `<state>/bin`, which leads the children's `PATH`.
//! The user's session and files are never touched: no variable of the
//! caller reaches a child except the ones [`Rig::client_env`] names.
//!
//! Known pitfalls, handled here:
//!
//! - HyperWM always runs nested inside the private labwc. It tries a DRM
//!   session through libseat before its Wayland backend, so `SEATD_SOCK`
//!   points at a socket that does not exist: opening the seat fails and it
//!   never reaches a DRM device, a VT or logind.
//! - HyperWM's Wayland backend needs dmabuf buffers from its parent; labwc
//!   on pixman offers `wl_shm` only, so that combination is refused.
//! - HyperWM reports missing packaged defaults as a configuration error
//!   (and a load with errors and no bind gets emergency binds), so the
//!   rig's defaults directory always holds a `hyperwm.lua`, even an empty
//!   one.
//! - In case the nested window's first configure from labwc overrides the
//!   mode the configuration gave, the rig asks HyperWM to `reload` its
//!   configuration once a second until the outputs match; a plain run has
//!   not needed it so far (a precaution, not an observed failure).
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
    /// Outputs (default: one 1920×1080 at scale 1). With HyperWM they are
    /// headless outputs named `HTK-1`, `HTK-2`, ... placed left to right.
    pub outputs: Vec<RigOutput>,
    /// Nest HyperWM in labwc (`false`: the clients talk to labwc itself).
    pub hyperwm: bool,
    /// Start a private session bus (`DBUS_SESSION_BUS_ADDRESS` of every
    /// child).
    pub dbus: bool,
    /// Start `hypertk-dconf-service` on the private bus as the dconf
    /// writer of the rig's private user database (needs [`Self::dbus`]),
    /// for a rig whose programs still use dconf, such as the shell's GTK
    /// bridge. Off by default: HyperWM and HyperDE keep their settings in
    /// Lua files.
    pub dconf: bool,
    /// The program HyperWM runs as `hyperwm-dialog` (such as
    /// `hyper-dialog`); `None` falls back to `$HYPERTK_RIG_HYPERWM_DIALOG`,
    /// and without either HyperWM finds no dialog program.
    pub dialog: Option<PathBuf>,
    /// Seconds to wait for each compositor's socket.
    pub startup_timeout_secs: u64,
    /// labwc's renderer (`WLR_RENDERER`: `gles2`, `vulkan` or `pixman`).
    pub renderer: String,
    /// The instance name: its state lives in `target/rig/<instance>/`, and
    /// its runtime directory is derived from that path, so instances with
    /// different names run side by side.
    pub instance: String,
    /// The program nested in labwc in place of `hyperwm` (with
    /// [`RigOptions::hyperwm`] true): everything the rig does for HyperWM
    /// applies to it, and hyperctl comes from `$HYPERTK_RIG_HYPERCTL`, else
    /// `PATH`. `None`: HyperWM itself.
    pub compositor: Option<PathBuf>,
    /// Variables added to the compositor's environment after the rig's base
    /// environment. The protection variables ([`PROTECTED_ENV`] and
    /// `HYPERWM_NO_SD_*`) are applied after them; an entry naming one is
    /// refused before anything starts.
    pub compositor_env: Vec<(OsString, OsString)>,
    /// Lua code appended to the rig's `hyperwm.lua` after its own settings,
    /// in HyperWM's API (`hyperwm.config{ general = { gaps_in = 4 } }`,
    /// `hyperwm.bind{...}`, `hyperwm.add("monitors", {...})`). Needs
    /// HyperWM.
    pub hyperwm_lua: String,
    /// dconf keys (absolute paths) and GVariant text values, written in
    /// order into the rig's private dconf database before the compositor
    /// starts. Needs [`Self::dconf`].
    pub dconf_keys: Vec<(String, String)>,
    /// The state directory; `None`: `target/rig/<instance>` of the
    /// workspace. The runtime directory is derived from it either way.
    pub state_dir: Option<PathBuf>,
    /// The settings directory of every child (`HYPERDE_CONFIG_DIR`), where
    /// the rig writes `hyperwm.lua` before the compositor starts; files the
    /// caller put there first (`hyper-shell.lua`, modules) stay. `None`:
    /// `<state>/hyperde/config`, emptied at every start.
    pub config_dir: Option<PathBuf>,
    /// The settings state directory of every child (`HYPERDE_STATE_DIR`:
    /// the shell's state file). `None`:
    /// `<state>/hyperde/state`, emptied at every start.
    pub settings_state_dir: Option<PathBuf>,
    /// The packaged defaults directory of every child
    /// (`HYPERDE_DEFAULTS_DIR`); one given here should hold a
    /// `hyperwm.lua`, since HyperWM reports missing defaults as an error.
    /// `None`: `<state>/hyperde/defaults`, made at every start with a
    /// comments-only `hyperwm.lua` (the built-in values apply).
    pub defaults_dir: Option<PathBuf>,
}

impl RigOptions {
    /// One 1920×1080 output, HyperWM, a private bus without a dconf
    /// writer, 20 s timeout, labwc on `gles2`, instance `default`, no other
    /// compositor, no extra environment or configuration, the default
    /// state and settings directories.
    pub fn new(workspace_root: &Path) -> RigOptions {
        RigOptions {
            workspace_root: workspace_root.to_owned(),
            outputs: vec![RigOutput {
                width: 1920,
                height: 1080,
                scale: 1.0,
            }],
            hyperwm: true,
            dbus: true,
            dconf: false,
            dialog: None,
            startup_timeout_secs: 20,
            renderer: "gles2".to_owned(),
            instance: "default".to_owned(),
            compositor: None,
            compositor_env: Vec::new(),
            hyperwm_lua: String::new(),
            dconf_keys: Vec::new(),
            state_dir: None,
            config_dir: None,
            settings_state_dir: None,
            defaults_dir: None,
        }
    }

    /// [`RigOptions::state_dir`] when set, else `target/rig/<instance>` of
    /// the workspace.
    pub fn state_dir(&self) -> PathBuf {
        if let Some(dir) = &self.state_dir {
            return dir.clone();
        }
        self.workspace_root
            .join("target")
            .join("rig")
            .join(&self.instance)
    }

    /// [`RigOptions::config_dir`] when set, else `<state>/hyperde/config`.
    pub fn config_dir(&self) -> PathBuf {
        self.config_dir
            .clone()
            .unwrap_or_else(|| self.state_dir().join("hyperde").join("config"))
    }

    /// [`RigOptions::settings_state_dir`] when set, else
    /// `<state>/hyperde/state`.
    pub fn settings_state_dir(&self) -> PathBuf {
        self.settings_state_dir
            .clone()
            .unwrap_or_else(|| self.state_dir().join("hyperde").join("state"))
    }

    /// [`RigOptions::defaults_dir`] when set, else
    /// `<state>/hyperde/defaults`.
    pub fn defaults_dir(&self) -> PathBuf {
        self.defaults_dir
            .clone()
            .unwrap_or_else(|| self.state_dir().join("hyperde").join("defaults"))
    }

    /// The runtime directory: `/tmp/htkr-<8 hex digits of the state
    /// directory's FNV-1a hash>`, short enough for HyperWM's sockets.
    ///
    /// A `sun_path` holds 108 bytes. HyperWM's instance signature is
    /// `<commit hash>_<seconds>_<random>`, at most 22 bytes while HyperWM
    /// builds without a commit hash, so its event socket
    /// `/tmp/htkr-XXXXXXXX/hyperwm/<signature>/.socket2.sock` takes at most
    /// 63 bytes; a full 40-digit commit hash would make it 103.
    pub fn runtime_dir(&self) -> PathBuf {
        let hash = fnv1a(self.state_dir().as_os_str().as_bytes());
        PathBuf::from(format!(
            "/tmp/htkr-{:08x}",
            hash as u32 ^ (hash >> 32) as u32
        ))
    }
}

/// The name of the `index`th output (0-based) of a rig with HyperWM.
pub fn output_name(index: usize) -> String {
    format!("HTK-{}", index + 1)
}

/// The file in the state directory that holds a started rig's client
/// environment (`KEY=value` lines), read by [`Rig::attach`].
const CLIENT_ENV_FILE: &str = "client.env";
/// The file that lists a started rig's output names, one per line.
const OUTPUTS_FILE: &str = "outputs";
/// The file that holds labwc's socket name, for [`Rig::parent_env`] of an
/// attached rig.
const PARENT_DISPLAY_FILE: &str = "parent-display";
/// The child the nested compositor runs as (HyperWM or
/// [`RigOptions::compositor`]); its output goes to `hyperwm.out`.
const COMPOSITOR_CHILD: &str = "HyperWM";
/// The variables that keep a nested compositor inside the rig, applied
/// after [`RigOptions::compositor_env`]: labwc's display, a seat that cannot
/// open (`LIBSEAT_BACKEND=seatd` with a `SEATD_SOCK` that does not exist),
/// a Wayland session, the private runtime directory, `HOME` and bus.
/// `HYPERWM_NO_SD_*` (no systemd notification or variables) is protected
/// too.
pub const PROTECTED_ENV: &[&str] = &[
    "WAYLAND_DISPLAY",
    "LIBSEAT_BACKEND",
    "SEATD_SOCK",
    "XDG_SESSION_TYPE",
    "XDG_RUNTIME_DIR",
    "HOME",
    "DBUS_SESSION_BUS_ADDRESS",
];
/// HyperWM's main settings file in the configuration directory.
pub const HYPERWM_CONFIG_FILE: &str = "hyperwm.lua";
/// The options the rig sets besides the outputs, as a `hyperwm.config{...}`
/// call: no animations (screenshots must not catch a surface half way in),
/// no Xwayland, no check for a dialog program and no watchdog warning
/// (neither may cover a screenshot).
const RIG_OPTIONS_LUA: &str = "\
hyperwm.config{
  animations = { enabled = false },
  xwayland = { enabled = false },
  misc = { disable_dialog_check = true, disable_watchdog_warning = true },
}
";
/// The comments-only `hyperwm.lua` of the rig's own defaults directory.
const EMPTY_DEFAULTS_LUA: &str = "\
-- The test rig's packaged defaults for HyperWM: none, so the built-in
-- values apply below the rig's hyperwm.lua.
";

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
    /// Whether the dconf writer runs ([`RigOptions::dconf`]).
    dconf: bool,
    instance_signature: Option<String>,
    hyperctl: Option<PathBuf>,
    outputs: Vec<String>,
    /// The client environment, without the variables passed through from
    /// the caller (those are added by [`Rig::client_env`]).
    base_env: Vec<(OsString, OsString)>,
    /// labwc's socket name (`WAYLAND_DISPLAY` of the nested compositor).
    parent_display: Option<String>,
    /// The compositor's exit status, once [`Rig::wait_compositor`] saw it.
    compositor_exit: Option<ExitStatus>,
    /// Direct children in start order: dbus-daemon, the dconf writer (with
    /// [`RigOptions::dconf`]), labwc, HyperWM (or
    /// [`RigOptions::compositor`]).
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
        check_options(options)?;
        let labwc = require("labwc", "HYPERTK_RIG_LABWC")?;
        let hyperwm = match (&options.compositor, options.hyperwm) {
            (_, false) => None,
            (Some(compositor), true) => {
                if !is_executable_file(compositor) {
                    return Err(not_found(&format!(
                        "the compositor {} (RigOptions::compositor)",
                        compositor.display()
                    )));
                }
                Some(compositor.clone())
            }
            (None, true) => Some(find_program("hyperwm", "HYPERTK_RIG_HYPERWM").ok_or_else(
                || {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "hyperwm not found (set HYPERTK_RIG_HYPERWM)",
                    )
                },
            )?),
        };
        let hyperctl = match (&hyperwm, &options.compositor) {
            (Some(_), Some(_)) => Some(
                find_program("hyperctl", "HYPERTK_RIG_HYPERCTL").ok_or_else(|| {
                    not_found("hyperctl (set HYPERTK_RIG_HYPERCTL, or put it in PATH)")
                })?,
            ),
            (Some(hyperwm), None) => Some(find_hyperctl(hyperwm).ok_or_else(|| {
                not_found("hyperctl (set HYPERTK_RIG_HYPERCTL, or put it next to hyperwm)")
            })?),
            (None, _) => None,
        };
        let dbus_daemon = if options.dbus {
            Some(require("dbus-daemon", "HYPERTK_RIG_DBUS_DAEMON")?)
        } else {
            None
        };
        let (dconf_service, dconf) = if options.dconf {
            (
                Some(find_dconf_service().ok_or_else(|| {
                    not_found(
                        "hypertk-dconf-service (set HYPERTK_RIG_DCONF_SERVICE, build it with \
                         `cargo build -p hypertk-dconf`, or put it in PATH)",
                    )
                })?),
                Some(require("dconf", "HYPERTK_RIG_DCONF")?),
            )
        } else {
            (None, None)
        };
        let dialog = match &hyperwm {
            Some(_) => options.dialog.clone().or_else(|| {
                std::env::var_os("HYPERTK_RIG_HYPERWM_DIALOG")
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from)
            }),
            None => None,
        };

        let state_dir = options.state_dir();
        let runtime_dir = options.runtime_dir();
        teardown_runtime_dir(&runtime_dir, &mut [], None)?;
        fs::DirBuilder::new().mode(0o700).create(&runtime_dir)?;

        let mut rig = Rig {
            runtime_dir: runtime_dir.clone(),
            state_dir: state_dir.clone(),
            wayland_display: String::new(),
            dbus_address: None,
            dconf: options.dconf,
            instance_signature: None,
            hyperctl,
            outputs: Vec::new(),
            base_env: Vec::new(),
            parent_display: None,
            compositor_exit: None,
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
        let bin = state_dir.join("bin");
        if bin.exists() {
            fs::remove_dir_all(&bin)?;
        }
        if let Some(dialog) = &dialog {
            // A symlink, not a copy: the program keeps its own path (and
            // a rebuild is picked up without restarting the rig).
            let target = fs::canonicalize(dialog).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("the hyperwm-dialog program {}: {e}", dialog.display()),
                )
            })?;
            fs::create_dir_all(&bin)?;
            std::os::unix::fs::symlink(target, bin.join("hyperwm-dialog"))?;
        }
        let settings = prepare_settings_dirs(options)?;
        if hyperwm.is_some() {
            write_atomic(
                &settings.config.join(HYPERWM_CONFIG_FILE),
                &hyperwm_config(options),
            )?;
        }
        rig.base_env = base_env(&home, &runtime_dir, &rig.client_path());
        rig.base_env.extend(settings.env());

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

        if let (Some(dconf_service), Some(dconf)) = (dconf_service, dconf) {
            // The dconf writer on the private bus; its user database is
            // `$XDG_CONFIG_HOME/dconf/user` of the private HOME.
            rig.spawn("dconf-service", Command::new(dconf_service), &[])?;
            let env = rig.base_env.clone();
            // The first write also waits for the writer to own its name;
            // without keys of the caller a key of the rig's own serves as
            // the probe.
            let probe = options.dconf_keys.first().cloned().unwrap_or_else(|| {
                (
                    "/org/hyperde/hypertk-rig/ready".to_owned(),
                    "true".to_owned(),
                )
            });
            let mut last_error = String::new();
            let ready = rig.wait_for("dconf-service", timeout, || {
                match dconf_write(&dconf, &env, &probe.0, &probe.1) {
                    Ok(()) => Some(()),
                    Err(e) => {
                        last_error = e.to_string();
                        None
                    }
                }
            });
            ready.map_err(|e| io::Error::new(e.kind(), format!("{e} (last: {last_error})")))?;
            for (key, value) in options.dconf_keys.iter().skip(1) {
                dconf_write(&dconf, &env, key, value)?;
            }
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

        if let Some(hyperwm) = hyperwm {
            // No --config: HyperWM reads `$HYPERDE_CONFIG_DIR/hyperwm.lua`
            // (written above) over the rig's defaults directory.
            let protection = rig.protection_env(&labwc_display);
            let env = compositor_env(&options.compositor_env, &protection)?;
            rig.spawn_env(COMPOSITOR_CHILD, Command::new(hyperwm), &env)?;
            let signature = rig.wait_for(COMPOSITOR_CHILD, timeout, || {
                let entries = fs::read_dir(runtime_dir.join("hyperwm")).ok()?;
                entries.flatten().find_map(|entry| {
                    let socket = entry.path().join(".socket.sock");
                    socket_accepts(&socket)
                        .then(|| entry.file_name().to_string_lossy().into_owned())
                })
            })?;
            let display = rig.wait_for(COMPOSITOR_CHILD, timeout, || {
                newest_wayland_socket(&runtime_dir, std::slice::from_ref(&labwc_display))
            })?;
            rig.instance_signature = Some(signature.clone());
            rig.base_env
                .push(("HYPERWM_INSTANCE_SIGNATURE".into(), signature.into()));
            rig.wayland_display = display;
            rig.create_outputs(&options.outputs, timeout)?;
        } else {
            rig.wayland_display = labwc_display.clone();
        }
        rig.parent_display = Some(labwc_display);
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
    /// `HYPERWM_INSTANCE_SIGNATURE`, `PATH` (the caller's, with hyperctl's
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

    /// Runs `hyperctl` with `args` in the rig and returns its output.
    pub fn hyperctl(&self, args: &[&str]) -> io::Result<Output> {
        let hyperctl = self
            .hyperctl
            .as_ref()
            .ok_or_else(|| io::Error::other("the rig runs without HyperWM"))?;
        let output = self
            .command(hyperctl)
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        Ok(output)
    }

    /// The rig's settings directory (`HYPERDE_CONFIG_DIR` of its children),
    /// which holds HyperWM's `hyperwm.lua`.
    pub fn config_dir(&self) -> PathBuf {
        self.base_var("HYPERDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    /// The rig's settings state directory (`HYPERDE_STATE_DIR`).
    pub fn settings_state_dir(&self) -> PathBuf {
        self.base_var("HYPERDE_STATE_DIR")
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    /// The rig's packaged defaults directory (`HYPERDE_DEFAULTS_DIR`).
    pub fn defaults_dir(&self) -> PathBuf {
        self.base_var("HYPERDE_DEFAULTS_DIR")
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    /// HyperWM's main settings file, `<config dir>/hyperwm.lua`.
    pub fn hyperwm_config_path(&self) -> PathBuf {
        self.config_dir().join(HYPERWM_CONFIG_FILE)
    }

    /// The text of [`Rig::hyperwm_config_path`] (empty when it is
    /// missing).
    pub fn read_hyperwm_config(&self) -> io::Result<String> {
        match fs::read_to_string(self.hyperwm_config_path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            other => other,
        }
    }

    /// Replaces HyperWM's `hyperwm.lua` with `text`, atomically (a
    /// temporary file in the same directory, renamed over it). HyperWM's
    /// watcher reloads its configuration by itself and posts
    /// `configreloaded>>` on its event socket; a value it refuses shows up
    /// in `hyperctl configerrors` as `<file>:<line>: <message>`.
    pub fn write_hyperwm_config(&self, text: &str) -> io::Result<()> {
        write_atomic(&self.hyperwm_config_path(), text)
    }

    /// Appends `lua` (whole statements, such as `hyperwm.config{ general =
    /// { gaps_in = 4 } }`) to HyperWM's `hyperwm.lua`, as
    /// [`Rig::write_hyperwm_config`] writes it; a later write of the same
    /// option in the file wins.
    pub fn append_hyperwm_config(&self, lua: &str) -> io::Result<()> {
        let mut text = self.read_hyperwm_config()?;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(lua);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        self.write_hyperwm_config(&text)
    }

    /// Writes `gvariant_text` (GVariant text format, as `dconf write`
    /// takes it: `true`, `'text'`) to the absolute dconf `key` in the rig's
    /// private user database through the `dconf` program
    /// (`$HYPERTK_RIG_DCONF`, else `PATH`) and the rig's dconf writer
    /// (only with [`RigOptions::dconf`]).
    pub fn write_dconf(&self, key: &str, gvariant_text: &str) -> io::Result<()> {
        self.require_dconf()?;
        let dconf = require("dconf", "HYPERTK_RIG_DCONF")?;
        dconf_write(&dconf, &self.client_env(), key, gvariant_text)
    }

    /// Reads the absolute dconf `key` from the rig's private user database
    /// with `dconf read`: its value in GVariant text format, or an empty
    /// string when the key is not set (only with [`RigOptions::dconf`]).
    pub fn read_dconf(&self, key: &str) -> io::Result<String> {
        self.require_dconf()?;
        let dconf = require("dconf", "HYPERTK_RIG_DCONF")?;
        let output = self
            .command(&dconf)
            .arg("read")
            .arg(key)
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(io::Error::other(format!(
                "dconf read {key} failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }

    /// A variable of the rig's own environment.
    fn base_var(&self, key: &str) -> Option<OsString> {
        self.base_env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    fn require_dconf(&self) -> io::Result<()> {
        if self.dconf {
            Ok(())
        } else {
            Err(io::Error::other(
                "the rig runs without a dconf writer (RigOptions::dconf, --dconf)",
            ))
        }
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
        let instance_signature = get("HYPERWM_INSTANCE_SIGNATURE");
        let hyperctl = if instance_signature.is_some() {
            find_program("hyperwm", "HYPERTK_RIG_HYPERWM")
                .and_then(|hyperwm| find_hyperctl(&hyperwm))
        } else {
            None
        };
        let outputs = fs::read_to_string(state_dir.join(OUTPUTS_FILE))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let parent_display = fs::read_to_string(state_dir.join(PARENT_DISPLAY_FILE))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|display| !display.is_empty());
        Ok(Rig {
            wayland_display: get("WAYLAND_DISPLAY").unwrap_or_default(),
            dbus_address: get("DBUS_SESSION_BUS_ADDRESS"),
            dconf: options.dconf,
            instance_signature,
            hyperctl,
            outputs,
            base_env,
            runtime_dir,
            state_dir,
            parent_display,
            compositor_exit: None,
            children: Vec::new(),
            owned: false,
            stopped: false,
        })
    }

    /// Stops the rig: SIGTERM to HyperWM, labwc, the dconf writer and the
    /// bus (in that order) and to every other process of the runtime
    /// directory, SIGKILL to what is left after 5 s; then HyperWM's own log
    /// (`<runtime>/hyperwm/<signature>/hyperwm.log`) is copied into the
    /// state directory and the runtime directory is removed.
    pub fn stop(mut self) -> io::Result<()> {
        self.stop_inner()
    }

    fn stop_inner(&mut self) -> io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self.children.reverse();
        let result =
            teardown_runtime_dir(&self.runtime_dir, &mut self.children, Some(&self.state_dir));
        self.children.clear();
        let _ = fs::remove_file(self.state_dir.join(CLIENT_ENV_FILE));
        result
    }

    /// `PATH` for the children: the caller's (or `/usr/bin:/bin`), with
    /// `<state>/bin` (when it holds `hyperwm-dialog`) and hyperctl's
    /// directory first.
    fn client_path(&self) -> OsString {
        let inherited = std::env::var_os("PATH")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
        let mut dirs: Vec<PathBuf> = Vec::new();
        let bin = self.state_dir.join("bin");
        if bin.is_dir() {
            dirs.push(bin);
        }
        if let Some(dir) = self.hyperctl.as_ref().and_then(|p| p.parent()) {
            dirs.push(dir.to_owned());
        }
        dirs.extend(std::env::split_paths(&inherited));
        let mut seen = HashSet::new();
        dirs.retain(|d| seen.insert(d.clone()));
        std::env::join_paths(dirs).unwrap_or(inherited)
    }

    /// Spawns a child of the rig: `env_clear`, the base environment plus
    /// `extra`, stdin from /dev/null, output into the file [`output_log`]
    /// names, its own process group (a terminal's ^C does not reach it),
    /// the state directory as its working directory.
    fn spawn(
        &mut self,
        name: &'static str,
        command: Command,
        extra: &[(&str, &str)],
    ) -> io::Result<()> {
        let extra: Vec<(OsString, OsString)> = extra
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        self.spawn_env(name, command, &extra)
    }

    /// [`Rig::spawn`] with owned variables, applied in order after the base
    /// environment (a later entry wins).
    fn spawn_env(
        &mut self,
        name: &'static str,
        mut command: Command,
        extra: &[(OsString, OsString)],
    ) -> io::Result<()> {
        let log = fs::File::create(self.state_dir.join(output_log(name)))?;
        command
            .env_clear()
            .envs(self.base_env.iter().map(|(k, v)| (k, v)))
            .envs(extra.iter().map(|(k, v)| (k, v)))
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
                    self.state_dir.join(output_log(name)).display()
                )));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "{name} did not become ready within {} s; see {}",
                        timeout.as_secs(),
                        self.state_dir.join(output_log(name)).display()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Creates the headless outputs and waits until HyperWM reports every
    /// output with its configured mode and scale. In case the host's first
    /// configure overrides the configured mode, the rig asks HyperWM once a
    /// second to `reload` its configuration until the outputs match; a plain
    /// run has not needed it so far.
    fn create_outputs(&mut self, outputs: &[RigOutput], timeout: Duration) -> io::Result<()> {
        for index in 0..outputs.len() {
            let name = output_name(index);
            let result = self.hyperctl(&["output", "create", "headless", &name])?;
            if !result.status.success() {
                return Err(io::Error::other(format!(
                    "hyperctl output create headless {name}: {}",
                    String::from_utf8_lossy(&result.stdout).trim()
                )));
            }
            self.outputs.push(name);
        }
        let deadline = Instant::now() + timeout;
        let mut next_reload = Instant::now() + Duration::from_secs(1);
        loop {
            let monitors = self.hyperctl(&["monitors", "-j"])?;
            let text = String::from_utf8_lossy(&monitors.stdout);
            if monitors_match(&text, outputs) {
                return Ok(());
            }
            if Instant::now() >= next_reload {
                let _ = self.hyperctl(&["reload"])?;
                next_reload = Instant::now() + Duration::from_secs(1);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("HyperWM's outputs did not reach the configured modes: {text}"),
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
        fs::write(
            self.state_dir.join(PARENT_DISPLAY_FILE),
            self.parent_display.as_deref().unwrap_or_default(),
        )?;
        fs::write(self.state_dir.join(OUTPUTS_FILE), self.outputs.join("\n"))
    }

    /// The protection variables ([`PROTECTED_ENV`] and `HYPERWM_NO_SD_*`)
    /// of a compositor nested in the display `parent`.
    fn protection_env(&self, parent: &str) -> Vec<(OsString, OsString)> {
        let base = |key: &str| {
            self.base_env
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let no_seatd = self.runtime_dir.join("no-seatd.sock");
        let mut env: Vec<(OsString, OsString)> = vec![
            ("WAYLAND_DISPLAY".into(), parent.into()),
            ("LIBSEAT_BACKEND".into(), "seatd".into()),
            ("SEATD_SOCK".into(), no_seatd.into_os_string()),
            ("XDG_SESSION_TYPE".into(), "wayland".into()),
            ("HYPERWM_NO_SD_NOTIFY".into(), "1".into()),
            ("HYPERWM_NO_SD_VARS".into(), "1".into()),
            (
                "XDG_RUNTIME_DIR".into(),
                self.runtime_dir.as_os_str().to_owned(),
            ),
        ];
        for key in ["HOME", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(value) = base(key) {
                env.push((key.into(), value));
            }
        }
        env
    }

    /// The nested compositor's process id while it is a child of this
    /// handle: `None` for a handle from [`Rig::attach`], a rig without a
    /// nested compositor, or once [`Rig::wait_compositor`] saw it exit.
    pub fn compositor_pid(&self) -> Option<u32> {
        self.children
            .iter()
            .find(|(name, _)| *name == COMPOSITOR_CHILD)
            .map(|(_, child)| child.id())
    }

    /// Sends `signal` (a name such as `TERM`, `KILL`, `USR1`, `STOP`,
    /// `CONT`) to the nested compositor with the system's `kill` program.
    pub fn signal_compositor(&self, signal: &str) -> io::Result<()> {
        let valid = !signal.is_empty()
            && signal
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{signal}` is not a signal name (such as TERM)"),
            ));
        }
        let pid = self.compositor_pid().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the rig has no running compositor child",
            )
        })?;
        let kill =
            find_program("kill", "HYPERTK_RIG_KILL").unwrap_or_else(|| PathBuf::from("/bin/kill"));
        let output = Command::new(kill)
            .env_clear()
            .arg(format!("-{signal}"))
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "kill -{signal} {pid} failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }

    /// Waits up to `timeout` for the nested compositor to exit: its status,
    /// or `None` while it still runs. Once it exited it is reaped and left
    /// out of the teardown (its process id may be reused), and later calls
    /// return the same status.
    pub fn wait_compositor(&mut self, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.compositor_exit {
                return Ok(Some(status));
            }
            let index = self
                .children
                .iter()
                .position(|(name, _)| *name == COMPOSITOR_CHILD)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "the rig has no compositor child")
                })?;
            if let Some(status) = self.children[index].1.try_wait()? {
                self.children.remove(index);
                self.compositor_exit = Some(status);
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The file in the state directory that receives the nested
    /// compositor's standard output and error (`hyperwm.out`).
    pub fn compositor_log(&self) -> PathBuf {
        self.state_dir.join(output_log(COMPOSITOR_CHILD))
    }

    /// HyperWM's own log, `$XDG_RUNTIME_DIR/hyperwm/<signature>/hyperwm.log`,
    /// while the rig runs (`None` without a nested compositor). At teardown
    /// it is copied to `hyperwm.log` in the state directory.
    pub fn hyperwm_log(&self) -> Option<PathBuf> {
        self.instance_signature.as_ref().map(|signature| {
            self.runtime_dir
                .join("hyperwm")
                .join(signature)
                .join("hyperwm.log")
        })
    }

    /// The environment for a second compositor nested in the rig's labwc:
    /// the client environment without the nested compositor's display and
    /// signature, then the protection variables (`WAYLAND_DISPLAY` is
    /// labwc's). Empty when labwc's display is unknown.
    pub fn parent_env(&self) -> Vec<(OsString, OsString)> {
        let Some(parent) = &self.parent_display else {
            return Vec::new();
        };
        let protection = self.protection_env(parent);
        let mut env: Vec<(OsString, OsString)> = self
            .client_env()
            .into_iter()
            .filter(|(key, _)| key != "HYPERWM_INSTANCE_SIGNATURE" && !is_protected(key))
            .collect();
        env.extend(protection);
        env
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
/// the nested window, the nested HyperWM maximised.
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

/// The rig's monitor rules as `hyperwm.add("monitors", {...})` calls, one
/// per line: a rule per headless output, placed left to right in logical
/// pixels, and the backend's own window output (`WAYLAND-1`, the window in
/// labwc that only hosts the session) disabled. Empty without outputs.
fn monitors_lua(outputs: &[RigOutput]) -> String {
    if outputs.is_empty() {
        return String::new();
    }
    let mut x = 0.0f64;
    let mut text = String::new();
    for (index, output) in outputs.iter().enumerate() {
        let _ = writeln!(
            text,
            "hyperwm.add(\"monitors\", {{ output = {}, mode = \"{}x{}@60\", position = \"{}x0\", scale = \"{}\" }})",
            lua_string(&output_name(index)),
            output.width,
            output.height,
            x.round() as i64,
            output.scale
        );
        x += f64::from(output.width) / output.scale;
    }
    text.push_str("hyperwm.add(\"monitors\", { output = \"WAYLAND-1\", disabled = true })\n");
    text
}

/// The rig's `hyperwm.lua`: a header, [`RIG_OPTIONS_LUA`], the outputs'
/// monitor rules ([`monitors_lua`]), then [`RigOptions::hyperwm_lua`].
fn hyperwm_config(options: &RigOptions) -> String {
    let mut text =
        String::from("-- HyperWM's settings in the test rig, written by the rig at every start.\n");
    text.push_str(RIG_OPTIONS_LUA);
    text.push_str(&monitors_lua(&options.outputs));
    if !options.hyperwm_lua.is_empty() {
        text.push_str(&options.hyperwm_lua);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    text
}

/// A Lua string literal (double-quoted, with `\`, `"` and control
/// characters escaped; the latter as three-digit decimal escapes, so that a
/// digit after one cannot extend it).
pub fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\{:03}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The rig's settings directories, made ready for a start.
struct SettingsDirs {
    config: PathBuf,
    state: PathBuf,
    defaults: PathBuf,
}

impl SettingsDirs {
    /// `HYPERDE_CONFIG_DIR`, `HYPERDE_STATE_DIR` and `HYPERDE_DEFAULTS_DIR`.
    fn env(&self) -> Vec<(OsString, OsString)> {
        vec![
            ("HYPERDE_CONFIG_DIR".into(), self.config.clone().into()),
            ("HYPERDE_STATE_DIR".into(), self.state.clone().into()),
            ("HYPERDE_DEFAULTS_DIR".into(), self.defaults.clone().into()),
        ]
    }
}

/// Makes the settings directories of a start: the rig's own (an option left
/// at `None`) are emptied, and its own defaults directory gets the
/// comments-only `hyperwm.lua`; a directory the caller names is only
/// created when missing.
fn prepare_settings_dirs(options: &RigOptions) -> io::Result<SettingsDirs> {
    let dirs = SettingsDirs {
        config: options.config_dir(),
        state: options.settings_state_dir(),
        defaults: options.defaults_dir(),
    };
    for (dir, given) in [
        (&dirs.config, options.config_dir.is_some()),
        (&dirs.state, options.settings_state_dir.is_some()),
        (&dirs.defaults, options.defaults_dir.is_some()),
    ] {
        if !given && dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        fs::create_dir_all(dir)?;
    }
    if options.defaults_dir.is_none() {
        fs::write(dirs.defaults.join(HYPERWM_CONFIG_FILE), EMPTY_DEFAULTS_LUA)?;
    }
    Ok(dirs)
}

/// Writes `text` to `path` through a temporary file in the same directory
/// (named so that HyperWM's watcher, which follows only its own file names,
/// ignores it) and a rename, so that a reader never sees half a file.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other(format!("{} names no file", path.display())))?;
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(".rig-tmp");
    let temporary = path.with_file_name(temporary);
    fs::write(&temporary, text)?;
    fs::rename(&temporary, path)
}

/// Whether `key` is a protection variable ([`PROTECTED_ENV`] or
/// `HYPERWM_NO_SD_*`).
fn is_protected(key: &OsStr) -> bool {
    key.to_str()
        .is_some_and(|key| PROTECTED_ENV.contains(&key) || key.starts_with("HYPERWM_NO_SD_"))
}

/// The first entry of `env` that names a protection variable.
fn protected_entry(env: &[(OsString, OsString)]) -> Option<&OsStr> {
    env.iter()
        .map(|(key, _)| key.as_os_str())
        .find(|key| is_protected(key))
}

/// The compositor's variables after the base environment: `extra`
/// ([`RigOptions::compositor_env`]), then `protection`, last so nothing
/// overrides it; an entry of `extra` naming a protection variable is an
/// error.
fn compositor_env(
    extra: &[(OsString, OsString)],
    protection: &[(OsString, OsString)],
) -> io::Result<Vec<(OsString, OsString)>> {
    if let Some(key) = protected_entry(extra) {
        return Err(protected_error(key));
    }
    let mut env = extra.to_vec();
    env.extend(protection.iter().cloned());
    Ok(env)
}

fn protected_error(key: &OsStr) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "compositor_env sets {}, which the rig sets itself to keep the compositor \
             inside it",
            key.to_string_lossy()
        ),
    )
}

/// `dconf write <key> <value>` in `env` (which must name the private bus
/// and `XDG_CONFIG_HOME`).
fn dconf_write(
    dconf: &Path,
    env: &[(OsString, OsString)],
    key: &str,
    gvariant_text: &str,
) -> io::Result<()> {
    let output = Command::new(dconf)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .arg("write")
        .arg(key)
        .arg(gvariant_text)
        .stdin(Stdio::null())
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "dconf write {key} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Refuses option combinations that cannot work, before anything starts.
fn check_options(options: &RigOptions) -> io::Result<()> {
    if options.hyperwm && options.renderer == "pixman" {
        // HyperWM's Wayland backend needs dmabuf buffers from its parent;
        // labwc on pixman offers wl_shm only.
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "HyperWM cannot nest in labwc on pixman: use gles2 or vulkan, or --no-hyperwm",
        ));
    }
    if options.compositor.is_some() && !options.hyperwm {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a compositor nests in place of HyperWM: it needs the HyperWM setup (drop \
             --no-hyperwm)",
        ));
    }
    if options.dconf && !options.dbus {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the dconf writer needs the private session bus (drop --no-dbus)",
        ));
    }
    if !options.dconf && !options.dconf_keys.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "dconf keys need the rig's dconf writer (RigOptions::dconf, --dconf)",
        ));
    }
    if !options.hyperwm && !options.hyperwm_lua.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Lua for hyperwm.lua needs HyperWM (drop --no-hyperwm)",
        ));
    }
    if let Some(key) = protected_entry(&options.compositor_env) {
        return Err(protected_error(key));
    }
    Ok(())
}

/// The file in the state directory that receives a child's output. HyperWM
/// keeps its own log as `hyperwm.log`, copied there at teardown.
fn output_log(name: &str) -> String {
    match name {
        "HyperWM" => "hyperwm.out".to_owned(),
        other => format!("{other}.log"),
    }
}

/// Whether `hyperctl monitors -j` lists every configured output with its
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

/// hyperctl: `$HYPERTK_RIG_HYPERCTL`, else next to the `hyperwm` binary,
/// else in `PATH`.
fn find_hyperctl(hyperwm: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("HYPERTK_RIG_HYPERCTL").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let sibling = hyperwm.with_file_name("hyperctl");
    if is_executable_file(&sibling) {
        return Some(sibling);
    }
    find_program("hyperctl", "HYPERTK_RIG_HYPERCTL")
}

/// The dconf writer: `$HYPERTK_RIG_DCONF_SERVICE`, else
/// `hypertk-dconf-service` built into the cargo target directory this
/// program runs from, else in `PATH`.
fn find_dconf_service() -> Option<PathBuf> {
    const NAME: &str = "hypertk-dconf-service";
    if let Some(path) = std::env::var_os("HYPERTK_RIG_DCONF_SERVICE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let built = std::env::current_exe()
        .ok()
        .and_then(|exe| find_in_profile_dir(exe.parent()?, NAME));
    built.or_else(|| find_program(NAME, "HYPERTK_RIG_DCONF_SERVICE"))
}

/// `name` in the cargo profile directory (`<target>/<profile>/`) that a
/// program in `exe_dir` was built into. A binary lives in the profile
/// directory itself, a test in `deps/` below it or, with cargo's newer
/// build directory layout, in `build/<package>/<hash>/out/`: the search
/// walks up from `exe_dir` and stops below the target directory's root,
/// which `CACHEDIR.TAG` marks.
fn find_in_profile_dir(exe_dir: &Path, name: &str) -> Option<PathBuf> {
    for dir in exe_dir.ancestors().take(5) {
        if dir.join("CACHEDIR.TAG").is_file() {
            return None;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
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
/// runtime directory, SIGKILL after 5 s, then HyperWM's own log is copied
/// into `save_logs_to` (when given) and the directory is removed.
fn teardown_runtime_dir(
    runtime_dir: &Path,
    children: &mut [(&'static str, Child)],
    save_logs_to: Option<&Path>,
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
    if let Some(state_dir) = save_logs_to {
        save_hyperwm_log(runtime_dir, state_dir);
    }
    match fs::remove_dir_all(runtime_dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Copies `<runtime>/hyperwm/<signature>/hyperwm.log` to
/// `<state>/hyperwm.log` (best effort: a rig without HyperWM has none).
fn save_hyperwm_log(runtime_dir: &Path, state_dir: &Path) {
    let Ok(entries) = fs::read_dir(runtime_dir.join("hyperwm")) else {
        return;
    };
    for entry in entries.flatten() {
        let log = entry.path().join("hyperwm.log");
        if log.is_file()
            && let Err(e) = fs::copy(&log, state_dir.join("hyperwm.log"))
        {
            eprintln!("rig: keeping {}: {e}", log.display());
        }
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
                                   with --no-hyperwm)
  --instance NAME                  run several rigs side by side (default `default`)
  --no-dbus                        no private session bus
  --dconf                          also start hypertk-dconf-service on the
                                   private bus as a dconf writer (for programs
                                   that still use dconf)
  --no-hyperwm                     clients talk to labwc itself
  --compositor PATH                nest PATH in place of hyperwm (a program that
                                   is HyperWM inside, such as a shell binary);
                                   hyperctl then comes from HYPERTK_RIG_HYPERCTL
                                   or PATH
  --output WxH@SCALE               a HyperWM output (repeatable); default:
                                   1280x720@1 and 1920x1080@1.5

HyperWM runs nested in a headless labwc; its configuration is written as
hyperwm.lua into the rig's private settings directory
(target/rig/<instance>/hyperde/config, HYPERDE_CONFIG_DIR of every program in
the rig, next to HYPERDE_STATE_DIR and HYPERDE_DEFAULTS_DIR). The rig never
builds HyperWM. Programs (variable, else where it is looked for):
  hyperwm                HYPERTK_RIG_HYPERWM, else PATH
  hyperctl               HYPERTK_RIG_HYPERCTL, else next to hyperwm, else PATH
  hypertk-dconf-service  (--dconf) HYPERTK_RIG_DCONF_SERVICE, else the running
                         cargo target directory, else PATH
  dconf                  (--dconf) HYPERTK_RIG_DCONF, else PATH
  labwc, dbus-daemon, grim
                         HYPERTK_RIG_LABWC, HYPERTK_RIG_DBUS_DAEMON,
                         HYPERTK_RIG_GRIM, else PATH
  hyperwm-dialog         HYPERTK_RIG_HYPERWM_DIALOG (such as hyper-dialog),
                         offered to HyperWM through a symlink; optional
";

/// Parsed options of `rig` subcommands.
#[derive(Debug, PartialEq)]
struct CliOptions {
    foreground: bool,
    renderer: Option<String>,
    instance: Option<String>,
    no_dbus: bool,
    dconf: bool,
    no_hyperwm: bool,
    compositor: Option<PathBuf>,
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
        dconf: false,
        no_hyperwm: false,
        compositor: None,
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
            "--dconf" => options.dconf = true,
            "--no-hyperwm" => options.no_hyperwm = true,
            "--compositor" => options.compositor = Some(PathBuf::from(value("--compositor")?)),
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
    options.hyperwm = !cli.no_hyperwm;
    options.dbus = !cli.no_dbus;
    options.dconf = cli.dconf;
    options.compositor = cli.compositor.clone();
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
                let state_dir = options.state_dir();
                match teardown_runtime_dir(&options.runtime_dir(), &mut [], Some(&state_dir)) {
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
        Err(_) => teardown_runtime_dir(&options.runtime_dir(), &mut [], Some(&options.state_dir())),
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
    if alive && rig.instance_signature.is_some() {
        match rig.hyperctl(&["monitors"]) {
            Ok(output) => print!("{}", String::from_utf8_lossy(&output.stdout)),
            Err(error) => println!("hyperctl: {error}"),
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
        assert!(options.hyperwm && options.dbus);
        assert_eq!(options.renderer, "gles2");
        assert_eq!(options.state_dir(), Path::new("/w/target/rig/default"));
    }

    #[test]
    fn the_runtime_dir_is_short_and_per_instance() {
        let mut options = RigOptions::new(Path::new("/a/very/long/workspace/path/that/goes/on"));
        let first = options.runtime_dir();
        // /tmp/htkr-XXXXXXXX: HyperWM adds /hyperwm/<signature>/.socket2.sock.
        // Its signature is 22 bytes at most today; the bound below holds
        // even for a 62-byte signature with a full commit hash (85 bytes),
        // and the sum must stay under 108.
        assert_eq!(first.as_os_str().len(), "/tmp/htkr-".len() + 8);
        let socket2 = "/hyperwm/".len() + 62 + "/.socket2.sock".len();
        assert_eq!(socket2, 85);
        assert!(first.as_os_str().len() + socket2 < 108);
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
    fn the_monitor_rules_place_outputs_left_to_right_in_logical_pixels() {
        assert_eq!(
            monitors_lua(&default_cli_outputs()),
            "hyperwm.add(\"monitors\", { output = \"HTK-1\", mode = \"1280x720@60\", \
             position = \"0x0\", scale = \"1\" })\n\
             hyperwm.add(\"monitors\", { output = \"HTK-2\", mode = \"1920x1080@60\", \
             position = \"1280x0\", scale = \"1.5\" })\n\
             hyperwm.add(\"monitors\", { output = \"WAYLAND-1\", disabled = true })\n"
        );
        assert_eq!(monitors_lua(&[]), "");
    }

    #[test]
    fn the_rigs_hyperwm_lua_holds_its_options_the_outputs_and_the_callers_lua_in_order() {
        let mut options = RigOptions::new(Path::new("/w"));
        options.hyperwm_lua = "hyperwm.config{ general = { gaps_in = 4 } }".into();
        let text = hyperwm_config(&options);
        let options_at = text
            .find("hyperwm.config{\n  animations = { enabled = false },")
            .unwrap();
        for setting in [
            "xwayland = { enabled = false }",
            "misc = { disable_dialog_check = true, disable_watchdog_warning = true }",
        ] {
            assert!(text.contains(setting), "{setting} in {text}");
        }
        let monitors_at = text
            .find("hyperwm.add(\"monitors\", { output = \"HTK-1\"")
            .unwrap();
        let caller_at = text
            .find("hyperwm.config{ general = { gaps_in = 4 } }\n")
            .unwrap();
        assert!(
            options_at < monitors_at && monitors_at < caller_at,
            "{text}"
        );
        assert!(text.starts_with("-- "), "a header comment: {text}");
        // Without the caller's Lua the file ends with the monitor rules.
        options.hyperwm_lua.clear();
        assert!(hyperwm_config(&options).ends_with("disabled = true })\n"));
    }

    #[test]
    fn lua_strings_are_escaped() {
        assert_eq!(lua_string("HTK-1"), "\"HTK-1\"");
        assert_eq!(lua_string("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\001\"");
        // A digit after a control character stays a character of its own.
        assert_eq!(lua_string("\u{1}2"), "\"\\0012\"");
    }

    #[test]
    fn the_settings_directories_are_private_and_the_rigs_own_are_renewed() {
        let base = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("rig-settings-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut options = RigOptions::new(&base);
        options.state_dir = Some(base.join("state"));
        assert_eq!(options.config_dir(), base.join("state/hyperde/config"));
        assert_eq!(
            options.settings_state_dir(),
            base.join("state/hyperde/state")
        );
        assert_eq!(options.defaults_dir(), base.join("state/hyperde/defaults"));
        // A leftover of an earlier start goes; the defaults hold an empty
        // hyperwm.lua.
        fs::create_dir_all(options.config_dir()).unwrap();
        fs::write(options.config_dir().join("hyper-shell.lua"), "x").unwrap();
        let dirs = prepare_settings_dirs(&options).unwrap();
        assert_eq!(fs::read_dir(&dirs.config).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&dirs.state).unwrap().count(), 0);
        let defaults = fs::read_to_string(dirs.defaults.join(HYPERWM_CONFIG_FILE)).unwrap();
        assert!(
            defaults.lines().all(|line| line.starts_with("--")),
            "comments only: {defaults}"
        );
        assert_eq!(
            keys(&dirs.env()),
            [
                "HYPERDE_CONFIG_DIR",
                "HYPERDE_STATE_DIR",
                "HYPERDE_DEFAULTS_DIR"
            ]
        );
        // Directories the caller names keep what the caller put there.
        options.config_dir = Some(base.join("mine/config"));
        options.defaults_dir = Some(base.join("mine/defaults"));
        fs::create_dir_all(base.join("mine/config")).unwrap();
        fs::write(base.join("mine/config/hyper-shell.lua"), "x").unwrap();
        let dirs = prepare_settings_dirs(&options).unwrap();
        assert!(dirs.config.join("hyper-shell.lua").is_file());
        assert!(dirs.defaults.is_dir());
        assert!(!dirs.defaults.join(HYPERWM_CONFIG_FILE).exists());
        // An atomic write leaves no temporary file behind.
        write_atomic(&dirs.config.join(HYPERWM_CONFIG_FILE), "-- a\n").unwrap();
        write_atomic(&dirs.config.join(HYPERWM_CONFIG_FILE), "-- b\n").unwrap();
        let mut names: Vec<String> = fs::read_dir(&dirs.config)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["hyper-shell.lua", "hyperwm.lua"]);
        assert_eq!(
            fs::read_to_string(dirs.config.join(HYPERWM_CONFIG_FILE)).unwrap(),
            "-- b\n"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn hyperwm_needs_a_gpu_renderer_and_dconf_needs_the_bus() {
        let mut options = RigOptions::new(Path::new("/w"));
        assert!(check_options(&options).is_ok());
        // HyperWM reads Lua files: it no longer needs the bus.
        options.dbus = false;
        assert!(check_options(&options).is_ok(), "--no-dbus with HyperWM");
        options.dconf = true;
        let error = check_options(&options).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("--no-dbus"), "{error}");
        options.dbus = true;
        assert!(check_options(&options).is_ok(), "--dconf");
        options.dconf = false;
        options.hyperwm = false;
        options.renderer = "pixman".into();
        assert!(check_options(&options).is_ok(), "labwc alone on pixman");
        options.hyperwm = true;
        let error = check_options(&options).unwrap_err();
        assert!(error.to_string().contains("pixman"), "{error}");
    }

    #[test]
    fn programs_are_looked_for_up_to_the_profile_directory() {
        use std::os::unix::fs::PermissionsExt;

        // A target tree like cargo's, built next to this test executable
        // (inside the target directory it was built into): `t` is the
        // target root with its `CACHEDIR.TAG`, `t/debug` the profile
        // directory, and build scripts' output lies five levels below it.
        let exe = std::env::current_exe().unwrap();
        let base = exe
            .parent()
            .unwrap()
            .join(format!("rig-profile-search-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("t");
        let profile = root.join("debug");
        let out = profile.join("build/pkg/hash/out");
        fs::create_dir_all(&out).unwrap();
        fs::write(
            root.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        let executable = |path: &Path| {
            fs::write(path, "#!/bin/sh\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        executable(&profile.join("hypertk-dconf-service"));
        // Above the target root: never found.
        executable(&base.join("above-the-target-root"));
        // Not executable: skipped.
        fs::write(profile.join("not-executable"), "").unwrap();

        // From build-script output, the walk climbs to the profile directory.
        assert_eq!(
            find_in_profile_dir(&out, "hypertk-dconf-service"),
            Some(profile.join("hypertk-dconf-service"))
        );
        assert_eq!(
            find_in_profile_dir(&profile, "hypertk-dconf-service"),
            Some(profile.join("hypertk-dconf-service"))
        );
        assert_eq!(find_in_profile_dir(&out, "not-executable"), None);
        // The walk stops at the directory holding `CACHEDIR.TAG`.
        assert_eq!(find_in_profile_dir(&out, "above-the-target-root"), None);
        assert_eq!(find_in_profile_dir(&profile, "above-the-target-root"), None);
        // More than five levels below the profile directory: not searched.
        let deeper = out.join("deeper");
        fs::create_dir_all(&deeper).unwrap();
        assert_eq!(find_in_profile_dir(&deeper, "hypertk-dconf-service"), None);
        assert_eq!(find_in_profile_dir(&out, "no-such-program-xyz"), None);
        // A missing directory finds nothing (and PATH is never searched).
        assert_eq!(find_in_profile_dir(Path::new("/nonexistent/a"), "sh"), None);

        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn hyperwms_output_and_its_own_log_are_kept_apart() {
        assert_eq!(output_log("HyperWM"), "hyperwm.out");
        assert_eq!(output_log("dconf-service"), "dconf-service.log");
        assert_eq!(output_log("labwc"), "labwc.log");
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
            ("HYPERWM_INSTANCE_SIGNATURE", "sig"),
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
        assert!(cli.no_dbus && !cli.no_hyperwm && !cli.foreground);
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

    /// A handle around `children` that never tears anything down.
    fn handle(children: Vec<(&'static str, Child)>) -> Rig {
        let runtime_dir = PathBuf::from("/nonexistent-rig-runtime");
        Rig {
            base_env: base_env(
                Path::new("/nonexistent-rig-home"),
                &runtime_dir,
                OsStr::new("/usr/bin:/bin"),
            )
            .into_iter()
            .chain([
                ("DBUS_SESSION_BUS_ADDRESS".into(), "unix:path=/bus".into()),
                ("HYPERWM_INSTANCE_SIGNATURE".into(), "sig".into()),
                ("WAYLAND_DISPLAY".into(), "wayland-2".into()),
            ])
            .collect(),
            runtime_dir,
            state_dir: PathBuf::from("/nonexistent-rig-state"),
            wayland_display: "wayland-2".into(),
            dbus_address: Some("unix:path=/bus".into()),
            dconf: false,
            instance_signature: Some("sig".into()),
            hyperctl: None,
            outputs: Vec::new(),
            parent_display: Some("wayland-1".into()),
            compositor_exit: None,
            children,
            owned: false,
            stopped: true,
        }
    }

    fn keys(env: &[(OsString, OsString)]) -> Vec<String> {
        env.iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect()
    }

    fn value<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsStr> {
        // The last entry wins, as with `Command::envs`.
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_os_str())
    }

    #[test]
    fn the_new_options_default_to_todays_rig() {
        let options = RigOptions::new(Path::new("/w"));
        assert_eq!(options.compositor, None);
        assert!(options.compositor_env.is_empty() && options.hyperwm_lua.is_empty());
        assert!(!options.dconf && options.dconf_keys.is_empty());
        assert_eq!(options.state_dir, None);
        assert_eq!(
            (
                &options.config_dir,
                &options.settings_state_dir,
                &options.defaults_dir
            ),
            (&None, &None, &None)
        );
        // Without --compositor the command line keeps HyperWM; without
        // --dconf no dconf writer.
        let cli = parse_cli(&[]).unwrap();
        let from_cli = rig_options(Path::new("/w"), &cli);
        assert_eq!(from_cli.compositor, None);
        assert!(!from_cli.dconf);
        let cli = parse_cli(&["--dconf".to_owned()]).unwrap();
        assert!(rig_options(Path::new("/w"), &cli).dconf);
    }

    #[test]
    fn the_compositor_option_is_parsed() {
        let args: Vec<String> = ["--compositor", "/opt/shell", "--instance", "s"]
            .map(str::to_owned)
            .to_vec();
        let cli = parse_cli(&args).unwrap();
        assert_eq!(cli.compositor.as_deref(), Some(Path::new("/opt/shell")));
        let options = rig_options(Path::new("/w"), &cli);
        assert_eq!(options.compositor.as_deref(), Some(Path::new("/opt/shell")));
        assert!(options.hyperwm);
        assert!(parse_cli(&["--compositor".to_owned()]).is_err());
    }

    #[test]
    fn an_explicit_state_dir_is_used_and_hashed() {
        let mut options = RigOptions::new(Path::new("/w"));
        let default_runtime = options.runtime_dir();
        options.state_dir = Some(PathBuf::from("/elsewhere/state"));
        assert_eq!(options.state_dir(), Path::new("/elsewhere/state"));
        let runtime = options.runtime_dir();
        assert_ne!(runtime, default_runtime);
        assert!(runtime.to_string_lossy().starts_with("/tmp/htkr-"));
        assert_eq!(runtime.as_os_str().len(), "/tmp/htkr-".len() + 8);
    }

    #[test]
    fn a_compositor_and_hyperwm_lua_need_the_hyperwm_setup_and_keys_need_dconf() {
        let mut options = RigOptions::new(Path::new("/w"));
        options.compositor = Some(PathBuf::from("/opt/shell"));
        assert!(check_options(&options).is_ok());
        options.hyperwm = false;
        let error = check_options(&options).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("--no-hyperwm"), "{error}");
        let mut options = RigOptions::new(Path::new("/w"));
        options.dconf_keys = vec![("/org/x/y".into(), "true".into())];
        let error = check_options(&options).unwrap_err();
        assert!(error.to_string().contains("--dconf"), "{error}");
        options.dconf = true;
        assert!(check_options(&options).is_ok());
        let mut options = RigOptions::new(Path::new("/w"));
        options.hyperwm = false;
        options.hyperwm_lua = "hyperwm.config{}".into();
        let error = check_options(&options).unwrap_err();
        assert!(error.to_string().contains("--no-hyperwm"), "{error}");
    }

    #[test]
    fn compositor_env_may_not_set_a_protection_variable() {
        let protected = PROTECTED_ENV
            .iter()
            .copied()
            .chain(["HYPERWM_NO_SD_NOTIFY", "HYPERWM_NO_SD_ANYTHING"]);
        for key in protected {
            let mut options = RigOptions::new(Path::new("/w"));
            options.compositor_env = vec![
                ("HYPER_SHELL_INPUT".into(), "touch".into()),
                (key.into(), "x".into()),
            ];
            let error = check_options(&options).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{key}");
            assert!(error.to_string().contains(key), "{error}");
            assert!(
                compositor_env(&options.compositor_env, &[]).is_err(),
                "{key}"
            );
        }
        let mut options = RigOptions::new(Path::new("/w"));
        options.compositor_env = vec![("HYPERWM_NO_SDX".into(), "1".into())];
        assert!(
            check_options(&options).is_ok(),
            "only HYPERWM_NO_SD_* is protected"
        );
    }

    #[test]
    fn the_protection_variables_come_last() {
        let rig = handle(Vec::new());
        let protection = rig.protection_env("wayland-1");
        assert_eq!(
            keys(&protection),
            [
                "WAYLAND_DISPLAY",
                "LIBSEAT_BACKEND",
                "SEATD_SOCK",
                "XDG_SESSION_TYPE",
                "HYPERWM_NO_SD_NOTIFY",
                "HYPERWM_NO_SD_VARS",
                "XDG_RUNTIME_DIR",
                "HOME",
                "DBUS_SESSION_BUS_ADDRESS"
            ]
        );
        assert_eq!(
            value(&protection, "SEATD_SOCK"),
            Some(OsStr::new("/nonexistent-rig-runtime/no-seatd.sock"))
        );
        let extra: Vec<(OsString, OsString)> = vec![
            ("HYPER_SHELL_INPUT".into(), "touch".into()),
            ("RUST_LOG".into(), "debug".into()),
        ];
        let env = compositor_env(&extra, &protection).unwrap();
        assert_eq!(keys(&env[..2]), ["HYPER_SHELL_INPUT", "RUST_LOG"]);
        assert_eq!(&env[2..], protection.as_slice());
        // Today's HyperWM environment: the same protection with no extras.
        assert_eq!(compositor_env(&[], &protection).unwrap(), protection);
    }

    #[test]
    fn dconf_keys_reach_dconf_in_order_as_given() {
        use std::os::unix::fs::PermissionsExt;

        // A stand-in `dconf` that appends its arguments to a file.
        let exe = std::env::current_exe().unwrap();
        let dir = exe
            .parent()
            .unwrap()
            .join(format!("rig-dconf-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let record = dir.join("record");
        let dconf = dir.join("dconf");
        fs::write(
            &dconf,
            format!(
                "#!/bin/sh\nprintf '%s %s %s\\n' \"$1\" \"$2\" \"$3\" >> '{}'\n",
                record.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&dconf, fs::Permissions::from_mode(0o755)).unwrap();
        let keys = [
            ("/org/gnome/desktop/interface/gtk-theme", "'Adwaita'"),
            ("/org/gnome/desktop/interface/cursor-size", "24"),
        ];
        for (key, value) in keys {
            dconf_write(&dconf, &[], key, value).unwrap();
        }
        let lines: Vec<String> = fs::read_to_string(&record)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            lines,
            [
                "write /org/gnome/desktop/interface/gtk-theme 'Adwaita'",
                "write /org/gnome/desktop/interface/cursor-size 24"
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rig_without_dconf_refuses_dconf_reads_and_writes() {
        let rig = handle(Vec::new());
        for error in [
            rig.write_dconf("/org/x/y", "true").unwrap_err(),
            rig.read_dconf("/org/x/y").unwrap_err(),
        ] {
            assert!(error.to_string().contains("dconf writer"), "{error}");
        }
    }

    #[test]
    fn the_settings_directories_reach_every_child_and_survive_an_attach() {
        let mut rig = handle(Vec::new());
        rig.base_env.extend([
            ("HYPERDE_CONFIG_DIR".into(), "/rig/config".into()),
            ("HYPERDE_STATE_DIR".into(), "/rig/state".into()),
            ("HYPERDE_DEFAULTS_DIR".into(), "/rig/defaults".into()),
        ]);
        assert_eq!(rig.config_dir(), Path::new("/rig/config"));
        assert_eq!(rig.settings_state_dir(), Path::new("/rig/state"));
        assert_eq!(rig.defaults_dir(), Path::new("/rig/defaults"));
        assert_eq!(
            rig.hyperwm_config_path(),
            Path::new("/rig/config/hyperwm.lua")
        );
        let env = rig.client_env();
        assert_eq!(
            value(&env, "HYPERDE_CONFIG_DIR"),
            Some(OsStr::new("/rig/config"))
        );
        // The client environment file an attach reads keeps them.
        let mut text = String::new();
        for (key, value) in &rig.base_env {
            let _ = writeln!(
                text,
                "{}={}",
                key.to_string_lossy(),
                value.to_string_lossy()
            );
        }
        let parsed = parse_env(&text);
        assert_eq!(
            value(&parsed, "HYPERDE_DEFAULTS_DIR"),
            Some(OsStr::new("/rig/defaults"))
        );
    }

    #[test]
    fn the_parent_env_nests_in_labwc_with_the_protection_last() {
        let rig = handle(Vec::new());
        let env = rig.parent_env();
        let protection = rig.protection_env("wayland-1");
        assert!(env.ends_with(&protection), "{env:?}");
        assert_eq!(
            value(&env, "WAYLAND_DISPLAY"),
            Some(OsStr::new("wayland-1"))
        );
        assert!(!keys(&env).contains(&"HYPERWM_INSTANCE_SIGNATURE".to_owned()));
        // Each protection variable appears once, in the protection block.
        let before = &env[..env.len() - protection.len()];
        assert!(before.iter().all(|(k, _)| !is_protected(k)), "{before:?}");
        assert!(keys(before).contains(&"PATH".to_owned()));
        let mut unknown = handle(Vec::new());
        unknown.parent_display = None;
        assert!(unknown.parent_env().is_empty());
    }

    #[test]
    fn the_logs_are_named_from_the_state_and_runtime_dirs() {
        let rig = handle(Vec::new());
        assert_eq!(
            rig.compositor_log(),
            Path::new("/nonexistent-rig-state/hyperwm.out")
        );
        assert_eq!(
            rig.hyperwm_log(),
            Some(PathBuf::from(
                "/nonexistent-rig-runtime/hyperwm/sig/hyperwm.log"
            ))
        );
        let mut plain = handle(Vec::new());
        plain.instance_signature = None;
        assert_eq!(plain.hyperwm_log(), None);
    }

    #[test]
    fn without_a_compositor_child_there_is_nothing_to_signal_or_wait_for() {
        let mut rig = handle(Vec::new());
        assert_eq!(rig.compositor_pid(), None);
        let error = rig.signal_compositor("TERM").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let error = rig.wait_compositor(Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        for bad in ["", "-9", "term", "TERM 1"] {
            let error = rig.signal_compositor(bad).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
    }

    #[test]
    fn an_exited_compositor_is_reaped_and_left_out_of_the_teardown() {
        use std::os::unix::process::ExitStatusExt;

        // Stand-ins for the compositor: plain shell processes.
        let sh = find_program("sh", "HYPERTK_RIG_SH_TEST_UNSET").expect("a POSIX shell");
        let exits = Command::new(&sh).args(["-c", "exit 3"]).spawn().unwrap();
        let mut rig = handle(vec![(COMPOSITOR_CHILD, exits)]);
        assert!(rig.compositor_pid().is_some());
        let status = rig
            .wait_compositor(Duration::from_secs(10))
            .unwrap()
            .expect("it exits");
        assert_eq!(status.code(), Some(3));
        assert!(rig.children.is_empty());
        assert_eq!(rig.compositor_pid(), None);
        assert_eq!(rig.wait_compositor(Duration::ZERO).unwrap(), Some(status));

        let sleeps = Command::new(&sh)
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let mut rig = handle(vec![(COMPOSITOR_CHILD, sleeps)]);
        assert_eq!(
            rig.wait_compositor(Duration::from_millis(50)).unwrap(),
            None
        );
        rig.signal_compositor("TERM").unwrap();
        let status = rig
            .wait_compositor(Duration::from_secs(10))
            .unwrap()
            .expect("TERM ends it");
        assert_eq!(status.signal(), Some(15));
        assert!(rig.children.is_empty());
    }

    #[test]
    fn the_own_process_is_running_and_not_a_rig_process() {
        assert!(is_running(std::process::id()));
        assert!(!is_running(u32::MAX));
        assert!(processes_of(Path::new("/nonexistent-rig-dir")).is_empty());
    }
}
