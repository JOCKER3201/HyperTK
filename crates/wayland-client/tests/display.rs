// HyperTK, no upstream counterpart: integration test of
// hypertk-wayland-client against HyperWM's
// server core, after the client cases of libwayland 1.26.0's
// tests/display-test.c (MIT): registry and bind, sync and roundtrip,
// protocol errors and their errno, the error of a destroyed object, a
// server hang-up, disconnect, a request with a new_id and an fd, objects the
// server creates, and send buffers.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hypertk_wayland_client::core_interfaces::WL_CALLBACK_INTERFACE;
use hypertk_wayland_client::{RawArgument, SERVER_ID_START};
use support::*;

const EPROTO: i32 = 71;
const ENOMEM: i32 = 12;
const EPIPE: i32 = 32;

#[test]
fn registry_bind_and_roundtrip() {
    let _w = Watchdog::new("registry_bind_and_roundtrip", 30);
    let (_server, conn) = connect_pair();
    let (registry, compositor) = bind_compositor(&conn);
    assert_eq!(
        registry.id(),
        2,
        "the first client object after the display"
    );
    assert_eq!(registry.class(), "wl_registry");
    assert_eq!(compositor.id(), 3);
    assert_eq!(compositor.version(), 3);
    assert_eq!(compositor.class(), "test_compositor");
    assert!(conn.knows_id(3));
    assert_eq!(conn.pending_output(), 40, "bind waits for a flush");
    conn.roundtrip().expect("roundtrip");
    assert_eq!(conn.pending_output(), 0, "roundtrip flushed");
    assert!(conn.get_error().is_none());
}

#[test]
fn sync_callback_done() {
    let _w = Watchdog::new("sync_callback_done", 30);
    let (_server, conn) = connect_pair();
    let callback = conn
        .display()
        .marshal(
            0,
            vec![RawArgument::NewId(0)],
            Some(&WL_CALLBACK_INTERFACE),
            1,
        )
        .expect("sync");
    let serial = Rc::new(Cell::new(None));
    let s = serial.clone();
    callback.set_dispatcher(move |opcode, mut args| {
        assert_eq!(opcode, 0);
        s.set(Some(args.uint()));
    });
    while serial.get().is_none() {
        assert!(conn.dispatch().expect("dispatch") > 0);
    }
    // The server core destroys the callback after done: delete_id follows.
    conn.roundtrip().expect("roundtrip");
    assert!(!callback.is_destroyed(), "the client did not destroy it");
    callback.destroy();
    assert!(
        !conn.knows_id(callback.id()),
        "delete_id already arrived, so destroy releases the id at once"
    );
}

#[test]
fn request_with_new_id_and_fd() {
    let _w = Watchdog::new("request_with_new_id_and_fd", 30);
    let (server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"hello wayland", 100);
    assert_eq!(object.class(), "test_object");
    assert_eq!(object.version(), 3, "versioned constructor");
    let pong = Rc::new(Cell::new(None));
    let p = pong.clone();
    object.set_dispatcher(move |opcode, mut args| {
        if opcode == PONG {
            p.set(Some(args.uint()));
        }
    });
    conn.roundtrip().expect("roundtrip");
    assert_eq!(
        server.seen(),
        vec![Seen::Created {
            id: object.id(),
            bytes: 13,
            extra: 100
        }]
    );
    assert_eq!(pong.get(), Some(113));
}

#[test]
fn server_created_objects() {
    let _w = Watchdog::new("server_created_objects", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    let child = Rc::new(RefCell::new(None));
    let c = child.clone();
    object.set_dispatcher(move |opcode, mut args| {
        if opcode == SPAWN {
            *c.borrow_mut() = args.new_id();
        }
    });
    object.marshal(MAKE_CHILD, vec![], None, 0);
    conn.roundtrip().expect("roundtrip");
    let child = child.borrow_mut().take().expect("spawned");
    assert!(child.id() >= SERVER_ID_START);
    assert_eq!(child.class(), "test_object");
    assert_eq!(child.version(), object.version(), "the sender's version");
    assert_eq!(child.queue(), object.queue());
    // The new proxy works like any other.
    let pong = Rc::new(Cell::new(0));
    let p = pong.clone();
    child.set_dispatcher(move |_, mut args| p.set(args.uint()));
    child.marshal(PING, vec![RawArgument::Uint(5)], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(pong.get(), 5);
    // Destroying a server-created proxy forgets its id at once.
    child.destroy();
    assert!(!conn.knows_id(child.id()));
}

#[test]
fn protocol_error_on_an_object() {
    let _w = Watchdog::new("protocol_error_on_an_object", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    compositor.marshal(KILL, vec![RawArgument::Uint(23)], None, 0);
    let err = conn.roundtrip().expect_err("the server posted an error");
    assert_eq!(err.raw_os_error(), Some(EPROTO));
    let error = conn.protocol_error().expect("recorded");
    assert_eq!(error.code, 23);
    assert_eq!(error.id, compositor.id());
    assert_eq!(error.interface.map(|i| i.name), Some("test_compositor"));
    assert_eq!(error.message, "killed by the test");
    assert_eq!(
        conn.get_error().and_then(|e| e.raw_os_error()),
        Some(EPROTO)
    );
    // Every later call fails with the first error.
    assert_eq!(conn.flush().unwrap_err().raw_os_error(), Some(EPROTO));
    assert_eq!(
        conn.dispatch_pending().unwrap_err().raw_os_error(),
        Some(EPROTO)
    );
    assert_eq!(conn.roundtrip().unwrap_err().raw_os_error(), Some(EPROTO));
    assert_eq!(conn.read_events().unwrap_err().raw_os_error(), Some(EPROTO));
}

#[test]
fn wl_log_goes_to_the_installed_handler() {
    let _w = Watchdog::new("wl_log_goes_to_the_installed_handler", 30);
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let l = lines.clone();
    hypertk_wayland_client::log_set_handler_client(Some(Arc::new(move |m: &str| {
        l.lock().unwrap().push(m.to_owned())
    })));
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    compositor.marshal(KILL, vec![RawArgument::Uint(42)], None, 0);
    assert!(conn.roundtrip().is_err());
    hypertk_wayland_client::log_set_handler_client(None);
    let expected = format!(
        "test_compositor#{}: error 42: killed by the test\n",
        compositor.id()
    );
    assert!(
        lines.lock().unwrap().contains(&expected),
        "display_handle_error's message in {:?}",
        lines.lock().unwrap()
    );
}

#[test]
fn send_overflow_disconnection() {
    // display-test.c send_overflow_disconnection: a peer that never reads,
    // a bounded buffer, and requests until the client gives up with E2BIG.
    let _w = Watchdog::new("send_overflow_disconnection", 30);
    let (a, _peer) = std::os::unix::net::UnixStream::pair().expect("socketpair");
    let conn = hypertk_wayland_client::Connection::connect_to_fd(a.into()).expect("connect");
    conn.set_max_buffer_size(4096);
    let display = conn.display();
    let mut sent = 0;
    while conn.get_error().is_none() && sent < 1_000_000 {
        display.marshal(
            0,
            vec![RawArgument::NewId(0)],
            Some(&WL_CALLBACK_INTERFACE),
            1,
        );
        sent += 1;
    }
    assert_eq!(
        conn.get_error().and_then(|e| e.raw_os_error()),
        Some(7),
        "E2BIG"
    );
    assert!(sent > 4096 / 12, "the socket took a lot before");
    assert_eq!(conn.flush().unwrap_err().raw_os_error(), Some(7));
}

#[test]
fn no_memory_error_maps_to_enomem() {
    // display-test.c post_nomem_tst: a wl_display error keeps its own errno.
    let _w = Watchdog::new("no_memory_error_maps_to_enomem", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    compositor.marshal(KILL_NOMEM, vec![], None, 0);
    let err = conn.roundtrip().expect_err("no memory");
    assert_eq!(err.raw_os_error(), Some(ENOMEM));
    let error = conn.protocol_error().expect("recorded");
    assert_eq!(error.interface.map(|i| i.name), Some("wl_display"));
    assert_eq!(error.id, 1);
    assert_eq!(error.code, 2, "WL_DISPLAY_ERROR_NO_MEMORY");
}

#[test]
fn error_on_destroyed_object() {
    // display-test.c error_on_destroyed_object: the error names an object
    // the client destroyed already, so it reports id 0 and no interface.
    let _w = Watchdog::new("error_on_destroyed_object", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    compositor.marshal(KILL, vec![RawArgument::Uint(5)], None, 0);
    compositor.destroy();
    let err = conn.roundtrip().expect_err("error");
    assert_eq!(err.raw_os_error(), Some(EPROTO));
    let error = conn.protocol_error().expect("recorded");
    assert_eq!(error.code, 5);
    assert_eq!(error.id, 0);
    assert_eq!(error.interface, None);
}

#[test]
fn server_hang_up_is_epipe() {
    let _w = Watchdog::new("server_hang_up_is_epipe", 30);
    let (server, conn) = connect_pair();
    conn.roundtrip().expect("roundtrip");
    server.run(|client| client.destroy());
    let mut result = Ok(0);
    for _ in 0..100 {
        result = conn.dispatch_timeout(Some(std::time::Duration::from_millis(100)));
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result.unwrap_err().raw_os_error(), Some(EPIPE));
    assert!(conn.protocol_error().is_none());
}

#[test]
fn disconnect_breaks_every_handle() {
    let _w = Watchdog::new("disconnect_breaks_every_handle", 30);
    let (_server, conn) = connect_pair();
    let (registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"x", 0);
    let calls = Rc::new(Cell::new(0));
    let c = calls.clone();
    // A dispatcher that holds the connection: disconnect breaks the cycle.
    let held = conn.clone();
    object.set_dispatcher(move |_, _| {
        let _ = &held;
        c.set(c.get() + 1);
    });
    conn.disconnect();
    assert!(registry.is_destroyed() && compositor.is_destroyed() && object.is_destroyed());
    assert_eq!(conn.flush().unwrap_err().raw_os_error(), Some(EPIPE));
    assert_eq!(conn.dispatch().unwrap_err().raw_os_error(), Some(EPIPE));
    assert_eq!(conn.roundtrip().unwrap_err().raw_os_error(), Some(EPIPE));
    assert!(
        object
            .marshal(PING, vec![RawArgument::Uint(1)], None, 0)
            .is_none()
    );
    assert!(!conn.knows_id(object.id()));
    assert_eq!(calls.get(), 0);
    assert_eq!(Rc::strong_count(&calls), 1, "the dispatcher was dropped");
}

#[test]
fn flush_reports_bytes_and_buffers_until_then() {
    let _w = Watchdog::new("flush_reports_bytes_and_buffers_until_then", 30);
    let (server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let before = server.seen().len();
    for i in 0..10 {
        object.marshal(PING, vec![RawArgument::Uint(i)], None, 0);
    }
    assert_eq!(conn.pending_output(), 10 * 12, "requests wait for a flush");
    assert_eq!(conn.flush().expect("flush"), 120);
    assert_eq!(conn.flush().expect("nothing left"), 0);
    let seen = server.wait_seen(before + 10);
    assert_eq!(seen[before], Seen::Ping(0));
    assert_eq!(seen[before + 9], Seen::Ping(9));
}

#[test]
fn many_events_in_one_read() {
    let _w = Watchdog::new("many_events_in_one_read", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    let got = Rc::new(RefCell::new(Vec::new()));
    let g = got.clone();
    object.set_dispatcher(move |opcode, mut args| {
        if opcode == PONG {
            g.borrow_mut().push(args.uint());
        }
    });
    conn.roundtrip().expect("roundtrip");
    got.borrow_mut().clear();
    // 2000 events of 12 bytes: several buffer refills on the client side.
    object.marshal(FLOOD, vec![RawArgument::Uint(2000)], None, 0);
    conn.roundtrip().expect("roundtrip");
    let got = got.borrow();
    assert_eq!(got.len(), 2000);
    assert!(
        got.iter().enumerate().all(|(i, v)| *v == i as u32),
        "in order"
    );
}

#[test]
fn null_new_id_is_a_local_error() {
    // wl_closure_marshal refuses a NULL new_id with EINVAL, which breaks the
    // connection (display_fatal_error).
    let _w = Watchdog::new("null_new_id_is_a_local_error", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    // No interface: the placeholder stays 0.
    let none = compositor.marshal(
        CREATE_OBJECT,
        vec![
            RawArgument::NewId(0),
            RawArgument::Fd(0),
            RawArgument::Uint(0),
        ],
        None,
        0,
    );
    assert!(none.is_none());
    assert_eq!(
        conn.get_error().and_then(|e| e.raw_os_error()),
        Some(22),
        "EINVAL"
    );
}
