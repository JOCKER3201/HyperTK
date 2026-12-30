//! HyperTK, no upstream counterpart: `Ipc` against a fake request socket
//! that frames like HyperWM's `crates/compositor/src/ipc/s1/unix.rs` (one
//! request per connection, the reply written, the connection closed).

mod common;

use std::io::ErrorKind;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{FakeHyperwm, fixture};
use futures_lite::future::block_on;
use hypertk_core::testing::ShortTempDir;
use hypertk_svc_hyperwm::ipc::REQUEST_TIMEOUT;
use hypertk_svc_hyperwm::{
    Address, Ipc, IpcError, LayerLevel, OptionData, SocketPaths, WorkspaceKind,
};

fn ipc(fake: &FakeHyperwm) -> Ipc {
    Ipc::new(fake.paths.clone())
}

#[test]
fn a_request_returns_the_reply_text() {
    let fake = FakeHyperwm::started("ipc1");
    let ipc = ipc(&fake);
    let reply = block_on(ipc.request("j/locked")).unwrap();
    assert_eq!(reply, fixture("locked_false.json"));
    assert_eq!(
        block_on(ipc.request("nonsense")).unwrap(),
        "unknown request"
    );
    assert_eq!(fake.requests(), ["j/locked", "nonsense"]);
}

#[test]
fn json_requests_are_prefixed_and_typed() {
    let fake = FakeHyperwm::started("ipc2");
    let ipc = ipc(&fake);
    let monitors: Vec<hypertk_svc_hyperwm::Monitor> =
        block_on(ipc.request_json("monitors")).unwrap();
    assert_eq!(monitors.len(), 2);
    assert_eq!(fake.requests(), ["j/monitors"]);
    // A reply that is not JSON is the compositor's refusal.
    match block_on(ipc.request_json::<Vec<hypertk_svc_hyperwm::Monitor>>("nonsense")) {
        Err(IpcError::Command(reply)) => assert_eq!(reply, "unknown request"),
        other => panic!("{other:?}"),
    }
    // JSON that is not what the type wants is a JSON error.
    match block_on(ipc.request_json::<Vec<hypertk_svc_hyperwm::Client>>("monitors")) {
        Err(IpcError::Json(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_model_request_parses_its_reply() {
    let fake = FakeHyperwm::started("ipc3");
    let ipc = ipc(&fake);

    let monitors = block_on(ipc.monitors(false)).unwrap();
    assert_eq!(monitors[1].name, "HDMI-A-1");
    assert_eq!(block_on(ipc.monitors(true)).unwrap().len(), 2);
    assert!(fake.requests().contains(&"j/monitors all".to_owned()));

    let workspaces = block_on(ipc.workspaces()).unwrap();
    assert_eq!(workspaces[2].kind, WorkspaceKind::Special);
    assert_eq!(block_on(ipc.active_workspace()).unwrap().address, "1");

    assert_eq!(block_on(ipc.clients()).unwrap().len(), 2);
    let active = block_on(ipc.active_window()).unwrap().unwrap();
    assert_eq!(active.address, Address(0x55d0c0ffee00));
    fake.set_reply("j/activewindow", "{}");
    assert!(block_on(ipc.active_window()).unwrap().is_none());

    let layers = block_on(ipc.layers()).unwrap();
    assert_eq!(layers.len(), 4);
    assert_eq!(layers[3].level, LayerLevel::Overlay);

    let devices = block_on(ipc.devices()).unwrap();
    assert_eq!(devices.keyboards[1].active_layout_index, None);
    assert_eq!(block_on(ipc.workspace_rules()).unwrap().len(), 2);

    let gaps = block_on(ipc.get_option("general:gaps_out")).unwrap();
    assert_eq!(gaps.value, OptionData::Int(20));
    assert!(gaps.set);
    match block_on(ipc.get_option("no:such")) {
        Err(IpcError::Command(reply)) => assert_eq!(reply, "no such option"),
        other => panic!("{other:?}"),
    }

    assert!(!block_on(ipc.locked()).unwrap());
    fake.set_reply("j/locked", &fixture("locked_true.json"));
    assert!(block_on(ipc.locked()).unwrap());
    assert_eq!(block_on(ipc.submap()).unwrap(), "default");
    let version = block_on(ipc.version()).unwrap();
    assert_eq!(version["version"], "0.0.1");
    assert_eq!(version["abiHash"], "0.0.1");
    assert_eq!(version["flags"].as_array().unwrap().len(), 0);
}

#[test]
fn dispatch_accepts_ok_and_nothing_else() {
    let fake = FakeHyperwm::started("ipc4");
    let ipc = ipc(&fake);
    block_on(ipc.dispatch("workspace 2")).unwrap();
    block_on(ipc.dispatch("exec kitty --class a")).unwrap();
    assert_eq!(
        fake.requests(),
        ["dispatch workspace 2", "dispatch exec kitty --class a"]
    );
    // The dispatcher registry's text for a name it does not know
    // (crates/compositor/src/config/dispatchers/registry.rs).
    let unknown = "Invalid dispatcher, requested \"bad\" does not exist";
    fake.set_reply("dispatch bad", unknown);
    match block_on(ipc.dispatch("bad")) {
        Err(IpcError::Command(reply)) => assert_eq!(reply, unknown),
        other => panic!("{other:?}"),
    }
    // A dispatcher that fails without a text.
    fake.set_reply("dispatch movefocus x", "");
    match block_on(ipc.dispatch("movefocus x")) {
        Err(IpcError::Command(reply)) => assert_eq!(reply, ""),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_batch_makes_one_request_and_splits_the_replies() {
    let fake = FakeHyperwm::started("ipc5");
    let ipc = ipc(&fake);
    let replies =
        block_on(ipc.batch(&["j/submap", "j/version", "nonsense", "j/monitors all"])).unwrap();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0].trim(), "\"default\"");
    assert!(replies[1].contains("\"version\": \"0.0.1\""));
    assert_eq!(replies[2], "unknown request");
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(
        fake.requests()[0],
        "[[BATCH]]j/submap;j/version;nonsense;j/monitors all"
    );
}

#[test]
fn a_batch_escapes_what_would_split_a_command() {
    let fake = FakeHyperwm::started("ipc6");
    let ipc = ipc(&fake);
    fake.set_reply(r"dispatch exec a;b\c", "first");
    fake.set_reply("dispatch workspace 2", "second");
    let replies = block_on(ipc.batch(&[r"dispatch exec a;b\c", "dispatch workspace 2"])).unwrap();
    // The fake splits as `s1.rs` does: the escaped `;` and `\` stay in the
    // command.
    assert_eq!(replies, ["first", "second"]);
}

#[test]
fn a_missing_socket_is_an_io_error() {
    let dir = ShortTempDir::new("ipc7").unwrap();
    let ipc = Ipc::new(SocketPaths::in_dir(&dir.path().join("nothing")));
    let error = block_on(ipc.request("j/version")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    match block_on(ipc.monitors(false)) {
        Err(IpcError::Io(error)) => assert_eq!(error.kind(), ErrorKind::NotFound),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_request_over_the_limit_is_refused_before_connecting() {
    let dir = ShortTempDir::new("ipc8").unwrap();
    let ipc = Ipc::new(SocketPaths::in_dir(dir.path()));
    let huge = "x".repeat(1024 * 1024 + 1);
    let error = block_on(ipc.request(&huge)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn a_compositor_that_never_answers_times_out() {
    let dir = ShortTempDir::new("ipc9").unwrap();
    let path: PathBuf = dir.path().join(".socket.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    // Accepts and says nothing, keeping the connections open.
    let server = thread::spawn(move || {
        let mut held = Vec::new();
        while !flag.load(Ordering::SeqCst) {
            if let Ok((stream, _)) = listener.accept() {
                held.push(stream);
            }
            thread::sleep(Duration::from_millis(5));
        }
    });
    let ipc = Ipc::new(SocketPaths::in_dir(dir.path()));
    let started = Instant::now();
    let error = block_on(ipc.request("j/version")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(started.elapsed() >= REQUEST_TIMEOUT);
    assert!(started.elapsed() < REQUEST_TIMEOUT + Duration::from_secs(3));
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
}

#[test]
fn replies_that_are_not_utf8_are_repaired() {
    let dir = ShortTempDir::new("ipc10").unwrap();
    let path = dir.path().join(".socket.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 64];
        let _ = stream.read(&mut buffer).unwrap();
        stream.write_all(b"caf\xc3 ok").unwrap();
    });
    let ipc = Ipc::new(SocketPaths::in_dir(dir.path()));
    assert_eq!(block_on(ipc.request("x")).unwrap(), "caf\u{fffd} ok");
    server.join().unwrap();
}
