// HyperTK, no upstream counterpart: integration test of how
// hypertk-wayland-client connects
// (wl_display_connect of libwayland 1.26.0, MIT): an absolute socket path,
// $WAYLAND_DISPLAY relative to $XDG_RUNTIME_DIR, $WAYLAND_SOCKET, the errors
// for a missing runtime directory and a too long path, and the
// WAYLAND_DEBUG=1 trace in libwayland's format.
//
// Everything that reads the environment runs in a child process (this test
// binary, re-run with one ignored test selected) with a cleared environment
// that holds only the test's private directory, so the user's session is
// never seen. The child tests do nothing unless HYPERTK_WL_CHILD=1.

mod support;

use std::os::fd::AsRawFd as _;
use std::process::{Command, Output, Stdio};

use hypertk_wayland_client::Connection;
use support::*;

const CHILD_FLAG: &str = "HYPERTK_WL_CHILD";

fn is_child() -> bool {
    std::env::var_os(CHILD_FLAG).is_some_and(|v| v == "1")
}

/// Runs the ignored test `name` of this binary in a child with exactly the
/// environment `vars`.
fn run_child(name: &str, vars: &[(&str, String)]) -> Output {
    let exe = std::env::current_exe().expect("test binary");
    let mut command = Command::new(exe);
    command
        .args([
            name,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(CHILD_FLAG, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in vars {
        command.env(k, v);
    }
    let output = command.output().expect("run the child test");
    assert!(
        output.status.success(),
        "child {name} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The child's work: connect from the environment, bind, round-trip.
fn child_session() {
    let conn = Connection::connect(None).expect("connect from the environment");
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"abc", 1);
    object.marshal(
        PING,
        vec![hypertk_wayland_client::RawArgument::Uint(4)],
        None,
        0,
    );
    conn.roundtrip().expect("roundtrip");
    object.marshal_destroy(DESTROY, vec![]);
    conn.roundtrip().expect("roundtrip");
}

#[test]
#[ignore = "child process of connect_from_wayland_display"]
fn child_connect_env() {
    if is_child() {
        child_session();
    }
}

#[test]
#[ignore = "child process of connect_error_cases"]
fn child_connect_errors() {
    if !is_child() {
        return;
    }
    // XDG_RUNTIME_DIR is not set: ENOENT for a relative name.
    let err = Connection::connect(Some("wayland-test")).expect_err("no runtime dir");
    assert_eq!(err.raw_os_error(), Some(2), "ENOENT");
    // A relative runtime directory is invalid too.
    let err = Connection::connect(None).expect_err("still no runtime dir");
    assert_eq!(err.raw_os_error(), Some(2));
    // An absolute path longer than sun_path.
    let long = format!("/tmp/{}", "x".repeat(120));
    let err = Connection::connect(Some(&long)).expect_err("too long");
    assert_eq!(err.raw_os_error(), Some(36), "ENAMETOOLONG");
    // A path where nothing listens.
    let err = Connection::connect(Some("/nonexistent-hypertk-socket")).expect_err("absent");
    assert_eq!(err.raw_os_error(), Some(2));
}

#[test]
fn connect_by_absolute_path() {
    let _w = Watchdog::new("connect_by_absolute_path", 30);
    let dir = ShortTempDir::new("wl");
    let (_server, _) = start(Listen::Socket(dir.path().to_path_buf(), "wayland-t".into()));
    let path = dir.path().join("wayland-t");
    let conn = Connection::connect(Some(path.to_str().expect("utf-8"))).expect("connect");
    let (_registry, compositor) = bind_compositor(&conn);
    assert_eq!(compositor.class(), "test_compositor");
}

#[test]
fn connect_from_wayland_display() {
    let _w = Watchdog::new("connect_from_wayland_display", 60);
    let dir = ShortTempDir::new("wl");
    let (server, _) = start(Listen::Socket(dir.path().to_path_buf(), "wayland-t".into()));
    let runtime = dir.path().to_str().expect("utf-8").to_owned();
    run_child(
        "child_connect_env",
        &[
            ("XDG_RUNTIME_DIR", runtime),
            ("WAYLAND_DISPLAY", "wayland-t".into()),
        ],
    );
    let seen = server.wait_seen(3);
    assert!(matches!(
        seen[0],
        Seen::Created {
            bytes: 3,
            extra: 1,
            ..
        }
    ));
    assert_eq!(seen[1], Seen::Ping(4));
    assert!(matches!(seen[2], Seen::Destroyed(_)));
}

#[test]
fn connect_from_wayland_socket() {
    let _w = Watchdog::new("connect_from_wayland_socket", 60);
    let (server, fd) = start(Listen::Pair);
    let fd = fd.expect("client end");
    // The child inherits the fd (CLOEXEC cleared on purpose).
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).expect("clear CLOEXEC");
    let dir = ShortTempDir::new("wl");
    run_child(
        "child_connect_env",
        &[
            ("WAYLAND_SOCKET", fd.as_raw_fd().to_string()),
            // WAYLAND_SOCKET wins over these.
            (
                "XDG_RUNTIME_DIR",
                dir.path().to_str().expect("utf-8").to_owned(),
            ),
            ("WAYLAND_DISPLAY", "nothing-listens-here".into()),
        ],
    );
    drop(fd);
    assert_eq!(server.wait_seen(3).len(), 3);
}

#[test]
fn connect_error_cases() {
    let _w = Watchdog::new("connect_error_cases", 60);
    run_child("child_connect_errors", &[]);
}

#[test]
fn wayland_debug_trace() {
    let _w = Watchdog::new("wayland_debug_trace", 60);
    let dir = ShortTempDir::new("wl");
    let (_server, _) = start(Listen::Socket(dir.path().to_path_buf(), "wayland-t".into()));
    let runtime = dir.path().to_str().expect("utf-8").to_owned();
    let output = run_child(
        "child_connect_env",
        &[
            ("XDG_RUNTIME_DIR", runtime),
            ("WAYLAND_DISPLAY", "wayland-t".into()),
            ("WAYLAND_DEBUG", "1".into()),
            ("NO_COLOR", "1".into()),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Every trace line is "[HH:MM:SS.uuuuuu] " plus the message.
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|l| l.starts_with('[') && l.as_bytes().get(17) == Some(&b' '))
        .map(|l| &l[18..])
        .collect();
    let has = |needle: &str| lines.contains(&needle);
    let starts = |prefix: &str| lines.iter().any(|l| l.starts_with(prefix));
    assert!(
        has("{Default Queue}  -> wl_display#1.get_registry(new id wl_registry#2)"),
        "request trace in:\n{stderr}"
    );
    assert!(
        has("{Default Queue}  -> wl_display#1.sync(new id wl_callback#3)"),
        "sync trace in:\n{stderr}"
    );
    assert!(
        has("{Default Queue} wl_callback#3.done(0)"),
        "callback trace in:\n{stderr}"
    );
    assert!(
        has("{Default Queue}  -> test_object#4.destroy()"),
        "destructor trace in:\n{stderr}"
    );
    assert!(
        starts("{Default Queue} wl_registry#2.global(1, \"test_compositor\", 3)"),
        "event trace in:\n{stderr}"
    );
    assert!(
        has("{Display Queue} wl_display#1.delete_id(3)"),
        "display queue trace in:\n{stderr}"
    );
    assert!(
        starts(
            "{Default Queue}  -> wl_registry#2.bind(1, \"test_compositor\", 3, new id [unknown]#3)"
        ),
        "untyped new_id in:\n{stderr}"
    );
    assert!(
        starts("{Default Queue}  -> test_compositor#3.create_object(new id test_object#4, fd "),
        "fd argument in:\n{stderr}"
    );
    assert!(
        has("{Default Queue} discarded test_object#4.pong(4)"),
        "event of an object without dispatcher in:\n{stderr}"
    );
}
