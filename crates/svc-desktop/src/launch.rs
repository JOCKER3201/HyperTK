//! HyperTK, no upstream counterpart: launching desktop entries.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hypertk_core::EventLoop;

use crate::desktop_entry::DesktopEntry;
use crate::exec::{ExecContext, ExecError, ExecLine};
use crate::reap;
use crate::terminals::TerminalChoice;

/// What to launch an entry with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    /// An action id of the entry.
    pub action: Option<String>,
    pub files: Vec<PathBuf>,
    pub urls: Vec<String>,
    /// An `xdg_activation_v1` token the caller obtained; passed as
    /// `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID`.
    pub activation_token: Option<String>,
    /// For `Terminal=true` (required then: `NotFound` without it).
    pub terminal: Option<(TerminalChoice, std::sync::Arc<DesktopEntry>)>,
    /// Overrides the entry's `Path`.
    pub working_dir: Option<PathBuf>,
    /// Extra environment (set after the inherited one).
    pub env: Vec<(OsString, OsString)>,
}

/// Starts the entry (or its action): `Exec` expanded
/// ([`crate::ExecLine::expand`], one process per instance), wrapped in the
/// terminal for `Terminal=true` (`<terminal exec> <exec_arg> <command...>`),
/// each process with `reset_mask_in_child`, `setsid` (a new session), stdin,
/// stdout and stderr on `/dev/null`, the working directory (`Path` or the
/// override; the home directory when neither exists), the inherited
/// environment minus `XDG_ACTIVATION_TOKEN`/`DESKTOP_STARTUP_ID` plus the
/// token and `env`. The children are reaped through pidfds on `event_loop`
/// (their exit is logged at debug level). Returns their pids. A D-Bus
/// activatable entry is still started through `Exec` (D-Bus activation is
/// `hypertk-svc-system`'s).
///
/// An entry (or action) without `Exec` is not started: the error has the
/// kind `NotFound` and carries [`ExecError::Missing`] as its inner error
/// (`error.get_ref().and_then(|e| e.downcast_ref::<ExecError>())`); a
/// broken `Exec` gives `InvalidData` with the other [`ExecError`]s.
pub fn launch(
    event_loop: &EventLoop,
    entry: &DesktopEntry,
    options: &LaunchOptions,
) -> io::Result<Vec<u32>> {
    let line = entry
        .exec_line(options.action.as_deref())
        .map_err(exec_error)?;
    let context = ExecContext {
        files: options.files.clone(),
        urls: options.urls.clone(),
        icon: entry.icon.clone(),
        name: Some(entry.name.clone()),
        location: Some(entry.path.clone()),
    };
    let mut commands = line.expand(&context);

    if entry.terminal {
        let (choice, terminal) = options.terminal.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "a Terminal=true entry needs a terminal",
            )
        })?;
        let wrapper = terminal_command(choice, terminal)?;
        for command in &mut commands {
            let mut wrapped = wrapper.clone();
            wrapped.append(command);
            *command = wrapped;
        }
    }

    let working_dir = working_dir(options, entry);
    let mut pids = Vec::with_capacity(commands.len());
    for argv in commands {
        match spawn(event_loop, &argv, options, working_dir.as_deref()) {
            Ok(pid) => pids.push(pid),
            // Instances started already keep running.
            Err(error) if pids.is_empty() => return Err(error),
            Err(error) => {
                log::warn!("{}: {error}", entry.id);
                break;
            }
        }
    }
    Ok(pids)
}

fn exec_error(error: ExecError) -> io::Error {
    let kind = match error {
        ExecError::Missing => io::ErrorKind::NotFound,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, error)
}

/// The terminal's command line followed by its `exec_arg`, as far as it
/// comes before the command to run.
fn terminal_command(choice: &TerminalChoice, terminal: &DesktopEntry) -> io::Result<Vec<String>> {
    let line: ExecLine = terminal
        .exec_line(choice.action.as_deref())
        .map_err(exec_error)?;
    let context = ExecContext {
        icon: terminal.icon.clone(),
        name: Some(terminal.name.clone()),
        location: Some(terminal.path.clone()),
        ..ExecContext::default()
    };
    let mut command = line.expand(&context).into_iter().next().unwrap_or_default();
    if !choice.exec_arg.is_empty() {
        command.push(choice.exec_arg.clone());
    }
    Ok(command)
}

/// The first of the override and `Path` that is a directory, else `$HOME`.
fn working_dir(options: &LaunchOptions, entry: &DesktopEntry) -> Option<PathBuf> {
    [options.working_dir.as_deref(), entry.working_dir.as_deref()]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
}

/// Starts one process and hands its reaping to the loop.
fn spawn(
    event_loop: &EventLoop,
    argv: &[String],
    options: &LaunchOptions,
    working_dir: Option<&Path>,
) -> io::Result<u32> {
    let (program, args) = argv
        .split_first()
        .filter(|(program, _)| !program.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "an empty command line"))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    if let Some(token) = &options.activation_token {
        command
            .env("XDG_ACTIVATION_TOKEN", token)
            .env("DESKTOP_STARTUP_ID", token);
    }
    command.envs(options.env.iter().map(|(key, value)| (key, value)));
    if let Some(dir) = working_dir {
        command.current_dir(dir);
    }
    reap::prepare_child(&mut command, true);
    crate::process::close_inherited_descriptors(&mut command);
    let child = command.spawn()?;
    let pid = child.id();
    // `Child` only carries the pid from here: the pidfd reaps it.
    drop(child);
    let name = program.clone();
    if let Err(error) = reap::watch_exit(event_loop, pid, move |exit| {
        log::debug!("{name} (pid {pid}) ended: {exit:?}");
    }) {
        log::warn!("pid {pid} cannot be reaped through a pidfd: {error}");
    }
    Ok(pid)
}
