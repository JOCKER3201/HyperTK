//! HyperTK, no upstream counterpart: launching desktop entries. The fixture
//! program is a script the test writes next to its output; it records its
//! argv, environment, working directory, session and descriptors.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::{TEST_PATH, dispatch_until, scratch, watchdog, write};
use hypertk_core::EventLoop;
use hypertk_svc_desktop::{DesktopEntry, ExecError, LaunchOptions, TerminalChoice, launch};

const LIMIT: Duration = Duration::from_secs(15);

/// What the fixture program found, read back from its files.
struct Report {
    argv: Vec<String>,
    env: Vec<String>,
    cwd: PathBuf,
    /// pid, pgrp and session of a child of the program (`cat`).
    session: Vec<i64>,
    fds: Vec<String>,
}

/// Where the fixture program writes: set by the test, passed in the
/// environment (`HTK_OUT`).
struct Fixture {
    dir: PathBuf,
    program: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let dir = scratch(name);
        let program = dir.join("dump.sh");
        // The script is the "program" the entry's `Exec` names.
        write(
            &program,
            r#"out="$HTK_OUT/$$"
mkdir "$out" || exit 1
printf '%s\n' "$@" > "$out/argv.tmp"
pwd > "$out/cwd.tmp"
env > "$out/env.tmp"
cat /proc/self/stat > "$out/stat.tmp"
exec 4>&1
{ readlink /proc/self/fd/0; readlink /proc/self/fd/4; readlink /proc/self/fd/2; } > "$out/fds.tmp"
for f in argv cwd env stat fds; do mv "$out/$f.tmp" "$out/$f"; done
"#,
        );
        Fixture { dir, program }
    }

    /// An entry whose `Exec` runs the program with `args` (field codes
    /// allowed) and `extra` desktop lines.
    fn entry(&self, args: &str, extra: &str) -> DesktopEntry {
        let exec = format!("sh \"{}\" {args}", self.program.display());
        DesktopEntry::parse(
            &common::desktop("Fixture App", &exec, extra),
            "fixture.desktop",
            Path::new("/usr/share/applications/fixture.desktop"),
            None,
        )
        .unwrap()
    }

    fn options(&self) -> LaunchOptions {
        LaunchOptions {
            env: vec![
                ("PATH".into(), TEST_PATH.into()),
                ("HTK_OUT".into(), self.dir.clone().into_os_string()),
            ],
            ..LaunchOptions::default()
        }
    }

    /// Waits for the report of the process `pid`.
    fn report(&self, event_loop: &EventLoop, pid: u32) -> Report {
        let out = self.dir.join(pid.to_string());
        dispatch_until(event_loop, LIMIT, || out.join("fds").exists());
        let read = |name: &str| fs::read_to_string(out.join(name)).unwrap();
        let lines = |name: &str| read(name).lines().map(str::to_owned).collect::<Vec<_>>();
        let stat = read("stat");
        let after_name = &stat[stat.rfind(')').unwrap() + 1..];
        let session = after_name
            .split_whitespace()
            .skip(1)
            .take(4)
            .map(|field| field.parse().unwrap())
            .collect();
        Report {
            argv: lines("argv"),
            env: lines("env"),
            cwd: PathBuf::from(read("cwd").trim_end()),
            session,
            fds: lines("fds"),
        }
    }
}

fn variable(report: &Report, name: &str) -> Option<String> {
    report
        .env
        .iter()
        .find_map(|line| line.strip_prefix(&format!("{name}=")).map(str::to_owned))
}

#[test]
fn a_launched_program_gets_its_argv_environment_session_and_descriptors() {
    let fixture = Fixture::new("launch-basic");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let entry = fixture.entry("--flag %f --name=%c %%", "Path=/tmp");
    let mut options = fixture.options();
    options.files = vec![PathBuf::from("/data/one two.txt")];
    options.activation_token = Some("htk-token-1".to_owned());
    options.env.push(("HTK_EXTRA".into(), "extra-value".into()));
    let pids = launch(&event_loop, &entry, &options).unwrap();
    assert_eq!(pids.len(), 1);
    let report = fixture.report(&event_loop, pids[0]);
    assert_eq!(
        report.argv,
        ["--flag", "/data/one two.txt", "--name=Fixture App", "%"]
    );
    assert_eq!(
        variable(&report, "XDG_ACTIVATION_TOKEN").as_deref(),
        Some("htk-token-1")
    );
    assert_eq!(
        variable(&report, "DESKTOP_STARTUP_ID").as_deref(),
        Some("htk-token-1")
    );
    assert_eq!(
        variable(&report, "HTK_EXTRA").as_deref(),
        Some("extra-value")
    );
    assert_eq!(report.cwd, Path::new("/tmp").canonicalize().unwrap());
    // `cat`'s group and session are the program's pid: a session of its own.
    let pid = i64::from(pids[0]);
    assert_eq!(&report.session[1..3], [pid, pid]);
    // stdin, stdout and stderr are on /dev/null.
    assert_eq!(report.fds, ["/dev/null"; 3]);
}

#[test]
fn without_a_token_the_inherited_variables_are_removed() {
    let fixture = Fixture::new("launch-no-token");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let entry = fixture.entry("", "");
    let pids = launch(&event_loop, &entry, &fixture.options()).unwrap();
    let report = fixture.report(&event_loop, pids[0]);
    assert!(report.argv.iter().all(String::is_empty) || report.argv.is_empty());
    assert_eq!(variable(&report, "XDG_ACTIVATION_TOKEN"), None);
    assert_eq!(variable(&report, "DESKTOP_STARTUP_ID"), None);
}

#[test]
fn several_files_make_several_instances_for_single_codes() {
    let fixture = Fixture::new("launch-instances");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut options = fixture.options();
    options.files = vec!["/a".into(), "/b".into(), "/c".into()];
    let single = launch(&event_loop, &fixture.entry("%f", ""), &options).unwrap();
    assert_eq!(single.len(), 3);
    let mut seen: Vec<String> = single
        .iter()
        .map(|pid| fixture.report(&event_loop, *pid).argv.join(" "))
        .collect();
    seen.sort();
    assert_eq!(seen, ["/a", "/b", "/c"]);
    // `%F` is one process with every file.
    let fixture = Fixture::new("launch-instances-plural");
    let mut options = fixture.options();
    options.files = vec!["/a".into(), "/b".into()];
    let plural = launch(&event_loop, &fixture.entry("%F", ""), &options).unwrap();
    assert_eq!(plural.len(), 1);
    assert_eq!(fixture.report(&event_loop, plural[0]).argv, ["/a", "/b"]);
}

#[test]
fn urls_and_actions() {
    let fixture = Fixture::new("launch-urls");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let exec = format!("sh \"{}\"", fixture.program.display());
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=A\nExec={exec} main %U\nActions=second;\n\
         [Desktop Action second]\nName=Second\nExec={exec} --second %u\n"
    );
    let entry = DesktopEntry::parse(&text, "a.desktop", Path::new("/a.desktop"), None).unwrap();
    let mut options = fixture.options();
    options.urls = vec!["https://example.org/a b".to_owned()];
    options.files = vec!["/tmp/x y".into()];
    let main = launch(&event_loop, &entry, &options).unwrap();
    assert_eq!(
        fixture.report(&event_loop, main[0]).argv,
        // The files come before the URLs.
        ["main", "file:///tmp/x%20y", "https://example.org/a b"]
    );
    options.action = Some("second".to_owned());
    let second = launch(&event_loop, &entry, &options).unwrap();
    assert_eq!(second.len(), 2);
    let mut argvs: Vec<String> = second
        .iter()
        .map(|pid| fixture.report(&event_loop, *pid).argv.join(" "))
        .collect();
    argvs.sort();
    assert_eq!(
        argvs,
        [
            "--second file:///tmp/x%20y",
            "--second https://example.org/a b"
        ]
    );
    // An unknown action has no Exec.
    options.action = Some("nope".to_owned());
    let error = launch(&event_loop, &entry, &options).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn the_working_directory_falls_back_to_the_home_directory() {
    let fixture = Fixture::new("launch-cwd");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let elsewhere = scratch("launch-cwd-elsewhere");
    let home = scratch("launch-cwd-home");
    let mut options = fixture.options();
    // The child inherits this environment: HOME points into the scratch area.
    options
        .env
        .push(("HOME".into(), home.clone().into_os_string()));
    let canonical = |path: &Path| path.canonicalize().unwrap();

    // `Path` that exists.
    let entry = fixture.entry("", &format!("Path={}", elsewhere.display()));
    let report = fixture.report(
        &event_loop,
        launch(&event_loop, &entry, &options).unwrap()[0],
    );
    assert_eq!(canonical(&report.cwd), canonical(&elsewhere));

    // The override wins over `Path`.
    options.working_dir = Some(fixture.dir.clone());
    let report = fixture.report(
        &event_loop,
        launch(&event_loop, &entry, &options).unwrap()[0],
    );
    assert_eq!(canonical(&report.cwd), canonical(&fixture.dir));
    options.working_dir = None;

    // `Path` that is missing, or a file, falls back to $HOME; so does no
    // `Path` at all. The launcher's own HOME is what the fallback reads.
    let from_home = std::env::var_os("HOME").map(PathBuf::from);
    let Some(from_home) = from_home else {
        eprintln!("skipped: HOME is not set");
        return;
    };
    for extra in [
        "Path=/nonexistent/dir".to_owned(),
        format!("Path={}", fixture.program.display()),
        String::new(),
    ] {
        let entry = fixture.entry("", &extra);
        let report = fixture.report(
            &event_loop,
            launch(&event_loop, &entry, &options).unwrap()[0],
        );
        assert_eq!(canonical(&report.cwd), canonical(&from_home), "{extra:?}");
    }
}

#[test]
fn terminal_entries_run_in_the_terminal() {
    let fixture = Fixture::new("launch-terminal");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // The "terminal" is the fixture program too: it records the words the
    // launch puts after its own command line.
    let terminal_exec = format!("sh \"{}\" --terminal-flag", fixture.program.display());
    let terminal = Arc::new(
        DesktopEntry::parse(
            &common::desktop("Term", &terminal_exec, "Categories=TerminalEmulator;"),
            "term.desktop",
            Path::new("/term.desktop"),
            None,
        )
        .unwrap(),
    );
    let entry = DesktopEntry::parse(
        &common::desktop("Tool", "htop --tree %f", "Terminal=true"),
        "tool.desktop",
        Path::new("/tool.desktop"),
        None,
    )
    .unwrap();
    let choice = |exec_arg: &str| TerminalChoice {
        id: "term.desktop".to_owned(),
        action: None,
        exec_arg: exec_arg.to_owned(),
    };
    let mut options = fixture.options();
    options.files = vec!["/notes".into()];

    // Without a terminal the launch fails.
    let error = launch(&event_loop, &entry, &options).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);

    options.terminal = Some((choice("-e"), Arc::clone(&terminal)));
    let pids = launch(&event_loop, &entry, &options).unwrap();
    assert_eq!(
        fixture.report(&event_loop, pids[0]).argv,
        ["--terminal-flag", "-e", "htop", "--tree", "/notes"]
    );

    // An empty `exec_arg` adds nothing.
    let fixture2 = Fixture::new("launch-terminal-bare");
    let mut options = fixture2.options();
    options.files = vec!["/notes".into()];
    let terminal2_exec = format!("sh \"{}\" --terminal-flag", fixture2.program.display());
    let terminal2 = Arc::new(
        DesktopEntry::parse(
            &common::desktop("Term", &terminal2_exec, ""),
            "term.desktop",
            Path::new("/term.desktop"),
            None,
        )
        .unwrap(),
    );
    options.terminal = Some((choice(""), terminal2));
    let pids = launch(&event_loop, &entry, &options).unwrap();
    assert_eq!(
        fixture2.report(&event_loop, pids[0]).argv,
        ["--terminal-flag", "htop", "--tree", "/notes"]
    );
}

#[test]
fn launching_errors() {
    let fixture = Fixture::new("launch-errors");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let options = fixture.options();
    // A program that does not exist.
    let missing = DesktopEntry::parse(
        &common::desktop("M", "/nonexistent/program --x", ""),
        "m.desktop",
        Path::new("/m.desktop"),
        None,
    )
    .unwrap();
    assert_eq!(
        launch(&event_loop, &missing, &options).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    // An entry with a broken `Exec`.
    let broken = DesktopEntry::parse(
        &common::desktop("B", "prog \"unclosed", ""),
        "b.desktop",
        Path::new("/b.desktop"),
        None,
    )
    .unwrap();
    assert_eq!(
        launch(&event_loop, &broken, &options).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    // A D-Bus activatable entry without `Exec`: nothing to run here.
    let dbus = DesktopEntry::parse(
        "[Desktop Entry]\nType=Application\nName=D\nDBusActivatable=true\n",
        "d.desktop",
        Path::new("/d.desktop"),
        None,
    )
    .unwrap();
    let error = launch(&event_loop, &dbus, &options).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(exec_error(&error), Some(&ExecError::Missing));
    // An icon-only entry (NoDisplay, no `Exec`): the same typed error, and
    // nothing is started.
    let icon_only = DesktopEntry::parse(
        "[Desktop Entry]\nType=Application\nName=I\nIcon=i\nNoDisplay=true\n",
        "i.desktop",
        Path::new("/i.desktop"),
        None,
    )
    .unwrap();
    let error = launch(&event_loop, &icon_only, &options).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(exec_error(&error), Some(&ExecError::Missing));
    assert_eq!(
        fs::read_dir(&fixture.dir).unwrap().count(),
        1,
        "only dump.sh"
    );
    // A missing program is no `ExecError`; a broken `Exec` is.
    let error = launch(&event_loop, &missing, &options).unwrap_err();
    assert_eq!(exec_error(&error), None);
    let error = launch(&event_loop, &broken, &options).unwrap_err();
    assert_eq!(exec_error(&error), Some(&ExecError::UnterminatedQuote));
}

/// The `ExecError` inside a launch error.
fn exec_error(error: &std::io::Error) -> Option<&ExecError> {
    error.get_ref()?.downcast_ref::<ExecError>()
}

#[test]
fn launched_children_are_reaped() {
    let fixture = Fixture::new("launch-reap");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let entry = fixture.entry("", "");
    let pids = launch(&event_loop, &entry, &fixture.options()).unwrap();
    // The program finishes by itself; the loop reaps it through its pidfd.
    dispatch_until(&event_loop, LIMIT, || {
        !Path::new(&format!("/proc/{}", pids[0])).exists()
    });
}

#[test]
fn a_child_that_dies_by_a_signal_is_reaped_too() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let entry = DesktopEntry::parse(
        &common::desktop("S", "sh -c \"kill -9 \\\\$\\\\$\"", ""),
        "s.desktop",
        Path::new("/s.desktop"),
        None,
    )
    .unwrap();
    let mut options = LaunchOptions::default();
    options.env.push(("PATH".into(), TEST_PATH.into()));
    let pids = launch(&event_loop, &entry, &options).unwrap();
    dispatch_until(&event_loop, LIMIT, || {
        !Path::new(&format!("/proc/{}", pids[0])).exists()
    });
}

/// A descriptor another thread opened without `O_CLOEXEC` (as `zbus` receives
/// descriptors) must not reach a launched program: a logind inhibitor's
/// descriptor would keep the inhibition held for as long as the program lives.
#[test]
fn a_launched_program_does_not_inherit_descriptors_opened_without_cloexec() {
    use std::os::fd::AsRawFd;

    let fixture = Fixture::new("launch-descriptors");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // `pipe(2)` without flags, on another thread: both ends lack `FD_CLOEXEC`.
    let (read_end, write_end) = std::thread::spawn(|| rustix::pipe::pipe().unwrap())
        .join()
        .unwrap();
    let leaked = [read_end.as_raw_fd(), write_end.as_raw_fd()];
    // What each descriptor refers to (`pipe:[inode]`): the program looks for the pipe itself, not for the number,
    // which a descriptor of the shell's own (its script, its redirections) may share.
    let targets: Vec<String> = leaked
        .iter()
        .map(|fd| {
            fs::read_link(format!("/proc/self/fd/{fd}"))
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    let script = fixture.dir.join("fds.sh");
    write(
        &script,
        r#"while [ "$#" -ge 2 ]; do
  if [ "$(readlink "/proc/self/fd/$1")" = "$2" ]; then echo "$2 inherited"; else echo "$2 closed"; fi
  shift 2
done > "$HTK_OUT/fds.tmp"
mv "$HTK_OUT/fds.tmp" "$HTK_OUT/fds"
"#,
    );
    let exec = format!(
        "sh \"{}\" {} \"{}\" {} \"{}\"",
        script.display(),
        leaked[0],
        targets[0],
        leaked[1],
        targets[1]
    );
    let entry = DesktopEntry::parse(
        &common::desktop("Fixture App", &exec, ""),
        "fixture.desktop",
        Path::new("/usr/share/applications/fixture.desktop"),
        None,
    )
    .unwrap();
    launch(&event_loop, &entry, &fixture.options()).unwrap();
    let report = fixture.dir.join("fds");
    dispatch_until(&event_loop, LIMIT, || report.exists());
    assert_eq!(
        fs::read_to_string(&report).unwrap(),
        format!("{} closed\n{} closed\n", targets[0], targets[1])
    );
    // The descriptors stay open in the parent.
    assert!(rustix::io::fcntl_getfd(&read_end).is_ok());
    assert!(rustix::io::fcntl_getfd(&write_end).is_ok());
}
