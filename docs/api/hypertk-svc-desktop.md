# `hypertk-svc-desktop`: the binding contract (batch 2)

Version 0.0.1. Owner: the svc-desktop build agent. Binding as `docs/API.md`
section 2 says: implement exactly the public items of
`crates/svc-desktop/src`; where something cannot work as written,
implement the closest working form and report it under `contract_issues`.

## 1. What it is

Applications (desktop entries, discovery, `mimeapps.list`,
`xdg-terminals.list`, launching), processes and files for the shell, and
the native replacements of the shell's command lines in this domain.
Written from the specifications: Desktop Entry Specification 1.5;
Association between MIME types and applications 1.0.1; XDG Base Directory
0.8 (through `hypertk_core::XdgDirs`); `xdg-terminals.list` as
xdg-terminal-exec (MIT) documents it. GLib/GIO are LGPL: their tools
(`gio`, `xdg-mime`, `gtk-launch`, `desktop-file-validate`) may be run to
observe behaviour, their code is never read.

Dependencies (manifest): `hypertk-core`, `rustix` (`pidfd_open`, `waitid`
with `WaitId::PidFd`, `pidfd_send_signal`, `setsid`, `statvfs`, pipes,
`fcntl`), `log`. No dependency on the `hypertk` crate, no `libc` unless
rustix lacks something (say so in the crate docs). `unsafe` only for the
`pre_exec` hook (`setsid`), with a `// SAFETY:` comment.

Threading: data types (`DesktopEntry`, `KeyFile`, `ExecLine`, `AppCatalog`,
`MimeApps`, `MimeAppsList`, `TerminalList`, `TerminalChoice`, `Locale`,
`ProcessBuilder`, `Output`, `Disk`, `DefaultAppsScan`) are `Send + Sync`;
`Applications`, `Process`, `FileWatch`, `Subscription` are `!Send`.

## 2. The subscription pattern (shared with `hypertk-svc-hyprland`)

Services expose plain getters plus `subscribe(&self, callback: impl
FnMut(&Change) + 'static) -> Subscription`. `Subscription` (the same code in
both service crates and in `hypertk-image`) runs its unsubscribe closure on
drop; `detach()` keeps the callback for the service's lifetime. Callbacks
run on the loop's thread after the state changed, in subscription order,
never while a `RefCell` borrow is held; a callback may drop its
subscription or the service. The toolkit wraps getters and subscriptions
into properties in a later batch.

## 3. Desktop entries (`locale`, `desktop_entry`, `exec`)

- **Key file syntax**: lines are `[Group]`, `Key=Value` (spaces around `=`
  ignored), `#` comments, or empty; anything else is `ParseError::Syntax`.
  Key names: `[A-Za-z0-9-]` plus an optional `[locale]` suffix. UTF-8 only.
  The first group must be `[Desktop Entry]`.
- **Values**: `string`/`localestring` escapes `\s \n \t \r \\` (unknown
  escapes keep both characters); lists split on unescaped `;` (`\;` is a
  literal `;`), trailing `;` optional, empty items dropped; booleans exactly
  `true`/`false`.
- **Locale**: `LC_ALL`, then `LC_MESSAGES`, then `LANG` (first non-empty;
  `C`/`POSIX` mean none); `lang_COUNTRY.ENCODING@MODIFIER`; candidates in
  the specification's order (stub doc). A `localestring` is looked up as
  `key[candidate]` for each candidate, then `key`.
- **`DesktopEntry::parse`**: required keys `Type` and `Name`; `URL` for
  `Link`. An `Application` without `Exec` is kept (batch-3 fix), also
  without `DBusActivatable=true`: the specification requires `Exec` then,
  but desktop-file-validate accepts such entries and they are common, often
  with `NoDisplay=true`, to give windows of a class their icon and name.
  `exec` is `None` for them; `find_by_window_class` finds them (they are
  `NoDisplay`-filtered by `visible` as any entry); `launch` fails with an
  `io::Error` of kind `NotFound` whose inner error is
  `ExecError::Missing` (`error.get_ref().and_then(|e|
  e.downcast_ref::<ExecError>())`), and starts nothing. Fields as
  the stub lists; `actions`: the ids of `Actions` that have a
  `[Desktop Action <id>]` group with a `Name` (others skipped with a
  `log::debug!`). `raw` keeps every main-group key as written.
- **`should_show`** and **`try_exec_ok`** as their doc comments say
  (`OnlyShowIn`/`NotShowIn` compared with `XDG_CURRENT_DESKTOP`'s names,
  case-sensitively, as the specification registers them).
- **`desktop_file_id`**: relative path under the `applications` directory,
  `/` → `-`.
- **`Exec`** (`ExecLine::parse` on the already unescaped string value):
  split on unquoted spaces; double-quoted arguments, inside which `\"`,
  `` \` ``, `\$`, `\\` are escapes (other backslashes literal); reserved
  characters outside quotes are taken literally (no shell). Field codes:
  `%f %F %u %U %i %c %k`, `%%` → `%`; deprecated `%d %D %n %N %v %m` are
  removed; any other `%x` is `UnknownFieldCode`. `%F`/`%U` must stand alone
  as an argument; `%i` too (it expands to two arguments, `--icon <icon>`, or
  nothing); a field code inside a quoted argument is
  `MisplacedFieldCode`. `%f`, `%u`, `%c`, `%k` may be embedded in an
  argument (`--file=%f`). `expand` as its doc says: for `%f`/`%u` with
  several targets, one command line per target; with none, the argument
  holding the code is removed when it is exactly the code, else the code
  expands to the empty string. File → URL: `file://` + the absolute path
  percent-encoded (RFC 3986 unreserved characters and `/` kept). URL →
  file: `file://` URLs decoded to paths (others dropped).

## 4. Discovery (`applications`)

- Directories: `$XDG_DATA_HOME/applications`, then each
  `$XDG_DATA_DIRS/applications` (from `XdgDirs`, so the specification's
  defaults apply). Recursive, links followed, a canonical-path set guards
  loops; only `*.desktop` regular files.
- Precedence: for each desktop file id the file of the most important
  directory wins, even if it fails to parse or is `Hidden=true` (a hidden
  entry stays in `entries`, `visible` drops it): this is how the
  specification lets a user file delete a system entry.
- `AppCatalog::find_by_window_class` as its doc says (the dock matches
  windows by class / app id).
- `Applications`: scans on a worker thread (`std::thread`), results over
  `EventLoop::channel`; the first scan starts in `with_options` and its
  result is announced as `ApplicationsChange { initial: true, added: all
  ids, .. }`. Inotify watches (hypertk-core `watch_path`, `CREATE |
  DELETE | MOVED_FROM | MOVED_TO | CLOSE_WRITE | DELETE_SELF`) on every
  existing applications directory and subdirectory, and, for a directory
  that does not exist, on its nearest existing ancestor (so creating
  `~/.local/share/applications` is noticed); any event schedules a rescan
  200 ms later (a `Timer`, restarted by further events); a rescan re-arms
  the watches and reports `added`/`removed`/`changed` (changed = the
  entry's value differs) when anything changed.

## 5. Default applications (`mimeapps`) and terminals (`terminals`)

- `mimeapps_files` and `MimeApps::default_for`/`associations` as their doc
  comments say (desktop names lowercased in file names, e.g.
  `hyprland-mimeapps.list`; MIME types compared lowercased; ids compared
  first exactly, then case-insensitively, as hyper-shell-logic's
  `dock::default_apps::resolve` does). This must give the same answers as
  hyper-shell-logic's `dock::default_apps` for the same files (that port is
  the shell's current behaviour).
- `TerminalList::parse`, `terminal_list_files`, `preferred_terminal` as
  their doc comments say; `exec_arg` from the terminal entry's
  `X-TerminalArgExec` key (default `-e`).

## 6. Launching (`launch`)

As `launch`'s doc comment says. Details: the program is looked up in
`PATH` by `Command` itself; `setsid` runs in a `pre_exec` hook after
`hypertk_core::reset_mask_in_child`; stdin/stdout/stderr `Stdio::null()`;
the working directory falls back to `$HOME` when `Path` is missing or not a
directory; the token string goes into both `XDG_ACTIVATION_TOKEN` and
`DESKTOP_STARTUP_ID` (the caller obtained it from `xdg_activation_v1`).
Reaping: `pidfd_open(pid)` right after `spawn` (the child is a zombie at
worst, so the pidfd is valid), registered with `add_fd(READABLE)`; on
readiness `waitid(P_PIDFD, WEXITED)`, then the registration is dropped. The
registrations live in a per-loop registry inside the crate, independent of
any handle. `Terminal=true`: `<terminal's Exec expanded without targets>
<exec_arg> <the entry's command...>` (an empty `exec_arg` adds nothing).

## 7. Processes (`process`)

- `Process::spawn`: `Command` from the builder (argv[0] looked up by
  `Command`; `env_clear`, `env`, `env_remove`, `current_dir`), stdio per
  `StdioMode` (pipes created `O_CLOEXEC`, parent ends non-blocking),
  `reset_mask_in_child`, optional `setsid`. Exit through a pidfd as in
  section 6. Pipes are read on the loop with `add_fd`; lines split on
  `\n` (a trailing `\r` kept), the last unterminated line delivered at EOF,
  invalid UTF-8 replaced; with `collect` the raw bytes are kept for
  `Output`. `on_exit` runs once both the exit is known and every pipe hit
  EOF (or 2 s after the exit when a grandchild keeps a pipe open: then the
  pipe is closed and the exit reported).
- Timeout: a `Timer`; on expiry `SIGTERM`, 2 s later `SIGKILL`;
  `timed_out = true`.
- `kill` uses `pidfd_send_signal` (never a bare pid: no reuse races);
  `Ok(())` when the child is already reaped.
- Drop without `detach`: `SIGTERM` to a running child; the pidfd
  registration moves to the crate's registry so the child is still reaped.
  `detach`: the same without the signal.
- `wait()` resolves on the loop's executor; `run` = spawn with pipes and
  `collect`, then `wait`.

## 8. Files (`files`)

`write_atomic`, `read_file`, `read_to_string`, `watch_file`,
`find_program`, `find_program_in` as their doc comments say. `watch_file`
watches the parent directory through `EventLoop::watch_path` with `CREATE
| MOVED_TO | CLOSE_WRITE | DELETE | MOVED_FROM` and filters by the file's
name; whether a `MOVED_TO`/`CREATE` is `Created` or `Changed` follows
whether the file existed before (tracked by the watch). Executable means a
regular file with any execute bit (`access(X_OK)` through rustix).

## 9. Native replacements (`native`)

The table in `native.rs` lists them; semantics:

- `default_apps_scan` gives exactly the data hyper-shell-logic's
  `dock::default_apps::split_output` extracts from `READ_SCRIPT`'s output
  (files by path; desktop files with their `MimeType` values), for the files
  of `mimeapps_files` + `terminal_list_files` and the data directories in
  order, so `default_apps::resolve` keeps working unchanged.
- `reap_pid_file` / `write_pid_file`: `childProcess.js`'s `REAP_SCRIPT`
  and `WRITE_SCRIPT` (the script text is in the QML shell's
  `Core/js/childProcess.js` and in hyper-shell-logic's
  `core::child_process`): same file format, same matching of the first two
  words of `/proc/<pid>/cmdline` by base name, same 5 s wait (here through
  a pidfd and hypertk-core's `sleep`, not polling `kill -0`), the file
  removed in any case.
- `local_disks`: what hyper-shell-logic's `core::disk_usage::parse_df`
  returns for `df -P -k -l`, computed from `/proc/self/mounts` (fields
  space separated, `\040`-style octal escapes decoded) and `statvfs`:
  devices under `/dev/` but not `/dev/loop*`, size > 0, one per device at
  its shortest mount point, first-appearance order; `percent` as df's
  capacity (rounded up).

## 10. Tests and where their expectations come from

- Desktop entries: fixtures under `crates/svc-desktop/tests/fixtures/`
  written from the specification's examples and rules (escapes, lists,
  localised keys with every candidate form, actions, `Exec` quoting
  examples from the specification's text, invalid files);
  `desktop-file-validate` (system tool, when found in `PATH`; skipped with
  a note otherwise) must accept the valid fixtures and reject the invalid
  ones the same way the parser does.
- Discovery, mimeapps and terminals: trees under `CARGO_TARGET_TMPDIR`
  with explicit `XdgDirs` (never the real home or `/usr/share`); expected
  defaults chosen by hand from the specification; the same trees fed to
  `gio mime <type>` and `xdg-mime query default <type>` (system tools,
  run with `env_clear()` and only `HOME`, `XDG_*` pointing into the tree and
  `PATH`; skipped when missing) must name the same default; the same inputs
  through hyper-shell-logic's resolution rules (restated in the test, not
  depended on) for `default_apps_scan`.
- Launching and processes: `/bin/sh -c` children (in `PATH` of a cleared
  environment): working directory, environment (`XDG_ACTIVATION_TOKEN`,
  `DESKTOP_STARTUP_ID`), new session (`getsid` of the child equals its
  pid, read from `/proc/<pid>/stat`), stdio on `/dev/null`, line splitting
  across partial writes, exit codes and signals, timeouts (SIGTERM, then
  SIGKILL for a child that ignores TERM), `kill`, reaping (no zombie left:
  `/proc/<pid>` gone), drop semantics. Each on an `EventLoop` in the test
  with timeouts on every wait.
- Files: atomic write (the old content or the new, never partial; mode
  kept; no temporary left after an injected failure: a read-only
  directory), `watch_file` through create, atomic replace, delete.
- Native: `local_disks` against the system's `df -P -k -l` run through
  hyper-shell-logic's `parse_df` rules (restated in the test): same
  devices, mount points and sizes (sizes may differ by the blocks written
  between the two reads: tolerance 1%); pid files with a `sleep` child.
- Done: build, tests, clippy `-D warnings`, the glibc check.

## 11. Implementation notes and deviations (written by the build agent)

What the implementation does where this contract is silent or where it
could not be followed to the letter. The public interface is exactly the one
in `crates/svc-desktop/src`; nothing was added to it except `#[derive]`d
`Debug` implementations of the handles.

- **No `libc`.** `rustix` (`fs`, `process`, `pipe`, `io`) covers everything:
  `pidfd_open`, `waitid` with `WaitId::PidFd`, `pidfd_send_signal`, `setsid`,
  `statvfs`, `access`, `fcntl`. The only `unsafe` is the `pre_exec` hook of
  `setsid` in the private `reap` module.
- **Key files.** A leading byte-order mark and a trailing `\r` are ignored;
  a line is trimmed at both ends before it is classified (so a value cannot
  end in a literal space: write `\s`). `KeyFile::parse` enforces "the first
  group is `[Desktop Entry]`" itself (`MissingMainGroup`); an empty file is
  `MissingMainGroup` too.
- **`Exec`.** Tab separates arguments like a space (the specification says
  space only; a tab inside an argument is nothing a desktop file means). A
  quoted part inside an argument joins it (`WINEPREFIX="/a b"` is one
  argument, as GLib reads it). A `%` at the very end of the value is
  `UnknownFieldCode('%')`. Inside quotes `%%` is a literal `%`, a deprecated
  code is removed, any field code is `MisplacedFieldCode`. Targets are the
  files first, then the URLs; a URL that a file code cannot take (not
  `file://` with an empty or `localhost` host) is left out, and when no target
  is left the line runs once without one.
- **Hidden entries and ids.** Besides `visible`, an entry with `Hidden=true`
  is treated as not installed by `MimeApps`, `preferred_terminal` and
  `find_by_window_class` (a user file with `Hidden=true` deletes the system
  entry for them too). `AppCatalog::get` still returns it. Ids are matched
  exactly first and case-insensitively second wherever a list names them
  (`mimeapps.list`, `xdg-terminals.list`).
- **`mimeapps`.** Ids in a list keep or get their `.desktop` suffix; a repeated
  key keeps its first line (as the shell does). `MimeType` values are
  compared trimmed (the shell trims them). A `[Removed Associations]` line
  of file *j* removes an association from file *j* itself and every less
  important file and from the desktop files' own `MimeType` lists; for
  `[Default Applications]` only a strictly more important file's removal
  counts. **Difference from the shell:** `default_for` returns the first of
  `associations` when no file names a default, as this contract says; the
  shell's `dock::default_apps::resolve` returns none when several applications
  of the most preferred directory are candidates (Android's "ask which app").
  Everything else equals the shell, which the tests check against the shell's
  `READ_SCRIPT` and a restatement of its rules.
- **`terminals`.** Ids of `xdg-terminals.list` get `.desktop` when it is
  missing. `preferred_terminal` does not check `TryExec` (it has no `PATH`
  argument); it uses `should_show`, so `NoDisplay=true` terminals are not
  chosen in the fallback.
- **`Applications`.** One worker thread per service (started in
  `with_options`, ended when the last handle is dropped) scans on request;
  requests that pile up make one scan. The scan also returns the directories
  to watch (every visited directory, or the nearest existing ancestor of a
  missing applications directory); after each result the watches are
  reconciled (new ones added, vanished or kernel-dropped ones removed). A
  rescan whose result equals the previous one reports nothing; the callback of
  the first result always runs (`initial: true`). Within one directory,
  entries are visited in byte order of their names, so when a file and a
  subdirectory give the same id (`x-y.desktop` and `x/y.desktop`) the earlier
  name wins.
- **`launch`.** The working directory is the first of the override and `Path`
  that is a directory, else `$HOME` (the process's), else the inherited one.
  When an instance after the first fails to start, it is logged and the pids of
  the instances started so far are returned. Only the first command line of
  the terminal's `Exec` is used (it is expanded without targets).
- **`process`.** The pidfd registrations and the processes' state live in a
  thread-local registry of the loop's thread (`reap` module): a child is
  reaped, and its pipes drained, after every handle was dropped. `on_exit`
  registered after the end runs at once. A pipe is read at most 16 times
  (64 KiB each) per wakeup. A failed stdin write (`EPIPE`) discards the queue
  and closes stdin; the handle's `write_stdin` then fails with `BrokenPipe`.
  The stdin queue overwrites every byte once the pipe took it, never grows
  in place and is overwritten when dropped (the bytes may be a password).
  Every child `Process::spawn` and `launch` start closes, at its `exec`, every
  inherited descriptor but stdin, stdout and stderr: the forked child marks them
  close-on-exec (listing `/proc/self/fd` into a stack buffer; without
  `/proc`, every number below `RLIMIT_NOFILE`, at most 65536), since
  descriptors other threads receive without `O_CLOEXEC` (zbus 5) would
  reach it. `close_range(2)` is not used: `rustix` 1.1 has no binding and
  the crate has no `libc` dependency.
- **`native::reap_pid_file`.** As the script does, it resolves to
  `Some(extra)` after the signal was sent and the wait is over, also when the
  process still runs after 5 s (the script prints "ended" in any case). The
  pidfd is opened before `/proc/<pid>/cmdline` is read, so the process
  checked is the process signalled. A zombie child counts as ended (its pidfd
  is readable). `write_pid_file` uses `write_atomic` (the temporary name is
  `write_atomic`'s, not `<file>.tmp`).
- **Tests and the system tools.** `gio mime` agrees with `default_for` for
  every case in the tests. `xdg-mime query default` (xdg-utils 1.2, generic
  path) reads only the user's `mimeapps.list`, needs the `;` after the last
  id and then answers a different id than the specification when a list
  names several installed applications, so it is compared only on
  unambiguous lists. `desktop-file-validate` 0.28 does not check the keys
  required of an application (`Exec`) and of a link (`URL`); the parser
  rejects such files (the specification requires them), the test does not
  compare the two on exactly those fixtures.
