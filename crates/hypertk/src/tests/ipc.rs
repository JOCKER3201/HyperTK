// HyperTK, no upstream counterpart: tests of the IPC server and client
// (wire format version 1, `ipc.rs` module documentation).
//
// The server runs on the test thread's event loop; the blocking client runs
// on a second thread while the loop dispatches. Sockets live in a
// `ShortTempDir`.

use std::cell::RefCell;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_core::testing::ShortTempDir;

use crate::ipc::{
    IpcFunctionInfo, IpcHandler, IpcServer, IpcTargetInfo, IpcType, IpcValue, call_at,
    run_cli_with, show_at, socket_path,
};

/// Runs `client` on another thread while the loop serves; 10 s at most.
fn with_client<T: Send + 'static>(
    event_loop: &EventLoop,
    client: impl FnOnce() -> T + Send + 'static,
) -> T {
    let thread = thread::spawn(client);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !thread.is_finished() {
        assert!(Instant::now() < deadline, "the IPC client hung");
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    thread.join().expect("client thread")
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

/// A server with the functions of the tests.
fn server(dir: &ShortTempDir) -> (IpcServer, IpcHandler, Rc<RefCell<Vec<String>>>) {
    let server = IpcServer::bind_at(&dir.path().join("test.sock")).expect("bind");
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let shell = IpcHandler::new(&server, "shell");
    {
        let calls = calls.clone();
        shell
            .function(
                "drawer",
                &[("panel", IpcType::String)],
                IpcType::Void,
                move |args| {
                    calls.borrow_mut().push(format!("drawer {:?}", args));
                    IpcValue::Void
                },
            )
            .function(
                "add",
                &[("a", IpcType::Int), ("b", IpcType::Int)],
                IpcType::Int,
                |args| match args {
                    [IpcValue::Int(a), IpcValue::Int(b)] => IpcValue::Int(a + b),
                    _ => IpcValue::Void,
                },
            )
            .function(
                "half",
                &[("x", IpcType::Real)],
                IpcType::Real,
                |args| match args {
                    [IpcValue::Real(x)] => IpcValue::Real(x / 2.0),
                    _ => IpcValue::Void,
                },
            )
            .function(
                "not",
                &[("b", IpcType::Bool)],
                IpcType::Bool,
                |args| match args {
                    [IpcValue::Bool(b)] => IpcValue::Bool(!b),
                    _ => IpcValue::Void,
                },
            )
            .function(
                "greet",
                &[("name", IpcType::String)],
                IpcType::String,
                |args| match args {
                    [IpcValue::String(name)] => IpcValue::String(format!("hello {name}")),
                    _ => IpcValue::Void,
                },
            )
            .function("count", &[], IpcType::Real, |_| IpcValue::Int(3));
    }
    (server, shell, calls)
}

#[test]
fn calls_of_every_type() {
    let event_loop = EventLoop::new().expect("loop");
    let dir = ShortTempDir::new("ipc").expect("dir");
    let (server, _shell, calls) = server(&dir);
    let path = server.path();
    let results = with_client(&event_loop, move || {
        let call = |function: &str, args: &[&str]| {
            call_at(&path, "shell", function, &strings(args)).expect("io")
        };
        vec![
            call("drawer", &["left"]),
            call("add", &["40", "2"]),
            call("half", &["2.5"]),
            call("not", &["1"]),
            call("not", &["false"]),
            call("greet", &["world"]),
            // An int result of a real function becomes a real.
            call("count", &[]),
        ]
    });
    assert_eq!(
        results,
        vec![
            Ok(IpcValue::Void),
            Ok(IpcValue::Int(42)),
            Ok(IpcValue::Real(1.25)),
            Ok(IpcValue::Bool(false)),
            Ok(IpcValue::Bool(true)),
            Ok(IpcValue::String("hello world".into())),
            Ok(IpcValue::Real(3.0)),
        ]
    );
    assert_eq!(
        calls.borrow().as_slice(),
        &[format!("drawer {:?}", [IpcValue::String("left".into())])]
    );
}

#[test]
fn call_errors() {
    let event_loop = EventLoop::new().expect("loop");
    let dir = ShortTempDir::new("ipc").expect("dir");
    let (server, _shell, calls) = server(&dir);
    let path = server.path();
    let results = with_client(&event_loop, move || {
        let call = |target: &str, function: &str, args: &[&str]| {
            call_at(&path, target, function, &strings(args)).expect("io")
        };
        vec![
            call("shell", "add", &["1"]),
            call("shell", "add", &["1", "x"]),
            call("shell", "half", &["one"]),
            call("shell", "not", &["yes"]),
            call("shell", "drawer", &[]),
            call("nothing", "drawer", &["a"]),
            call("shell", "nothing", &[]),
        ]
    });
    let messages: Vec<String> = results
        .into_iter()
        .map(|r| r.expect_err("an error"))
        .collect();
    assert_eq!(
        messages,
        [
            "shell.add takes 2 arguments, got 1",
            "argument b: expected int, got \"x\"",
            "argument x: expected real, got \"one\"",
            "argument b: expected bool, got \"yes\"",
            "shell.drawer takes 1 argument, got 0",
            "no target nothing",
            "target shell has no function nothing",
        ]
    );
    assert!(calls.borrow().is_empty());
}

#[test]
fn show_lists_targets_in_registration_order() {
    let event_loop = EventLoop::new().expect("loop");
    let dir = ShortTempDir::new("ipc").expect("dir");
    let (server, _shell, _calls) = server(&dir);
    let osd = IpcHandler::new(&server, "osd");
    osd.function("volume", &[], IpcType::Void, |_| IpcValue::Void);
    let path = server.path();
    let targets = with_client(&event_loop, move || show_at(&path).expect("show"));
    assert_eq!(targets, server.targets());
    assert_eq!(
        targets
            .iter()
            .map(|t| t.target.as_str())
            .collect::<Vec<_>>(),
        ["shell", "osd"]
    );
    assert_eq!(
        targets[0].functions[0],
        IpcFunctionInfo {
            name: "drawer".into(),
            params: vec![("panel".into(), IpcType::String)],
            returns: IpcType::Void,
        }
    );
    assert_eq!(
        targets[0]
            .functions
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["drawer", "add", "half", "not", "greet", "count"]
    );

    // Dropping a handler unregisters its target; a second handler of a
    // name replaces the first.
    drop(osd);
    let replacement = IpcHandler::new(&server, "shell");
    replacement.function("only", &[], IpcType::Bool, |_| IpcValue::Bool(true));
    assert_eq!(
        server.targets(),
        vec![IpcTargetInfo {
            target: "shell".into(),
            functions: vec![IpcFunctionInfo {
                name: "only".into(),
                params: Vec::new(),
                returns: IpcType::Bool,
            }],
        }]
    );
    drop(_shell);
    assert_eq!(
        server.targets().len(),
        1,
        "the old handler's drop is harmless"
    );
}

#[test]
fn stale_and_live_sockets() {
    let _event_loop = EventLoop::new().expect("loop");
    let dir = ShortTempDir::new("ipc").expect("dir");
    let path = dir.path().join("stale.sock");
    // A socket file nobody listens on.
    drop(UnixListener::bind(&path).expect("listener"));
    assert!(path.exists());
    let server = IpcServer::bind_at(&path).expect("the stale socket is replaced");
    // A live one.
    let error = IpcServer::bind_at(&path).expect_err("in use");
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    // A file that is not a socket is left alone.
    let file = dir.path().join("file.sock");
    std::fs::write(&file, b"x").expect("file");
    assert!(IpcServer::bind_at(&file).is_err());
    assert!(file.exists());
    drop(server);
    assert!(!path.exists(), "the socket goes with the server");
}

#[test]
fn socket_paths_need_valid_names() {
    for name in ["", ".", "..", "a/b", "a b", "ä"] {
        assert_eq!(socket_path(name), None, "{name:?}");
    }
}

/// `run_cli_with`'s exit code, stdout and stderr.
fn cli(socket: Option<PathBuf>, words: &[&str]) -> (u8, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_cli_with("prog", socket, &strings(words), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).expect("utf-8"),
        String::from_utf8(err).expect("utf-8"),
    )
}

#[test]
fn cli_exit_codes() {
    // Usage errors: 2, before any connection.
    for words in [
        &[][..],
        &["call"],
        &["call", "shell"],
        &["show", "x"],
        &["shell"],
    ] {
        let (code, out, err) = cli(None, words);
        assert_eq!(code, 2, "{words:?}");
        assert!(out.is_empty());
        assert!(err.starts_with("usage: prog ipc call"), "{err}");
    }
    let (code, out, _) = cli(None, &["--help"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("usage:"));
    // No socket path, nobody listening: 1.
    assert_eq!(cli(None, &["shell", "drawer"]).0, 1);
    let dir = ShortTempDir::new("ipc").expect("dir");
    assert_eq!(cli(Some(dir.path().join("none.sock")), &["show"]).0, 1);

    let event_loop = EventLoop::new().expect("loop");
    let (server, _shell, _calls) = server(&dir);
    let path = server.path();
    let results = with_client(&event_loop, move || {
        vec![
            cli(Some(path.clone()), &["call", "shell", "add", "2", "3"]),
            cli(Some(path.clone()), &["shell", "greet", "you"]),
            cli(Some(path.clone()), &["shell", "drawer", "x"]),
            cli(Some(path.clone()), &["shell", "half", "1"]),
            cli(Some(path.clone()), &["shell", "not", "0"]),
            cli(Some(path.clone()), &["shell", "add", "1"]),
            cli(Some(path), &["show"]),
        ]
    });
    assert_eq!(results[0], (0, "5\n".into(), String::new()));
    assert_eq!(results[1], (0, "hello you\n".into(), String::new()));
    // Void prints nothing.
    assert_eq!(results[2], (0, String::new(), String::new()));
    assert_eq!(results[3], (0, "0.5\n".into(), String::new()));
    assert_eq!(results[4], (0, "true\n".into(), String::new()));
    assert_eq!(
        results[5],
        (
            1,
            String::new(),
            "prog: shell.add takes 2 arguments, got 1\n".into()
        )
    );
    let (code, out, _) = &results[6];
    assert_eq!(*code, 0);
    assert!(
        out.starts_with("target shell\n  function drawer(panel: string): void\n  function add(a: int, b: int): int\n"),
        "{out}"
    );
}
