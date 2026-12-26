//! HyperTK, no upstream counterpart: child processes on the event loop,
//! with `/bin/sh -c` children in a cleared environment.

mod common;

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{TEST_PATH, dispatch_for, dispatch_until, scratch, watchdog};
use hypertk_core::{EventLoop, Signal};
use hypertk_svc_desktop::process::run;
use hypertk_svc_desktop::{Output, Process, ProcessBuilder, ProcessExit, StdioMode};

const LIMIT: Duration = Duration::from_secs(15);

fn shell(script: &str) -> ProcessBuilder {
    let mut builder = ProcessBuilder::new(["/bin/sh", "-c", script]);
    builder.env_clear = true;
    builder.env = vec![("PATH".into(), TEST_PATH.into())];
    builder
}

fn piped(script: &str) -> ProcessBuilder {
    let mut builder = shell(script);
    builder.stdout = StdioMode::Pipe;
    builder.stderr = StdioMode::Pipe;
    builder
}

/// Runs a builder to its end on the loop.
fn finish(event_loop: &EventLoop, builder: ProcessBuilder) -> Output {
    let future = run(event_loop, builder).unwrap();
    event_loop.block_on(future).unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn gone(pid: u32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn output_and_exit_codes() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let output = finish(&event_loop, shell("printf out; printf err >&2; exit 3"));
    assert_eq!(text(&output.stdout), "out");
    assert_eq!(text(&output.stderr), "err");
    assert_eq!(
        output.exit,
        ProcessExit {
            code: Some(3),
            signal: None,
            timed_out: false
        }
    );
    assert!(!output.exit.success());
    let ok = finish(&event_loop, shell("true"));
    assert!(ok.exit.success());
    assert!(ok.stdout.is_empty());
    // A child killed by a signal has no exit code.
    let killed = finish(&event_loop, shell("kill -9 $$"));
    assert_eq!(
        killed.exit,
        ProcessExit {
            code: None,
            signal: Some(9),
            timed_out: false
        }
    );
}

#[test]
fn a_program_that_does_not_exist_is_an_error() {
    let event_loop = EventLoop::new().unwrap();
    let error =
        Process::spawn(&event_loop, ProcessBuilder::new(["/nonexistent/program"])).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    let error = Process::spawn(&event_loop, ProcessBuilder::default()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn program_is_looked_up_in_the_path() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = ProcessBuilder::new(["sh", "-c", "echo found"]);
    builder.env_clear = true;
    builder.env = vec![("PATH".into(), TEST_PATH.into())];
    let output = finish(&event_loop, builder);
    assert_eq!(text(&output.stdout), "found\n");
}

#[test]
fn lines_are_split_across_partial_writes() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let script = "printf 'ab'; sleep 0.15; printf 'cd\\nef'; sleep 0.15; printf 'gh\\r\\n\\nlast'; \
                  printf 'e1\\ne2\\n' >&2; printf '\\377bad\\n'";
    let process = Process::spawn(&event_loop, piped(script)).unwrap();
    let lines: Rc<RefCell<Vec<String>>> = Rc::default();
    let errors: Rc<RefCell<Vec<String>>> = Rc::default();
    let (sink, sink_err) = (Rc::clone(&lines), Rc::clone(&errors));
    process.on_stdout_line(move |line| sink.borrow_mut().push(line.to_owned()));
    process.on_stderr_line(move |line| sink_err.borrow_mut().push(line.to_owned()));
    let done: Rc<RefCell<Option<Output>>> = Rc::default();
    let result = Rc::clone(&done);
    process.on_exit(move |output| *result.borrow_mut() = Some(output.clone()));
    dispatch_until(&event_loop, LIMIT, || done.borrow().is_some());
    // `\n` ends a line, a `\r` stays, the last line has no terminator, invalid
    // UTF-8 is replaced.
    assert_eq!(*lines.borrow(), ["abcd", "efgh\r", "", "last\u{fffd}bad"]);
    assert_eq!(*errors.borrow(), ["e1", "e2"]);
    // Without `collect` nothing is kept.
    assert!(done.borrow().as_ref().unwrap().stdout.is_empty());
}

#[test]
fn the_last_line_without_a_newline_is_delivered_at_eof() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, piped("printf 'one\\ntwo'")).unwrap();
    let lines: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = Rc::clone(&lines);
    process.on_stdout_line(move |line| sink.borrow_mut().push(line.to_owned()));
    let output = event_loop.block_on(process.wait()).unwrap();
    assert_eq!(*lines.borrow(), ["one", "two"]);
    assert!(output.exit.success());
}

#[test]
fn stdin_is_written_on_the_loop() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = piped("cat");
    builder.stdin = StdioMode::Pipe;
    builder.collect = true;
    let process = Process::spawn(&event_loop, builder).unwrap();
    // More than a pipe holds (64 KiB): the rest waits for the pipe to drain.
    let data: Vec<u8> = (0..1_000_000u32).map(|n| (n % 251) as u8).collect();
    process.write_stdin(&data).unwrap();
    process.write_stdin(b"tail").unwrap();
    process.close_stdin();
    assert_eq!(
        process.write_stdin(b"late").unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
    let output = event_loop.block_on(process.wait()).unwrap();
    assert!(output.exit.success());
    assert_eq!(output.stdout.len(), data.len() + 4);
    assert_eq!(&output.stdout[..data.len()], &data[..]);
    assert_eq!(&output.stdout[data.len()..], b"tail");
}

#[test]
fn a_child_that_closes_stdin_does_not_break_the_writer() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = piped("exec 0<&-; sleep 0.2");
    builder.stdin = StdioMode::Pipe;
    let process = Process::spawn(&event_loop, builder).unwrap();
    dispatch_for(&event_loop, Duration::from_millis(100));
    // The pipe has no reader: the bytes are dropped, not a crash.
    let _ = process.write_stdin(&vec![0u8; 100_000]);
    let output = event_loop.block_on(process.wait()).unwrap();
    assert!(output.exit.success());
}

#[test]
fn writing_to_a_child_without_a_stdin_pipe_fails() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, shell("true")).unwrap();
    assert_eq!(
        process.write_stdin(b"x").unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    event_loop.block_on(process.wait()).unwrap();
}

#[test]
fn environment_and_working_directory() {
    let dir = scratch("process-env");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = shell("pwd; printf '%s\\n' \"$HTK_A\" \"$HTK_B\" \"${HTK_C-unset}\"");
    builder.env.push(("HTK_A".into(), "alpha".into()));
    builder.env.push(("HTK_B".into(), "beta".into()));
    builder.env.push(("HTK_C".into(), "gamma".into()));
    builder.env_remove = vec!["HTK_C".into()];
    builder.working_dir = Some(dir.clone());
    let output = finish(&event_loop, builder);
    let lines: Vec<String> = text(&output.stdout).lines().map(str::to_owned).collect();
    assert_eq!(
        Path::new(&lines[0]).canonicalize().unwrap(),
        dir.canonicalize().unwrap()
    );
    assert_eq!(lines[1..], ["alpha", "beta", "unset"]);

    // Without `env_clear` the parent's environment is inherited; a variable
    // the builder removes is gone.
    let mut inherit = ProcessBuilder::new([
        "/bin/sh",
        "-c",
        "echo \"${PATH+has-path}\" \"${HTK_A-none}\"",
    ]);
    inherit.env = vec![("HTK_A".into(), "set".into())];
    let output = finish(&event_loop, inherit);
    assert_eq!(text(&output.stdout), "has-path set\n");
    let mut removed = ProcessBuilder::new(["/bin/sh", "-c", "echo \"${HTK_GONE-removed}\""]);
    removed.env = vec![("HTK_GONE".into(), "present".into())];
    removed.env_remove = vec!["HTK_GONE".into()];
    let output = finish(&event_loop, removed);
    assert_eq!(text(&output.stdout), "removed\n");
}

/// The session id of a process, from `/proc/<pid>/stat` (field 6).
fn stat_fields(stat: &str) -> Vec<i64> {
    // The command name may hold spaces and parentheses: after the last `)`.
    let rest = &stat[stat.rfind(')').unwrap() + 1..];
    rest.split_whitespace()
        .skip(1)
        .take(4)
        .map(|field| field.parse().unwrap())
        .collect()
}

#[test]
fn a_new_session_makes_the_child_its_leader() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // `cat` is a child of the shell and shares its session and group.
    let mut builder = shell("cat /proc/self/stat; exec 1>&-");
    builder.stdout = StdioMode::Pipe;
    builder.collect = true;
    builder.new_session = true;
    let process = Process::spawn(&event_loop, builder).unwrap();
    let pid = i64::from(process.pid());
    let output = event_loop.block_on(process.wait()).unwrap();
    // After the command name: ppid, pgrp, session.
    let fields = stat_fields(&text(&output.stdout));
    assert_eq!(
        (fields[1], fields[2]),
        (pid, pid),
        "group and session are the shell's pid"
    );

    let mut same = shell("cat /proc/self/stat");
    same.stdout = StdioMode::Pipe;
    same.collect = true;
    let process = Process::spawn(&event_loop, same).unwrap();
    let pid = i64::from(process.pid());
    let output = event_loop.block_on(process.wait()).unwrap();
    let fields = stat_fields(&text(&output.stdout));
    assert_ne!(
        fields[2], pid,
        "without `new_session` the session is the parent's"
    );
}

#[test]
fn the_child_does_not_inherit_the_blocked_signal_mask() {
    // `EventLoop::new` blocks SIGTERM in this thread; the child must get it.
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let output = finish(&event_loop, shell("grep SigBlk /proc/self/status"));
    assert_eq!(text(&output.stdout).trim(), "SigBlk:\t0000000000000000");
}

/// A descriptor another thread opened without `O_CLOEXEC` (as `zbus` receives
/// descriptors) must not reach a child: a logind inhibitor's descriptor would
/// keep the inhibition held for as long as the child lives.
#[test]
fn the_child_does_not_inherit_descriptors_opened_without_cloexec() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // `pipe(2)` without flags: both ends lack `FD_CLOEXEC`.
    let (read_end, write_end) = std::thread::spawn(|| rustix::pipe::pipe().unwrap())
        .join()
        .unwrap();
    for end in [&read_end, &write_end] {
        let flags = rustix::io::fcntl_getfd(end).unwrap();
        assert!(
            !flags.contains(rustix::io::FdFlags::CLOEXEC),
            "leaked on purpose"
        );
    }
    let leaked = [read_end.as_raw_fd(), write_end.as_raw_fd()];
    // The child looks for the pipes themselves (`pipe:[inode]`), not for the numbers, which a descriptor of the
    // shell's own may share.
    let targets: Vec<String> = leaked
        .iter()
        .map(|fd| {
            std::fs::read_link(format!("/proc/self/fd/{fd}"))
                .unwrap()
                .display()
                .to_string()
        })
        .collect();
    let script = format!(
        "for pair in '{} {}' '{} {}'; do set -- $pair; \
         if [ \"$(readlink /proc/self/fd/$1)\" = \"$2\" ]; then echo \"$2 inherited\"; \
         else echo \"$2 closed\"; fi; done",
        leaked[0], targets[0], leaked[1], targets[1]
    );
    let output = finish(&event_loop, shell(&script));
    assert_eq!(
        text(&output.stdout),
        format!("{} closed\n{} closed\n", targets[0], targets[1]),
        "stderr: {}",
        text(&output.stderr)
    );
    // The descriptors stay open in the parent.
    assert!(rustix::io::fcntl_getfd(&read_end).is_ok());
    // Stdio passed on purpose still works, also with a stdin pipe.
    let mut builder = piped("cat");
    builder.stdin = StdioMode::Pipe;
    builder.collect = true;
    let process = Process::spawn(&event_loop, builder).unwrap();
    process.write_stdin(b"through stdin").unwrap();
    process.close_stdin();
    let output = event_loop.block_on(process.wait()).unwrap();
    assert_eq!(text(&output.stdout), "through stdin");
    // A program that cannot be executed is still reported by `spawn` (the
    // standard library's error pipe survives).
    let error =
        Process::spawn(&event_loop, ProcessBuilder::new(["/nonexistent/program"])).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn kill_sends_signals_through_the_pidfd() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, shell("sleep 30")).unwrap();
    assert!(process.is_running());
    process.kill(Signal::Term).unwrap();
    let output = event_loop.block_on(process.wait()).unwrap();
    assert_eq!(output.exit.signal, Some(15));
    assert!(!output.exit.timed_out);
    assert!(!process.is_running());
    // The child is gone: killing it is not an error.
    process.kill(Signal::Term).unwrap();
    process.kill(Signal::Hup).unwrap();

    let process = Process::spawn(
        &event_loop,
        shell("trap 'exit 7' USR1; while :; do sleep 0.05; done"),
    )
    .unwrap();
    dispatch_for(&event_loop, Duration::from_millis(300));
    process.kill(Signal::Usr1).unwrap();
    let output = event_loop.block_on(process.wait()).unwrap();
    assert_eq!(output.exit.code, Some(7));
}

#[test]
fn reaping_leaves_no_zombie() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, shell("exit 0")).unwrap();
    let pid = process.pid();
    event_loop.block_on(process.wait()).unwrap();
    // `waitid` ran before the exit was reported: `/proc/<pid>` is gone.
    assert!(gone(pid), "pid {pid} is still there");
}

#[test]
fn a_timeout_terminates_the_child() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = shell("sleep 30");
    builder.timeout = Some(Duration::from_millis(300));
    let start = Instant::now();
    let output = finish(&event_loop, builder);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(output.exit.signal, Some(15));
    assert!(output.exit.timed_out);
}

#[test]
fn a_timeout_kills_a_child_that_ignores_term() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = shell("trap '' TERM; while :; do sleep 0.05; done");
    builder.timeout = Some(Duration::from_millis(300));
    let start = Instant::now();
    let output = finish(&event_loop, builder);
    let elapsed = start.elapsed();
    // SIGTERM at 0.3 s, SIGKILL 2 s later.
    assert!(elapsed >= Duration::from_millis(2200), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(6), "{elapsed:?}");
    assert_eq!(output.exit.signal, Some(9));
    assert!(output.exit.timed_out);
}

#[test]
fn a_timeout_that_is_not_reached_does_nothing() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = shell("exit 4");
    builder.timeout = Some(Duration::from_millis(200));
    let output = finish(&event_loop, builder);
    assert_eq!(output.exit.code, Some(4));
    assert!(!output.exit.timed_out);
    dispatch_for(&event_loop, Duration::from_millis(500));
}

#[test]
fn a_grandchild_holding_a_pipe_delays_the_report_by_two_seconds() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // The shell exits at once; its background `sleep` keeps stdout open.
    let mut builder = piped("sleep 3 & echo hello");
    builder.collect = true;
    let start = Instant::now();
    let output = finish(&event_loop, builder);
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(1800), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(2900), "{elapsed:?}");
    assert_eq!(text(&output.stdout), "hello\n");
    assert!(output.exit.success());
}

#[test]
fn dropping_the_handle_terminates_the_child() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, shell("sleep 30")).unwrap();
    let pid = process.pid();
    assert!(!gone(pid));
    drop(process);
    // The reaping goes on without a handle.
    dispatch_until(&event_loop, LIMIT, || gone(pid));
}

#[test]
fn a_detached_child_outlives_the_handle() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(&event_loop, shell("sleep 1")).unwrap();
    let pid = process.pid();
    process.detach();
    dispatch_for(&event_loop, Duration::from_millis(400));
    assert!(!gone(pid), "the child was terminated");
    // It ends by itself and is reaped.
    dispatch_until(&event_loop, LIMIT, || gone(pid));
}

#[test]
fn on_exit_and_wait_see_the_same_output() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut builder = piped("echo one; echo two >&2");
    builder.collect = true;
    let process = Process::spawn(&event_loop, builder).unwrap();
    let heard: Rc<RefCell<Option<Output>>> = Rc::default();
    let sink = Rc::clone(&heard);
    process.on_exit(move |output| *sink.borrow_mut() = Some(output.clone()));
    let waited = event_loop.block_on(process.wait()).unwrap();
    assert_eq!(heard.borrow().as_ref(), Some(&waited));
    assert_eq!(text(&waited.stdout), "one\n");
    assert_eq!(text(&waited.stderr), "two\n");
    // A callback registered after the end still runs, once.
    let late: Rc<RefCell<u32>> = Rc::default();
    let count = Rc::clone(&late);
    process.on_exit(move |_| *count.borrow_mut() += 1);
    assert_eq!(*late.borrow(), 1);
    // `wait` after the end resolves at once.
    assert_eq!(event_loop.block_on(process.wait()).unwrap(), waited);
}

#[test]
fn many_children_at_once() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let futures: Vec<_> = (0..20)
        .map(|n| run(&event_loop, shell(&format!("printf {n}; exit {n}"))).unwrap())
        .collect();
    for (n, future) in futures.into_iter().enumerate() {
        let output = event_loop.block_on(future).unwrap();
        assert_eq!(text(&output.stdout), n.to_string());
        assert_eq!(output.exit.code, Some(i32::try_from(n).unwrap()));
    }
}

// Review regression: every read searched the whole unfinished line again for
// a newline, so a long line arriving in pipe-sized pieces cost quadratic
// time (64 MiB took minutes and starved the loop).
#[test]
fn a_long_line_is_scanned_once() {
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let process = Process::spawn(
        &event_loop,
        piped("head -c 67108864 /dev/zero; printf '\\nend\\n'"),
    )
    .unwrap();
    let lines: Rc<RefCell<Vec<usize>>> = Rc::default();
    let sink = Rc::clone(&lines);
    process.on_stdout_line(move |line| sink.borrow_mut().push(line.len()));
    let started = Instant::now();
    let output = event_loop.block_on(process.wait()).unwrap();
    let elapsed = started.elapsed();
    assert!(output.exit.success());
    // The NUL bytes are valid UTF-8: one character each.
    assert_eq!(*lines.borrow(), [67_108_864, 3]);
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
}
