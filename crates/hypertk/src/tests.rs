// HyperTK, no upstream counterpart: tests of group C (tk-windows).
//
// Submodules: `server` (a test compositor), `protocols` (popups, the
// session lock, toplevels, screens, activation tokens), `ipc`, `headless`
// (the headless window harness). Below: the layer window's protocol flow.
//
// The layer-surface side of `LayerWindow` (initial state, configure with
// ack, setters, input region, closed) against HyperWM's server core over a
// socketpair, without Vulkan or a compositor. A test server announces
// wl_compositor and zwlr_layer_shell_v1 (v5), logs every request, answers
// the first commit with a configure and the `set_layer` request with
// `closed`. A watchdog aborts the test if anything hangs.

mod headless;
mod ipc;
mod protocols;
mod server;

use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hypertk_core::geom::{Insets, Rect, Size};
use hypertk_protocols::GlobalList;
use hypertk_protocols::wayland::{self, CcWlCompositor, CcWlSurface};
use hypertk_protocols::wlr_layer_shell_unstable_v1::{
    CcZwlrLayerShellV1, ZWLR_LAYER_SHELL_V1_INTERFACE, ZWLR_LAYER_SURFACE_V1_INTERFACE,
};
use hypertk_wayland_client::{Connection, RawArgument};
use hyperwm_wayland_server::{Display, Global, Resource};

use crate::layer_surface::{LayerShellSurface, send_input_region};
use crate::{Anchors, KeyboardInteractivity, Layer, LayerWindowOptions};

type Log = Arc<Mutex<Vec<String>>>;

fn watchdog(done: Arc<AtomicBool>) {
    thread::spawn(move || {
        for _ in 0..300 {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("layer window test hung for 30 s");
        std::process::abort();
    });
}

fn run_server(socket: UnixStream, stop: Arc<AtomicBool>, log: Log) {
    let display = Display::create().expect("display");
    let layer_surface: Rc<RefCell<Option<Resource>>> = Rc::default();
    let configured = Rc::new(Cell::new(false));

    let l = log.clone();
    let ls = layer_surface.clone();
    let cf = configured.clone();
    let _compositor = Global::create(
        &display,
        &wayland::WL_COMPOSITOR_INTERFACE,
        6,
        move |client, version, id| {
            let compositor =
                Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
            let l = l.clone();
            let ls = ls.clone();
            let cf = cf.clone();
            compositor.set_dispatcher(move |resource, opcode, mut args| {
                let client = resource.client().expect("client");
                let id = args.new_id();
                match opcode {
                    0 => {
                        let surface = Resource::create(
                            &client,
                            &wayland::WL_SURFACE_INTERFACE,
                            resource.version(),
                            id,
                        )
                        .expect("surface");
                        let l = l.clone();
                        let ls = ls.clone();
                        let cf = cf.clone();
                        surface.set_dispatcher(move |resource, opcode, mut args| match opcode {
                            0 => resource.destroy(),
                            5 => {
                                let region = args.object();
                                l.lock().expect("log").push(format!(
                                    "input_region {}",
                                    region.map_or("none".into(), |r| r.id().to_string())
                                ));
                            }
                            6 => {
                                l.lock().expect("log").push("commit".into());
                                if !cf.get()
                                    && let Some(layer) = ls.borrow().as_ref()
                                {
                                    cf.set(true);
                                    // Width 0: the client's own width.
                                    layer.post_event(
                                        0,
                                        vec![
                                            RawArgument::Uint(7),
                                            RawArgument::Uint(0),
                                            RawArgument::Uint(72),
                                        ],
                                    );
                                }
                            }
                            _ => {}
                        });
                    }
                    1 => {
                        let region = Resource::create(
                            &client,
                            &wayland::WL_REGION_INTERFACE,
                            resource.version(),
                            id,
                        )
                        .expect("region");
                        let l = l.clone();
                        region.set_dispatcher(move |resource, opcode, mut args| match opcode {
                            0 => resource.destroy(),
                            1 => {
                                let (x, y, w, h) = (args.int(), args.int(), args.int(), args.int());
                                l.lock()
                                    .expect("log")
                                    .push(format!("region {} add {x} {y} {w} {h}", resource.id()));
                            }
                            _ => {}
                        });
                    }
                    _ => {}
                }
            });
        },
    )
    .expect("compositor global");

    let l = log.clone();
    let ls = layer_surface.clone();
    let _shell = Global::create(
        &display,
        &ZWLR_LAYER_SHELL_V1_INTERFACE,
        5,
        move |client, version, id| {
            let shell = Resource::create(client, &ZWLR_LAYER_SHELL_V1_INTERFACE, version, id)
                .expect("layer shell");
            let l = l.clone();
            let ls = ls.clone();
            shell.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                let id = args.new_id();
                let _surface = args.object();
                let output = args.object();
                let layer = args.uint();
                let namespace = args.string().unwrap_or_default();
                l.lock().expect("log").push(format!(
                    "get_layer_surface layer {layer} output {} namespace {namespace}",
                    output.is_some()
                ));
                let client = resource.client().expect("client");
                let layer_surface = Resource::create(
                    &client,
                    &ZWLR_LAYER_SURFACE_V1_INTERFACE,
                    resource.version(),
                    id,
                )
                .expect("layer surface");
                let l = l.clone();
                layer_surface.set_dispatcher(move |resource, opcode, mut args| {
                    let entry = match opcode {
                        0 => format!("set_size {} {}", args.uint(), args.uint()),
                        1 => format!("set_anchor {}", args.uint()),
                        2 => format!("set_exclusive_zone {}", args.int()),
                        3 => format!(
                            "set_margin {} {} {} {}",
                            args.int(),
                            args.int(),
                            args.int(),
                            args.int()
                        ),
                        4 => format!("set_keyboard_interactivity {}", args.uint()),
                        6 => format!("ack_configure {}", args.uint()),
                        7 => {
                            resource.destroy();
                            "destroy".into()
                        }
                        8 => {
                            let layer = args.uint();
                            // The test's trigger for `closed`.
                            resource.post_event(1, vec![]);
                            format!("set_layer {layer}")
                        }
                        9 => format!("set_exclusive_edge {}", args.uint()),
                        other => format!("request {other}"),
                    };
                    l.lock().expect("log").push(entry);
                });
                *ls.borrow_mut() = Some(layer_surface);
            });
        },
    )
    .expect("layer shell global");

    let _client = display.create_client(socket.into()).expect("client");
    let event_loop = display.get_event_loop();
    while !stop.load(Ordering::SeqCst) {
        event_loop.dispatch(5).expect("server dispatch");
        display.flush_clients();
    }
}

fn wait_for(conn: &Connection, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        conn.flush().ok();
        conn.dispatch_timeout(Some(Duration::from_millis(20)))
            .expect("dispatch");
    }
}

#[test]
fn layer_surface_protocol_flow() {
    let done = Arc::new(AtomicBool::new(false));
    watchdog(done.clone());
    let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
    let stop = Arc::new(AtomicBool::new(false));
    let log: Log = Arc::default();
    let server = {
        let stop = stop.clone();
        let log = log.clone();
        thread::spawn(move || run_server(server_socket, stop, log))
    };

    let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = CcWlCompositor::new(
        globals
            .bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)
            .expect("compositor"),
    );
    let shell = CcZwlrLayerShellV1::new(
        globals
            .bind(&ZWLR_LAYER_SHELL_V1_INTERFACE, 4..=5)
            .expect("layer shell"),
    );
    assert_eq!(shell.version(), 5);
    let surface = CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let options = LayerWindowOptions {
        layer: Layer::Bottom,
        anchors: Anchors::BOTTOM | Anchors::LEFT | Anchors::RIGHT,
        size: Size::new(640.0, 72.0),
        exclusive_zone: 72,
        exclusive_edge: Some(Anchors::BOTTOM),
        margins: Insets {
            left: 1.0,
            top: 2.0,
            right: 3.0,
            bottom: 4.0,
        },
        keyboard: KeyboardInteractivity::OnDemand,
        namespace: "hypertk-test".into(),
        output: None,
        ..LayerWindowOptions::default()
    };
    let layer = LayerShellSurface::new(&shell, &surface, None, &options).expect("layer surface");
    let configures: Rc<RefCell<Vec<(u32, Size)>>> = Rc::default();
    {
        let configures = configures.clone();
        layer.set_configure_handler(move |serial, size| {
            configures.borrow_mut().push((serial, size))
        });
    }
    let closed = Rc::new(Cell::new(false));
    {
        let closed = closed.clone();
        layer.set_closed_handler(move || closed.set(true));
    }
    surface.send_commit();
    wait_for(&conn, "the configure", || !configures.borrow().is_empty());
    assert_eq!(
        configures.borrow()[0],
        (7, Size::new(640.0, 72.0)),
        "width 0 keeps the requested width"
    );

    // Runtime changes and the input region, then the closing trigger.
    layer.set_size(Size::new(320.0, 48.0));
    send_input_region(
        &compositor,
        &surface,
        Some(&[Rect::new(0.5, 0.0, 100.0, 47.2)]),
    );
    surface.send_commit();
    send_input_region(&compositor, &surface, None);
    layer.set_layer(Layer::Overlay);
    wait_for(&conn, "closed", || closed.get());
    layer.destroy();
    conn.roundtrip().expect("roundtrip");

    let log = log.lock().expect("log").clone();
    let expected_prefix = [
        "get_layer_surface layer 1 output false namespace hypertk-test",
        "set_size 640 72",
        // BOTTOM | LEFT | RIGHT
        "set_anchor 14",
        "set_exclusive_zone 72",
        "set_exclusive_edge 2",
        // top, right, bottom, left
        "set_margin 2 3 4 1",
        // on-demand
        "set_keyboard_interactivity 2",
        "commit",
        "ack_configure 7",
        "set_size 320 48",
    ];
    assert_eq!(&log[..expected_prefix.len()], &expected_prefix, "{log:#?}");
    let rest = &log[expected_prefix.len()..];
    // The region covers the rectangle rounded outwards.
    assert!(
        rest[0].starts_with("region ") && rest[0].ends_with(" add 0 0 101 48"),
        "{rest:?}"
    );
    assert!(rest[1].starts_with("input_region ") && rest[1] != "input_region none");
    assert_eq!(
        &rest[2..],
        &["commit", "input_region none", "set_layer 3", "destroy"],
        "{log:#?}"
    );

    stop.store(true, Ordering::SeqCst);
    server.join().expect("server thread");
    done.store(true, Ordering::SeqCst);
}

/// `LayerWindow::on_frame` and `on_input` return a `Subscription` as
/// `Window::on_frame` and `Window::on_input` do (the batch-1 signatures
/// returned nothing and hid the `Window` methods through `Deref` with a
/// different signature). A compile-time check: building a `LayerWindow`
/// needs a compositor and a renderer (see the rig tests).
#[test]
fn layer_window_handlers_return_subscriptions() {
    fn frame(window: &crate::LayerWindow) -> crate::Subscription {
        window.on_frame(|_, _| {})
    }
    fn input(window: &crate::LayerWindow) -> crate::Subscription {
        window.on_input(|_, _| {})
    }
    fn window_frame(window: &crate::Window) -> crate::Subscription {
        window.on_frame(|_, _| {})
    }
    let _ = (frame, input, window_frame);
}
