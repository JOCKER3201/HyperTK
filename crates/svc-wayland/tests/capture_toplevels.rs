// HyperTK integration test, no upstream counterpart.
//
// `Toplevels` against a fake compositor (HyperWM's server core on a
// thread): a fake wlr-foreign-toplevel manager (version 3) announces two
// handles, changes a title, activates the second, closes the first and
// finishes; the expected changes follow the protocol's event order
// (`done` completes a handle's state) and the module's rules. Requests
// reach the fake with the XML's opcodes and arguments. ext handles pair
// with wlr handles by app id and title, the older first. Expected values:
// wlr-foreign-toplevel-management-unstable-v1.xml and
// ext-foreign-toplevel-list-v1.xml.

mod capture_support;

use std::cell::RefCell;
use std::rc::Rc;

use capture_support::{Fake, World, global, u32_array, watchdog};
use hypertk_core::geom::IRect;
use hypertk_protocols::{
    ext_foreign_toplevel_list_v1 as ext, wayland,
    wlr_foreign_toplevel_management_unstable_v1 as wlr,
};
use hypertk_svc_wayland::{Error, ToplevelState, Toplevels, ToplevelsChange};
use hypertk_wayland_client::{RawArgument, Sp};
use hyperwm_wayland_server::{Display, Global, Resource};

/// The fake's manager globals; handles log their requests as
/// `"<name>.<request> args"`.
fn setup(display: &Display, world: &Rc<World>, with_ext: bool) -> Vec<Global> {
    let mut globals = vec![global(
        display,
        world,
        &wlr::ZWLR_FOREIGN_TOPLEVEL_MANAGER_V1_INTERFACE,
        3,
        "manager",
        |world, _, opcode, _| {
            if opcode == 0 {
                world.log("manager.stop");
            }
        },
    )];
    if with_ext {
        globals.push(global(
            display,
            world,
            &ext::EXT_FOREIGN_TOPLEVEL_LIST_V1_INTERFACE,
            1,
            "list",
            |world, r, opcode, _| match opcode {
                0 => world.log("list.stop"),
                1 => r.destroy(),
                _ => {}
            },
        ));
    }
    globals
}

/// Creates a wlr handle named `name` and announces it.
fn new_handle(world: &Rc<World>, name: &'static str) -> Resource {
    let handle = world.create(&wlr::ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_INTERFACE, 3);
    let w = world.clone();
    handle.set_dispatcher(move |r, opcode, mut args| {
        let line = match opcode {
            0 => "set_maximized".to_owned(),
            1 => "unset_maximized".to_owned(),
            2 => "set_minimized".to_owned(),
            3 => "unset_minimized".to_owned(),
            4 => format!("activate {}", args.object().map_or(0, |o| o.id())),
            5 => "close".to_owned(),
            6 => {
                let surface = args.object().map_or(0, |o| o.id());
                let (x, y, width, height) = (args.int(), args.int(), args.int(), args.int());
                format!("set_rectangle {surface} {x} {y} {width} {height}")
            }
            7 => {
                r.destroy();
                "destroy".to_owned()
            }
            8 => format!("set_fullscreen {}", args.object().map_or(0, |o| o.id())),
            9 => "unset_fullscreen".to_owned(),
            other => format!("opcode {other}"),
        };
        w.log(format!("{name}.{line}"));
    });
    world.set(name, &handle);
    world
        .object("manager")
        .post_event(0, vec![RawArgument::NewId(handle.id())]);
    handle
}

/// Sends a handle's state: title, app id, state array, `done`.
fn describe(handle: &Resource, title: &str, app_id: &str, states: &[u32]) {
    handle.post_event(0, vec![RawArgument::Str(Some(title.to_owned()))]);
    handle.post_event(1, vec![RawArgument::Str(Some(app_id.to_owned()))]);
    handle.post_event(4, vec![u32_array(states)]);
}

fn done(handle: &Resource) {
    handle.post_event(5, vec![]);
}

/// Creates an ext handle and announces it with its first `done`.
fn new_ext_handle(
    world: &Rc<World>,
    name: &'static str,
    identifier: &str,
    app_id: &str,
    title: &str,
) {
    let handle = world.create(&ext::EXT_FOREIGN_TOPLEVEL_HANDLE_V1_INTERFACE, 1);
    let w = world.clone();
    handle.set_dispatcher(move |r, opcode, _| {
        if opcode == 0 {
            w.log(format!("{name}.destroy"));
            r.destroy();
        }
    });
    world.set(name, &handle);
    world
        .object("list")
        .post_event(0, vec![RawArgument::NewId(handle.id())]);
    handle.post_event(2, vec![RawArgument::Str(Some(title.to_owned()))]);
    handle.post_event(3, vec![RawArgument::Str(Some(app_id.to_owned()))]);
    handle.post_event(4, vec![RawArgument::Str(Some(identifier.to_owned()))]);
    handle.post_event(1, vec![]);
}

fn record(
    toplevels: &Toplevels,
) -> (
    Rc<RefCell<Vec<ToplevelsChange>>>,
    hypertk_core::Subscription,
) {
    let changes = Rc::new(RefCell::new(Vec::new()));
    let sink = changes.clone();
    let subscription = toplevels.subscribe(move |change| sink.borrow_mut().push(change.clone()));
    (changes, subscription)
}

#[test]
fn toplevels_follow_the_manager() {
    let done_flag = watchdog("toplevels_follow_the_manager", 60);
    let fake = Fake::start(|display, world| setup(display, world, false));
    let output = wayland::CcWlOutput::new(
        fake.globals
            .bind(&wayland::WL_OUTPUT_INTERFACE, 1..=4)
            .expect("wl_output"),
    );
    let seat: Sp<wayland::CcWlSeat> = wayland::CcWlSeat::new(
        fake.globals
            .bind(&wayland::WL_SEAT_INTERFACE, 1..=7)
            .expect("wl_seat"),
    );
    let compositor = wayland::CcWlCompositor::new(
        fake.globals
            .bind(&wayland::WL_COMPOSITOR_INTERFACE, 1..=6)
            .expect("wl_compositor"),
    );
    let surface = wayland::CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let toplevels = Toplevels::new(&fake.conn, &fake.globals).expect("toplevels");
    assert_eq!(toplevels.version(), 3);
    assert!(!toplevels.has_ext_list());
    let (changes, _subscription) = record(&toplevels);
    fake.settle();

    // Two handles; A on the output, B a child of A.
    fake.run(|world| {
        let a = new_handle(world, "a");
        describe(&a, "Alpha", "app.a", &[]);
        let output = world.object("wl_output");
        a.post_event(2, vec![RawArgument::Object(output.id())]);
        done(&a);
        let b = new_handle(world, "b");
        describe(&b, "Beta", "app.b", &[0]);
        b.post_event(7, vec![RawArgument::Object(a.id())]);
        done(&b);
    });
    let list = toplevels.list();
    assert_eq!(list.len(), 2);
    let (a, b) = (list[0].clone(), list[1].clone());
    assert_eq!(
        (a.app_id().as_str(), a.title().as_str()),
        ("app.a", "Alpha")
    );
    assert_eq!((b.app_id().as_str(), b.title().as_str()), ("app.b", "Beta"));
    assert_eq!(a.outputs(), vec![output.proxy().expect("output")]);
    assert_eq!(
        b.state(),
        ToplevelState {
            maximized: true,
            ..ToplevelState::default()
        }
    );
    assert_eq!(b.parent(), Some(a.clone()));
    assert_eq!(a.parent(), None);
    assert!(a.id() >= 1 && b.id() > a.id());
    assert_eq!(toplevels.find_by_id(b.id()), Some(b.clone()));
    assert_eq!(toplevels.active(), None);
    assert!(a.wlr_handle().is_some() && a.ext_handle().is_none() && a.identifier().is_none());

    // A new title for A; then B is activated.
    fake.run(|world| {
        let a = world.object("a");
        a.post_event(0, vec![RawArgument::Str(Some("Alpha 2".into()))]);
        done(&a);
        let b = world.object("b");
        b.post_event(4, vec![u32_array(&[0, 2])]);
        done(&b);
    });
    assert_eq!(a.title(), "Alpha 2");
    assert!(b.state().activated && b.state().maximized);
    assert_eq!(toplevels.active(), Some(b.clone()));

    // Requests with the XML's arguments.
    b.activate(&seat);
    b.set_rectangle(&surface, IRect::new(1, 2, 30, 40));
    b.set_maximized(true);
    b.set_minimized(false);
    b.set_fullscreen(true, output.proxy().as_ref());
    b.set_fullscreen(false, None);
    b.close();
    let seat_id = seat.proxy().expect("seat").id();
    let surface_id = surface.proxy().expect("surface").id();
    let output_id = output.proxy().expect("output").id();
    assert_eq!(fake.wait_log("b.activate"), format!("b.activate {seat_id}"));
    assert_eq!(
        fake.wait_log("b.set_rectangle"),
        format!("b.set_rectangle {surface_id} 1 2 30 40")
    );
    fake.wait_log("b.close");
    let b_requests: Vec<String> = fake
        .log()
        .into_iter()
        .filter(|l| l.starts_with("b."))
        .collect();
    assert_eq!(
        b_requests,
        [
            format!("b.activate {seat_id}"),
            format!("b.set_rectangle {surface_id} 1 2 30 40"),
            "b.set_maximized".to_owned(),
            "b.unset_minimized".to_owned(),
            format!("b.set_fullscreen {output_id}"),
            "b.unset_fullscreen".to_owned(),
            "b.close".to_owned(),
        ]
    );

    // A closes: its handle is destroyed.
    fake.run(|world| world.object("a").post_event(6, vec![]));
    assert!(a.is_closed());
    assert!(a.wlr_handle().is_none());
    assert_eq!(a.title(), "Alpha 2", "the last values stay");
    fake.wait_log("a.destroy");
    a.close();
    fake.settle();
    assert_eq!(
        fake.count_log("a.close"),
        0,
        "a closed toplevel sends nothing"
    );
    assert_eq!(toplevels.list(), vec![b.clone()]);

    // The manager finishes.
    fake.run(|world| world.object("manager").post_event(1, vec![]));
    assert!(toplevels.is_finished());
    assert!(toplevels.list().is_empty());
    assert!(b.is_closed());
    assert_eq!(
        *changes.borrow(),
        vec![
            ToplevelsChange::Added(a.clone()),
            ToplevelsChange::Added(b.clone()),
            ToplevelsChange::Changed(a.clone()),
            ToplevelsChange::Changed(b.clone()),
            ToplevelsChange::ActiveChanged(Some(b.clone())),
            ToplevelsChange::Removed(a.clone()),
            ToplevelsChange::Removed(b.clone()),
            ToplevelsChange::ActiveChanged(None),
            ToplevelsChange::Finished,
        ]
    );
    drop(toplevels);
    fake.settle();
    assert_eq!(
        fake.count_log("manager.stop"),
        0,
        "a finished manager is not stopped"
    );
    done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn ext_handles_pair_by_app_id_and_title() {
    let done_flag = watchdog("ext_handles_pair_by_app_id_and_title", 60);
    let fake = Fake::start(|display, world| setup(display, world, true));
    let toplevels = Toplevels::new(&fake.conn, &fake.globals).expect("toplevels");
    assert!(toplevels.has_ext_list());
    let (changes, _subscription) = record(&toplevels);
    fake.settle();

    // Two windows with the same app id and title: the older pairs first.
    fake.run(|world| {
        for name in ["h1", "h2"] {
            let h = new_handle(world, name);
            describe(&h, "Same", "dup", &[]);
            done(&h);
        }
        new_ext_handle(world, "e1", "aaa", "dup", "Same");
        new_ext_handle(world, "e2", "bbb", "dup", "Same");
    });
    let list = toplevels.list();
    assert_eq!(list.len(), 2);
    let (h1, h2) = (list[0].clone(), list[1].clone());
    assert_eq!(h1.identifier().as_deref(), Some("aaa"));
    assert_eq!(h2.identifier().as_deref(), Some("bbb"));
    assert!(h1.ext_handle().is_some() && h2.ext_handle().is_some());
    assert_eq!(toplevels.find_by_identifier("bbb"), Some(h2.clone()));
    assert_eq!(toplevels.find_by_identifier("zzz"), None);

    // An ext handle that comes first waits for its wlr handle.
    fake.run(|world| new_ext_handle(world, "e3", "ccc", "late", "Late"));
    assert_eq!(toplevels.find_by_identifier("ccc"), None);
    fake.run(|world| {
        let h = new_handle(world, "h3");
        describe(&h, "Late", "late", &[]);
        done(&h);
    });
    let h3 = toplevels
        .find_by_identifier("ccc")
        .expect("paired at the wlr done");
    assert_eq!(h3.app_id(), "late");

    // The ext handle closes: the ext handle goes, the identifier stays.
    fake.run(|world| world.object("e1").post_event(0, vec![]));
    assert!(h1.ext_handle().is_none());
    assert_eq!(h1.identifier().as_deref(), Some("aaa"));
    fake.wait_log("e1.destroy");

    assert_eq!(
        *changes.borrow(),
        vec![
            ToplevelsChange::Added(h1.clone()),
            ToplevelsChange::Added(h2.clone()),
            ToplevelsChange::Changed(h1.clone()),
            ToplevelsChange::Changed(h2.clone()),
            ToplevelsChange::Added(h3.clone()),
        ]
    );
    // Dropping the last handle stops the manager and the list.
    drop(toplevels);
    fake.wait_log("manager.stop");
    fake.wait_log("list.stop");
    done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn a_missing_manager_is_a_bind_error() {
    let done_flag = watchdog("a_missing_manager_is_a_bind_error", 30);
    let fake = Fake::start(|_, _| Vec::new());
    match Toplevels::new(&fake.conn, &fake.globals) {
        Err(Error::Bind(_)) => {}
        other => panic!("expected a bind error, got {other:?}"),
    }
    done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn an_ext_handle_of_a_closed_window_pairs_with_no_other() {
    // wlr `closed` and ext `closed` are events of two protocols; the second
    // may come later. Until then the ext handle of the closed window is
    // still listed, and a new window with the same app id and title must
    // not take its identifier (ext-foreign-toplevel-list: an identifier
    // names one toplevel).
    let done_flag = watchdog("an_ext_handle_of_a_closed_window_pairs_with_no_other", 60);
    let fake = Fake::start(|display, world| setup(display, world, true));
    let toplevels = Toplevels::new(&fake.conn, &fake.globals).expect("toplevels");
    fake.settle();
    fake.run(|world| {
        let h = new_handle(world, "h1");
        describe(&h, "Same", "dup", &[]);
        done(&h);
        new_ext_handle(world, "e1", "aaa", "dup", "Same");
    });
    let h1 = toplevels.list()[0].clone();
    assert_eq!(h1.identifier().as_deref(), Some("aaa"));

    // The window closes; its ext handle's `closed` has not come yet when a
    // new window with the same app id and title appears.
    fake.run(|world| world.object("h1").post_event(6, vec![]));
    assert!(h1.is_closed());
    fake.run(|world| {
        let h = new_handle(world, "h2");
        describe(&h, "Same", "dup", &[]);
        done(&h);
    });
    let h2 = toplevels.list()[0].clone();
    assert_ne!(h2, h1);
    assert_eq!(h2.identifier(), None, "took the closed window's identifier");
    assert!(h2.ext_handle().is_none());
    assert_eq!(toplevels.find_by_identifier("aaa"), None);

    // Its own ext handle pairs with it; the old one's `closed` changes
    // nothing.
    fake.run(|world| new_ext_handle(world, "e2", "bbb", "dup", "Same"));
    assert_eq!(h2.identifier().as_deref(), Some("bbb"));
    fake.run(|world| world.object("e1").post_event(0, vec![]));
    fake.wait_log("e1.destroy");
    assert_eq!(h2.identifier().as_deref(), Some("bbb"));
    assert!(h2.ext_handle().is_some());
    drop(toplevels);
    done_flag.store(true, std::sync::atomic::Ordering::SeqCst);
}
