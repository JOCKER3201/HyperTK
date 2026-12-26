// HyperTK integration test, no upstream counterpart.
//
// The generated client bindings and hypertk-wayland-client against HyperWM's
// server core over a socketpair (no WAYLAND_DISPLAY, no compositor): the
// registry, binding with version negotiation, new_id requests, a frame
// callback, delete_id and id reuse, and a protocol error. The server runs on
// its own thread; a watchdog aborts the test if anything hangs.

use std::cell::Cell;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use hypertk_protocols::{GlobalList, wayland};
use hypertk_wayland_client::{Connection, RawArgument};
use hyperwm_wayland_server::protocol::WL_CALLBACK_INTERFACE;
use hyperwm_wayland_server::{Display, Global, Resource};

/// The error code the test server posts on `wl_surface.damage`.
const TEST_ERROR: u32 = 77;

fn watchdog(done: Arc<AtomicBool>) {
    thread::spawn(move || {
        for _ in 0..300 {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("client_roundtrip: test hung for 30 s");
        std::process::abort();
    });
}

fn surface_dispatch(resource: &Resource, opcode: u16, mut args: hyperwm_wayland_server::Args) {
    match opcode {
        // destroy
        0 => resource.destroy(),
        // damage: the test's protocol error
        2 => resource.post_error(TEST_ERROR, "damage is refused by the test server"),
        // frame(new_id callback): done(42) right away, then destroy
        3 => {
            let id = args.new_id();
            let client = resource.client().expect("client");
            let callback =
                Resource::create(&client, &WL_CALLBACK_INTERFACE, 1, id).expect("callback");
            callback.post_event(0, vec![RawArgument::Uint(42)]);
            callback.destroy();
        }
        _ => {}
    }
}

fn run_server(socket: UnixStream, stop: Arc<AtomicBool>) {
    let display = Display::create().expect("display");
    let _global = Global::create(
        &display,
        &wayland::WL_COMPOSITOR_INTERFACE,
        6,
        |client, version, id| {
            let compositor =
                Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
            compositor.set_dispatcher(|resource, opcode, mut args| {
                if opcode == 0 {
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let surface = Resource::create(
                        &client,
                        &wayland::WL_SURFACE_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("surface");
                    surface.set_dispatcher(surface_dispatch);
                }
            });
        },
    )
    .expect("global");
    let _client = display.create_client(socket.into()).expect("client");
    let event_loop = display.get_event_loop();
    while !stop.load(Ordering::SeqCst) {
        event_loop.dispatch(10).expect("server dispatch");
        display.flush_clients();
    }
}

#[test]
fn client_bindings_against_hyperwm_server() {
    let done = Arc::new(AtomicBool::new(false));
    watchdog(done.clone());
    let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
    let stop = Arc::new(AtomicBool::new(false));
    let server = {
        let stop = stop.clone();
        thread::spawn(move || run_server(server_socket, stop))
    };

    let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
    let globals = GlobalList::new(&conn).expect("registry");
    let info = globals
        .find("wl_compositor")
        .expect("wl_compositor announced");
    assert_eq!(info.version, 6);

    let compositor = wayland::CcWlCompositor::new(
        globals
            .bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=5)
            .expect("bind"),
    );
    assert_eq!(
        compositor.version(),
        5,
        "the highest version in the asked range"
    );

    // A frame callback answered by the server.
    let surface = wayland::CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let callback = wayland::CcWlCallback::new(surface.send_frame().expect("frame"));
    let received = Rc::new(Cell::new(None));
    let r = received.clone();
    callback.set_done(move |_, data| r.set(Some(data)));
    conn.roundtrip().expect("roundtrip");
    assert_eq!(received.get(), Some(42));

    // delete_id releases the id, and the next object reuses it.
    let surface_id = surface.proxy().expect("alive").id();
    surface.send_destroy();
    assert!(surface.proxy().is_none());
    conn.roundtrip().expect("roundtrip after destroy");
    assert!(
        !conn.knows_id(surface_id),
        "delete_id released the surface id"
    );
    let second =
        wayland::CcWlSurface::new(compositor.send_create_surface().expect("second surface"));
    let second_id = second.proxy().expect("alive").id();
    conn.roundtrip().expect("roundtrip");

    // A protocol error breaks the connection and names the object.
    second.send_damage(0, 0, 1, 1);
    let err = conn.roundtrip().expect_err("the server posted an error");
    assert_eq!(err.raw_os_error(), Some(71), "EPROTO");
    let error = conn.protocol_error().expect("protocol error recorded");
    assert_eq!(error.code, TEST_ERROR);
    assert_eq!(error.id, second_id);
    assert_eq!(error.interface.map(|i| i.name), Some("wl_surface"));

    stop.store(true, Ordering::SeqCst);
    server.join().expect("server thread");
    done.store(true, Ordering::SeqCst);
}
