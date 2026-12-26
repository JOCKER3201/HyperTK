// HyperTK, no upstream counterpart: the protocol flows of popups, the
// session lock, toplevels, screens and activation tokens against the test
// compositor of `server.rs`.
//
// Expected requests and values come from the protocol specifications
// (xdg-shell, ext-session-lock-v1, xdg-output-unstable-v1, wayland.xml,
// xdg-activation-v1) and from the values the test server sends.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk_core::geom::{Point, Rect, Size};
use hypertk_protocols::GlobalList;
use hypertk_protocols::ext_session_lock_v1::{
    CcExtSessionLockManagerV1, EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::wayland::{self, CcWlCompositor, CcWlOutput, CcWlSeat, CcWlSurface};
use hypertk_protocols::wlr_layer_shell_unstable_v1::{
    CcZwlrLayerShellV1, ZWLR_LAYER_SHELL_V1_INTERFACE,
};
use hypertk_protocols::xdg_activation_v1::{CcXdgActivationV1, XDG_ACTIVATION_V1_INTERFACE};
use hypertk_protocols::xdg_shell::{CcXdgWmBase, XDG_WM_BASE_INTERFACE};
use hypertk_wayland_client::Sp;

use super::server::{Ctx, OutputSpec, ServerConfig, TestServer, wait_for, wait_for_line};
use crate::activation::{request_token, request_token_or_none};
use crate::layer_surface::LayerShellSurface;
use crate::lock::{LockProtocol, LockState, LockSurfaceProtocol};
use crate::popup::{ConstraintAdjustment, PopupEdge, PopupOptions, PopupParent, PopupProtocol};
use crate::screens::{OutputTransform, Screen, Screens};
use crate::toplevel::{ToplevelOptions, ToplevelProtocol, ToplevelStates};
use crate::{Anchors, Layer, LayerWindowOptions};

/// A 2560×1440 output at logical 1707×960 (scale 1.5 in 120ths: 180).
fn output_dp3() -> OutputSpec {
    OutputSpec {
        name: "DP-3",
        description: "Test monitor DP-3",
        make: "Test Make",
        model: "Test Model 27",
        physical_mm: (597, 336),
        transform: 0,
        mode: (2560, 1440, 143_912),
        scale: 2,
        logical_position: (0, 0),
        logical_size: (1707, 960),
    }
}

fn output_hdmi() -> OutputSpec {
    OutputSpec {
        name: "HDMI-A-1",
        description: "Test monitor HDMI",
        make: "Other Make",
        model: "TV",
        physical_mm: (1210, 680),
        transform: 0,
        mode: (1920, 1080, 60_000),
        scale: 1,
        logical_position: (1707, 0),
        logical_size: (1920, 1080),
    }
}

fn compositor(globals: &GlobalList) -> Sp<CcWlCompositor> {
    CcWlCompositor::new(
        globals
            .bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)
            .expect("compositor"),
    )
}

fn surface(compositor: &Sp<CcWlCompositor>) -> Sp<CcWlSurface> {
    CcWlSurface::new(compositor.send_create_surface().expect("surface"))
}

fn wm_base(globals: &GlobalList) -> Sp<CcXdgWmBase> {
    let base = CcXdgWmBase::new(
        globals
            .bind(&XDG_WM_BASE_INTERFACE, 1..=6)
            .expect("xdg_wm_base"),
    );
    base.set_ping(|base, serial| base.send_pong(serial));
    base
}

/// The lines of `log` from the first one equal to `first` on.
fn from_line<'a>(log: &'a [String], first: &str) -> &'a [String] {
    let start = log
        .iter()
        .position(|l| l == first)
        .unwrap_or_else(|| panic!("no {first:?} in {log:#?}"));
    &log[start..]
}

#[test]
fn popup_of_a_layer_surface() {
    let (server, conn) = TestServer::start(ServerConfig {
        layer_shell: true,
        xdg_wm_base: true,
        seat: true,
        popup_configure: (40, 72, 200, 120),
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = compositor(&globals);
    let shell = CcZwlrLayerShellV1::new(
        globals
            .bind(&ZWLR_LAYER_SHELL_V1_INTERFACE, 4..=5)
            .expect("layer shell"),
    );
    let base = wm_base(&globals);
    let seat = CcWlSeat::new(
        globals
            .bind(&wayland::WL_SEAT_INTERFACE, 5..=9)
            .expect("seat"),
    );

    // The parent: a mapped layer surface.
    let parent_surface = surface(&compositor);
    let parent = LayerShellSurface::new(
        &shell,
        &parent_surface,
        None,
        &LayerWindowOptions {
            layer: Layer::Top,
            anchors: Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
            size: Size::new(0.0, 48.0),
            namespace: "bar".into(),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer surface");
    let parent_configured = Rc::new(Cell::new(false));
    {
        let parent_configured = parent_configured.clone();
        parent.set_configure_handler(move |_, _| parent_configured.set(true));
    }
    parent_surface.send_commit();
    wait_for(&conn, "the parent's configure", || parent_configured.get());

    // The popup with every positioner value.
    let popup_surface = surface(&compositor);
    let options = PopupOptions {
        anchor_rect: Rect::new(10.5, 4.0, 30.2, 40.0),
        anchor: PopupEdge::BottomLeft,
        gravity: PopupEdge::BottomRight,
        constraint_adjustment: ConstraintAdjustment::SLIDE_X | ConstraintAdjustment::FLIP_Y,
        offset: Point::new(2.0, -3.0),
        size: Size::new(200.0, 120.0),
        grab: true,
        reactive: true,
    };
    let popup = PopupProtocol::new(
        &base,
        &popup_surface,
        &PopupParent::Layer(parent.layer_surface().clone()),
        &options,
        Some((&seat, 42)),
    )
    .expect("popup");
    let configures: Rc<RefCell<Vec<(u32, Rect)>>> = Rc::default();
    {
        let configures = configures.clone();
        popup.set_configure_handler(move |serial, geometry| {
            configures.borrow_mut().push((serial, geometry))
        });
    }
    let dismissed = Rc::new(Cell::new(false));
    {
        let dismissed = dismissed.clone();
        popup.set_done_handler(move || dismissed.set(true));
    }
    popup_surface.send_commit();
    wait_for(&conn, "the popup's configure", || {
        !configures.borrow().is_empty()
    });
    let (serial, geometry) = configures.borrow()[0];
    assert_eq!(geometry, Rect::new(40.0, 72.0, 200.0, 120.0));
    wait_for_line(&conn, &server, &format!("xdg ack_configure {serial}"));

    // popup_done dismisses it.
    server.run(|ctx: &Rc<Ctx>| ctx.object("popup").post_event(1, vec![]));
    wait_for(&conn, "popup_done", || dismissed.get());
    popup.destroy();
    wait_for_line(&conn, &server, "xdg_surface destroy");

    let log = server.lines();
    let popup_log = from_line(&log, "create_positioner");
    let popup_surface_id = popup_surface.proxy().expect("proxy").id();
    let expected = [
        "create_positioner".to_owned(),
        "set_size 200 120".to_owned(),
        // 10.5..40.7 × 4..44 rounded outwards.
        "set_anchor_rect 10 4 31 40".to_owned(),
        // bottom_left
        "set_anchor 6".to_owned(),
        // bottom_right
        "set_gravity 8".to_owned(),
        // slide_x | flip_y
        "set_constraint_adjustment 9".to_owned(),
        "set_offset 2 -3".to_owned(),
        "set_reactive".to_owned(),
        "get_xdg_surface".to_owned(),
        // A layer parent: no xdg parent.
        "get_popup parent none".to_owned(),
        "positioner destroy".to_owned(),
        format!("layer get_popup {}", popup_server_id(&log)),
        "grab seat true serial 42".to_owned(),
        format!("surface {popup_surface_id} commit"),
        format!("xdg ack_configure {serial}"),
        "popup destroy".to_owned(),
        "xdg_surface destroy".to_owned(),
    ];
    assert_eq!(popup_log, &expected, "{log:#?}");
}

/// The popup's id in `layer get_popup` (an object, not `none`).
fn popup_server_id(log: &[String]) -> String {
    let id = log
        .iter()
        .find_map(|l| l.strip_prefix("layer get_popup "))
        .expect("layer get_popup");
    assert!(id.parse::<u32>().is_ok(), "layer get_popup {id}");
    id.to_owned()
}

#[test]
fn popup_reposition_with_v3() {
    let (server, conn) = TestServer::start(ServerConfig {
        layer_shell: true,
        xdg_wm_base: true,
        popup_configure: (0, 48, 100, 50),
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = compositor(&globals);
    let shell = CcZwlrLayerShellV1::new(
        globals
            .bind(&ZWLR_LAYER_SHELL_V1_INTERFACE, 4..=5)
            .expect("layer shell"),
    );
    let base = wm_base(&globals);
    let parent_surface = surface(&compositor);
    let parent = LayerShellSurface::new(
        &shell,
        &parent_surface,
        None,
        &LayerWindowOptions::default(),
    )
    .expect("layer surface");
    parent_surface.send_commit();
    wait_for_line(&conn, &server, "layer ack_configure 101");
    let popup_surface = surface(&compositor);
    let popup = PopupProtocol::new(
        &base,
        &popup_surface,
        &PopupParent::Layer(parent.layer_surface().clone()),
        &PopupOptions {
            size: Size::new(100.0, 50.0),
            reactive: false,
            ..PopupOptions::default()
        },
        None,
    )
    .expect("popup");
    popup_surface.send_commit();
    wait_for_line(&conn, &server, "xdg ack_configure 102");
    assert!(popup.can_reposition());
    popup.reposition(
        &PopupOptions {
            size: Size::new(120.0, 60.0),
            reactive: false,
            ..PopupOptions::default()
        },
        7,
    );
    wait_for_line(&conn, &server, "reposition 7");
    let log = server.lines();
    // No grab without a seat, no set_reactive without `reactive`.
    assert!(!log.iter().any(|l| l.starts_with("grab")), "{log:#?}");
    assert!(!log.iter().any(|l| l == "set_reactive"), "{log:#?}");
    // A new positioner, reposition with the token, the positioner's end.
    let reposition = from_line(&log, "set_size 120 60");
    assert_eq!(
        &reposition[reposition.len() - 2..],
        &["reposition 7", "positioner destroy"],
        "{log:#?}"
    );
}

fn lock_manager(globals: &GlobalList) -> Sp<CcExtSessionLockManagerV1> {
    CcExtSessionLockManagerV1::new(
        globals
            .bind(&EXT_SESSION_LOCK_MANAGER_V1_INTERFACE, 1..=1)
            .expect("lock manager"),
    )
}

fn outputs(globals: &GlobalList) -> Vec<Sp<CcWlOutput>> {
    globals
        .find_all("wl_output")
        .iter()
        .map(|info| {
            CcWlOutput::new(
                globals
                    .bind_global(info, &wayland::WL_OUTPUT_INTERFACE, 1..=4)
                    .expect("output"),
            )
        })
        .collect()
}

#[test]
fn session_lock_locks_and_unlocks() {
    let (server, conn) = TestServer::start(ServerConfig {
        lock_manager: true,
        outputs: vec![output_dp3(), output_hdmi()],
        lock_surface_size: (1707, 960),
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = compositor(&globals);
    let manager = lock_manager(&globals);
    let outputs = outputs(&globals);
    assert_eq!(outputs.len(), 2);

    let lock = LockProtocol::new(&manager).expect("lock");
    let locked = Rc::new(Cell::new(false));
    {
        let locked = locked.clone();
        lock.set_locked_handler(move || locked.set(true));
    }
    wait_for_line(&conn, &server, "lock");
    assert_eq!(lock.state(), LockState::Pending);

    // One lock surface per output, configured and acked.
    let configures: Rc<RefCell<Vec<(u32, Size)>>> = Rc::default();
    let mut lock_surfaces = Vec::new();
    for output in &outputs {
        let wl_surface = surface(&compositor);
        let lock_surface = lock
            .get_lock_surface(&wl_surface, output)
            .expect("lock surface");
        let configures = configures.clone();
        lock_surfaces.push((
            wl_surface,
            LockSurfaceProtocol::new(lock_surface, move |serial, size| {
                configures.borrow_mut().push((serial, size))
            }),
        ));
    }
    wait_for(&conn, "two lock configures", || {
        configures.borrow().len() == 2
    });
    for (serial, size) in configures.borrow().iter() {
        assert_eq!(*size, Size::new(1707.0, 960.0));
        wait_for_line(&conn, &server, &format!("lock ack_configure {serial}"));
    }

    server.run(|ctx: &Rc<Ctx>| ctx.object("lock").post_event(0, vec![]));
    wait_for(&conn, "locked", || locked.get());
    assert_eq!(lock.state(), LockState::Locked);

    // Unlock: unlock_and_destroy, then the lock surfaces go.
    assert!(lock.end());
    for (wl_surface, lock_surface) in &lock_surfaces {
        lock_surface.destroy();
        wl_surface.send_destroy();
    }
    wait_for(&conn, "two lock surfaces destroyed", || {
        server
            .lines()
            .iter()
            .filter(|l| *l == "lock surface destroy")
            .count()
            == 2
    });
    assert_eq!(lock.state(), LockState::Ended);
    assert!(
        lock.get_lock_surface(&surface(&compositor), &outputs[0])
            .is_none()
    );
    let log = server.lines();
    let tail = from_line(&log, "lock");
    assert_eq!(
        tail.iter()
            .filter(|l| l.starts_with("get_lock_surface output "))
            .count(),
        2,
        "{log:#?}"
    );
    assert!(log.iter().any(|l| l == "unlock_and_destroy"));
    assert!(!log.iter().any(|l| l == "lock destroy"), "{log:#?}");
}

#[test]
fn session_lock_destroys_when_not_locked() {
    let (server, conn) = TestServer::start(ServerConfig {
        lock_manager: true,
        outputs: vec![output_dp3()],
        lock_surface_size: (1707, 960),
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let manager = lock_manager(&globals);

    // Ended before `locked`: destroy, not unlock_and_destroy.
    let lock = LockProtocol::new(&manager).expect("lock");
    wait_for_line(&conn, &server, "lock");
    assert!(!lock.end());
    wait_for_line(&conn, &server, "lock destroy");

    // `finished` without `locked`: the owner destroys.
    let refused = LockProtocol::new(&manager).expect("lock");
    let finished = Rc::new(Cell::new(false));
    {
        let finished = finished.clone();
        refused.set_finished_handler(move || finished.set(true));
    }
    wait_for(&conn, "the second lock", || {
        server.lines().iter().filter(|l| *l == "lock").count() == 2
    });
    server.run(|ctx: &Rc<Ctx>| ctx.object("lock").post_event(1, vec![]));
    wait_for(&conn, "finished", || finished.get());
    assert!(!refused.end());
    wait_for(&conn, "the second destroy", || {
        server
            .lines()
            .iter()
            .filter(|l| *l == "lock destroy")
            .count()
            == 2
    });

    // `finished` after `locked`: unlock_and_destroy.
    let ended = LockProtocol::new(&manager).expect("lock");
    wait_for(&conn, "the third lock", || {
        server.lines().iter().filter(|l| *l == "lock").count() == 3
    });
    server.run(|ctx: &Rc<Ctx>| {
        let lock = ctx.object("lock");
        lock.post_event(0, vec![]);
        lock.post_event(1, vec![]);
    });
    let done = Rc::new(Cell::new(false));
    {
        let done = done.clone();
        ended.set_finished_handler(move || done.set(true));
    }
    wait_for(&conn, "locked then finished", || done.get());
    assert_eq!(ended.state(), LockState::Locked);
    assert!(ended.end());
    wait_for_line(&conn, &server, "unlock_and_destroy");
}

#[test]
fn toplevel_configure_ack_and_close() {
    let (server, conn) = TestServer::start(ServerConfig {
        xdg_wm_base: true,
        // maximized, activated, tiled_left
        toplevel_configure: (800, 600, vec![1, 4, 5]),
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = compositor(&globals);
    let base = wm_base(&globals);
    let wl_surface = surface(&compositor);
    let toplevel = ToplevelProtocol::new(
        &base,
        &wl_surface,
        &ToplevelOptions {
            title: "Test window".into(),
            app_id: "org.example.test".into(),
            size: Size::new(640.0, 480.0),
            min_size: Size::new(200.0, 100.0),
            max_size: Size::ZERO,
        },
    )
    .expect("toplevel");
    type Configures = Rc<RefCell<Vec<(u32, (i32, i32), ToplevelStates)>>>;
    let configures: Configures = Rc::default();
    {
        let configures = configures.clone();
        toplevel.set_configure_handler(move |serial, size, states| {
            configures.borrow_mut().push((serial, size, states))
        });
    }
    let close_requested = Rc::new(Cell::new(false));
    {
        let close_requested = close_requested.clone();
        toplevel.set_close_handler(move || close_requested.set(true));
    }
    wl_surface.send_commit();
    wait_for(&conn, "the configure", || !configures.borrow().is_empty());
    let (serial, size, states) = configures.borrow()[0];
    assert_eq!(size, (800, 600));
    assert_eq!(
        states,
        ToplevelStates {
            maximized: true,
            activated: true,
            tiled: true,
            ..ToplevelStates::default()
        }
    );
    wait_for_line(&conn, &server, &format!("xdg ack_configure {serial}"));

    server.run(|ctx: &Rc<Ctx>| ctx.object("toplevel").post_event(1, vec![]));
    wait_for(&conn, "close", || close_requested.get());
    toplevel.destroy();
    wait_for_line(&conn, &server, "xdg_surface destroy");
    let log = server.lines();
    let expected = [
        "get_xdg_surface",
        "get_toplevel",
        "set_title Test window",
        "set_app_id org.example.test",
        "set_min_size 200 100",
        "set_max_size 0 0",
    ];
    assert_eq!(
        &from_line(&log, "get_xdg_surface")[..6],
        &expected,
        "{log:#?}"
    );
    assert_eq!(
        &log[log.len() - 2..],
        &["toplevel destroy", "xdg_surface destroy"]
    );
}

#[test]
fn toplevel_states_parse_the_configure_array() {
    let array: Vec<u8> = [2u32, 3, 9, 13, 99]
        .iter()
        .flat_map(|s| s.to_ne_bytes())
        .collect();
    assert_eq!(
        ToplevelStates::from_array(&array),
        ToplevelStates {
            fullscreen: true,
            resizing: true,
            suspended: true,
            ..ToplevelStates::default()
        }
    );
    assert_eq!(ToplevelStates::from_array(&[]), ToplevelStates::default());
}

fn screen_names(screens: &Screens) -> Vec<String> {
    crate::reactive::untracked(|| screens.list().iter().map(Screen::name).collect())
}

#[test]
fn screens_from_wl_output_and_xdg_output() {
    let (server, conn) = TestServer::start(ServerConfig {
        xdg_output_version: 3,
        outputs: vec![output_dp3(), output_hdmi()],
        ..ServerConfig::default()
    });
    let globals = Rc::new(GlobalList::new(&conn).expect("registry"));
    let screens = Screens::new(&conn, &globals);
    conn.roundtrip().expect("roundtrip");
    wait_for(&conn, "two screens", || screen_names(&screens).len() == 2);
    assert_eq!(screen_names(&screens), ["DP-3", "HDMI-A-1"]);

    let dp3 = screens.by_name("DP-3").expect("DP-3");
    assert_eq!(dp3.description(), "Test monitor DP-3");
    assert_eq!(dp3.make(), "Test Make");
    assert_eq!(dp3.model(), "Test Model 27");
    assert_eq!(dp3.physical_size_mm(), (597, 336));
    assert_eq!(dp3.mode_size(), (2560, 1440));
    assert_eq!(dp3.refresh_mhz(), 143_912);
    assert_eq!(dp3.integer_scale(), 2);
    assert_eq!(dp3.transform(), OutputTransform::Normal);
    assert_eq!(dp3.logical_geometry(), Rect::new(0.0, 0.0, 1707.0, 960.0));
    assert_eq!((dp3.width(), dp3.height()), (1707.0, 960.0));
    // 2560 / 1707 rounded to 1/120: 180/120.
    assert_eq!(dp3.scale(), 1.5);
    assert!(dp3.connected());
    let hdmi = screens.by_name("HDMI-A-1").expect("HDMI-A-1");
    assert_eq!(
        hdmi.logical_geometry(),
        Rect::new(1707.0, 0.0, 1920.0, 1080.0)
    );
    assert_eq!(hdmi.scale(), 1.0);

    // The model: keys are global names, rows in announcement order.
    let model = screens.model();
    assert!(model == screens.model(), "one model per Screens");
    let changes = Rc::new(RefCell::new(Vec::new()));
    let _observer = {
        let changes = changes.clone();
        model.observe(move |change| changes.borrow_mut().push(*change))
    };
    let added = Rc::new(RefCell::new(Vec::new()));
    let removed = Rc::new(RefCell::new(Vec::new()));
    let _added = {
        let added = added.clone();
        screens
            .added
            .connect(move |s: &Screen| added.borrow_mut().push(s.clone()))
    };
    let _removed = {
        let removed = removed.clone();
        screens
            .removed
            .connect(move |s: &Screen| removed.borrow_mut().push(s.clone()))
    };

    // Hot-plug: a third output appears, then DP-3 goes.
    server.run(|ctx: &Rc<Ctx>| {
        Ctx::add_output(
            ctx,
            OutputSpec {
                name: "HTK-3",
                description: "Headless",
                make: "headless",
                model: "headless",
                physical_mm: (0, 0),
                transform: 1,
                mode: (1080, 1920, 60_000),
                scale: 1,
                logical_position: (3627, 0),
                logical_size: (1920, 1080),
            },
        )
    });
    wait_for(&conn, "the third screen", || {
        screen_names(&screens).len() == 3
    });
    assert_eq!(screen_names(&screens), ["DP-3", "HDMI-A-1", "HTK-3"]);
    assert_eq!(
        changes.borrow().as_slice(),
        &[crate::model::ModelChange::Inserted { index: 2, count: 1 }]
    );
    assert_eq!(added.borrow().len(), 1);
    let htk3 = added.borrow()[0].clone();
    assert_eq!(htk3.name(), "HTK-3");
    assert_eq!(htk3.transform(), OutputTransform::Rotate90);
    // The rotated mode's width (1920) over the logical width.
    assert_eq!(htk3.scale(), 1.0);

    server.run(|ctx: &Rc<Ctx>| ctx.remove_output("DP-3"));
    wait_for(&conn, "DP-3 removed", || screen_names(&screens).len() == 2);
    assert_eq!(screen_names(&screens), ["HDMI-A-1", "HTK-3"]);
    assert_eq!(
        changes.borrow().last(),
        Some(&crate::model::ModelChange::Removed { index: 0, count: 1 })
    );
    assert_eq!(removed.borrow().as_slice(), std::slice::from_ref(&dp3));
    assert!(!dp3.connected());
    assert!(dp3.wl_output().is_none());
    assert_eq!(model.key(0), Some(u64::from(hdmi.global_name())));
    wait_for_line(&conn, &server, "output DP-3 release");
    assert!(server.has("xdg_output destroy"));
}

#[test]
fn screens_without_xdg_output() {
    let (_server, conn) = TestServer::start(ServerConfig {
        outputs: vec![OutputSpec {
            transform: 3,
            ..output_dp3()
        }],
        ..ServerConfig::default()
    });
    let globals = Rc::new(GlobalList::new(&conn).expect("registry"));
    let screens = Screens::new(&conn, &globals);
    conn.roundtrip().expect("roundtrip");
    wait_for(&conn, "the screen", || screen_names(&screens).len() == 1);
    let screen = screens.by_name("DP-3").expect("DP-3");
    // 270°: 1440×2560 over the integer scale 2.
    assert_eq!(
        screen.logical_geometry(),
        Rect::new(0.0, 0.0, 720.0, 1280.0)
    );
    assert_eq!(screen.scale(), 2.0);
}

#[test]
fn activation_token_request() {
    let (server, conn) = TestServer::start(ServerConfig {
        activation: true,
        seat: true,
        ..ServerConfig::default()
    });
    let globals = GlobalList::new(&conn).expect("registry");
    let compositor = compositor(&globals);
    let activation = CcXdgActivationV1::new(
        globals
            .bind(&XDG_ACTIVATION_V1_INTERFACE, 1..=1)
            .expect("activation"),
    );
    let seat = CcWlSeat::new(
        globals
            .bind(&wayland::WL_SEAT_INTERFACE, 5..=9)
            .expect("seat"),
    );
    let wl_surface = surface(&compositor);
    let token = Rc::new(RefCell::new(None));
    {
        let token = token.clone();
        assert!(request_token(
            &activation,
            Some((7, &seat)),
            Some("org.example.app"),
            Some(&wl_surface),
            move |value| *token.borrow_mut() = Some(value),
        ));
    }
    wait_for(&conn, "the token", || token.borrow().is_some());
    assert_eq!(token.borrow().as_deref(), Some("token-123"));
    wait_for_line(&conn, &server, "token destroy");
    activation.send_activate("token-123", &wl_surface);
    let surface_id = wl_surface.proxy().expect("proxy").id();
    wait_for_line(&conn, &server, &format!("activate token-123 {surface_id}"));
    let log = server.lines();
    assert_eq!(
        from_line(&log, "get_activation_token"),
        &[
            "get_activation_token".to_owned(),
            "set_serial 7 seat true".to_owned(),
            "set_app_id org.example.app".to_owned(),
            format!("set_surface {surface_id}"),
            "token commit".to_owned(),
            "token destroy".to_owned(),
            format!("activate token-123 {surface_id}"),
        ]
    );
}

/// `App::request_activation_token` always answers: `done(None)` on the
/// next loop iteration when the request cannot be sent (here the
/// activation object was destroyed, so `get_activation_token` makes no
/// proxy) and when there is no activation global; the token otherwise.
#[test]
fn activation_token_request_that_cannot_be_sent_answers_none() {
    let (_server, conn) = TestServer::start(ServerConfig {
        activation: true,
        seat: true,
        ..ServerConfig::default()
    });
    let event_loop = hypertk_core::EventLoop::new().expect("event loop");
    let globals = GlobalList::new(&conn).expect("registry");
    let bind = || {
        CcXdgActivationV1::new(
            globals
                .bind(&XDG_ACTIVATION_V1_INTERFACE, 1..=1)
                .expect("activation"),
        )
    };
    let answers: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
    let record = || {
        let answers = answers.clone();
        move |token: Option<String>| answers.borrow_mut().push(token)
    };
    let dispatch = |what: &str, until: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while answers.borrow().len() < until {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            conn.flush().ok();
            conn.dispatch_timeout(Some(std::time::Duration::from_millis(5)))
                .expect("dispatch");
            event_loop
                .dispatch(Some(std::time::Duration::from_millis(5)))
                .expect("loop");
        }
    };

    // The object is gone: the request cannot be sent.
    let dead = bind();
    dead.send_destroy();
    request_token_or_none(&event_loop, &conn, Some(&dead), None, None, None, record());
    assert!(answers.borrow().is_empty(), "not before the next iteration");
    dispatch("the failed request's answer", 1);
    assert_eq!(*answers.borrow(), [None]);

    // No activation global.
    request_token_or_none(&event_loop, &conn, None, None, None, None, record());
    dispatch("the answer without the protocol", 2);
    assert_eq!(*answers.borrow(), [None, None]);

    // A live object: the compositor's token.
    let live = bind();
    request_token_or_none(&event_loop, &conn, Some(&live), None, None, None, record());
    dispatch("the token", 3);
    assert_eq!(
        *answers.borrow(),
        [None, None, Some("token-123".to_owned())]
    );
    // Each `done` ran once.
    for _ in 0..5 {
        conn.dispatch_timeout(Some(std::time::Duration::from_millis(5)))
            .expect("dispatch");
        event_loop
            .dispatch(Some(std::time::Duration::from_millis(5)))
            .expect("loop");
    }
    assert_eq!(answers.borrow().len(), 3);
}
