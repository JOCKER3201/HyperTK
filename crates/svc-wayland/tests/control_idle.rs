// HyperTK integration test, no upstream counterpart.
//
// Idle notification and inhibition against a fake compositor (HyperWM's
// server core on a thread, no compositor needed). Expected values come from
// ext-idle-notify-v1 and idle-inhibit-unstable-v1: the requests' opcodes and
// arguments, and the `idled`/`resumed` events.

mod control_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use control_support::{Fake, Log};
use hypertk_protocols::BindError;
use hypertk_protocols::ext_idle_notify_v1::EXT_IDLE_NOTIFIER_V1_INTERFACE;
use hypertk_protocols::idle_inhibit_unstable_v1::{
    ZWP_IDLE_INHIBIT_MANAGER_V1_INTERFACE, ZWP_IDLE_INHIBITOR_V1_INTERFACE,
};
use hypertk_protocols::wayland::{
    CcWlCompositor, CcWlSeat, CcWlSurface, WL_COMPOSITOR_INTERFACE, WL_SEAT_INTERFACE,
    WL_SURFACE_INTERFACE,
};
use hypertk_svc_wayland::{Error, IdleInhibitors, IdleNotifier};
use hyperwm_wayland_server::{Display, Global, Resource};

const WAIT: Duration = Duration::from_secs(5);

/// `ext_idle_notification_v1` events.
const IDLED: u16 = 0;
const RESUMED: u16 = 1;

/// What the fake keeps for the commands.
#[derive(Default)]
struct State {
    notifications: RefCell<Vec<Resource>>,
}

/// Which globals the fake offers.
struct Offer {
    notifier_version: Option<u32>,
    inhibit: bool,
}

fn setup(display: &Display, log: &Log, offer: Offer) -> (Vec<Global>, Rc<State>) {
    let state = Rc::new(State::default());
    let mut globals = Vec::new();

    globals.push(
        Global::create(display, &WL_SEAT_INTERFACE, 5, |client, version, id| {
            Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
        })
        .expect("seat global"),
    );

    let compositor_log = log.clone();
    globals.push(
        Global::create(
            display,
            &WL_COMPOSITOR_INTERFACE,
            4,
            move |client, version, id| {
                let compositor = Resource::create(client, &WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
                let log = compositor_log.clone();
                compositor.set_dispatcher(move |resource, opcode, mut args| {
                    if opcode == 0 {
                        let id = args.new_id();
                        let client = resource.client().expect("client");
                        let surface = Resource::create(
                            &client,
                            &WL_SURFACE_INTERFACE,
                            resource.version(),
                            id,
                        )
                        .expect("surface");
                        let log = log.clone();
                        surface.set_dispatcher(move |resource, opcode, _| {
                            if opcode == 0 {
                                log.push(format!("surface.destroy id={}", resource.id()));
                                resource.destroy();
                            }
                        });
                    }
                });
            },
        )
        .expect("compositor global"),
    );

    if let Some(version) = offer.notifier_version {
        let notifier_log = log.clone();
        let notifier_state = state.clone();
        globals.push(
            Global::create(
                display,
                &EXT_IDLE_NOTIFIER_V1_INTERFACE,
                version,
                move |client, version, id| {
                    let notifier =
                        Resource::create(client, &EXT_IDLE_NOTIFIER_V1_INTERFACE, version, id)
                            .expect("notifier");
                    let log = notifier_log.clone();
                    let state = notifier_state.clone();
                    notifier.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => {
                            log.push("notifier.destroy");
                            resource.destroy();
                        }
                        1 | 2 => {
                            let id = args.new_id();
                            let timeout = args.uint();
                            let seat = args.object().expect("seat");
                            let name = if opcode == 1 {
                                "get_idle_notification"
                            } else {
                                "get_input_idle_notification"
                            };
                            log.push(format!("{name} timeout={timeout} seat={}", seat.id()));
                            let client = resource.client().expect("client");
                            let notification = Resource::create(
                                &client,
                                &hypertk_protocols::ext_idle_notify_v1::EXT_IDLE_NOTIFICATION_V1_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("notification");
                            let destroy_log = log.clone();
                            notification.set_dispatcher(move |resource, opcode, _| {
                                if opcode == 0 {
                                    destroy_log
                                        .push(format!("notification.destroy id={}", resource.id()));
                                    resource.destroy();
                                }
                            });
                            state.notifications.borrow_mut().push(notification);
                        }
                        _ => {}
                    });
                },
            )
            .expect("notifier global"),
        );
    }

    if offer.inhibit {
        let manager_log = log.clone();
        globals.push(
            Global::create(
                display,
                &ZWP_IDLE_INHIBIT_MANAGER_V1_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &ZWP_IDLE_INHIBIT_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("manager");
                    let log = manager_log.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => {
                            log.push("inhibit_manager.destroy");
                            resource.destroy();
                        }
                        1 => {
                            let id = args.new_id();
                            let surface = args.object().expect("surface");
                            log.push(format!("create_inhibitor surface={}", surface.id()));
                            let client = resource.client().expect("client");
                            let inhibitor = Resource::create(
                                &client,
                                &ZWP_IDLE_INHIBITOR_V1_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("inhibitor");
                            let log = log.clone();
                            inhibitor.set_dispatcher(move |resource, opcode, _| {
                                if opcode == 0 {
                                    log.push(format!("inhibitor.destroy id={}", resource.id()));
                                    resource.destroy();
                                }
                            });
                        }
                        _ => {}
                    });
                },
            )
            .expect("inhibit global"),
        );
    }
    (globals, state)
}

fn start(offer: Offer) -> Fake<Rc<State>> {
    Fake::start("control_idle", move |display, log| {
        setup(display, log, offer)
    })
}

fn seat(fake: &Fake<Rc<State>>) -> hypertk_wayland_client::Sp<CcWlSeat> {
    CcWlSeat::new(
        fake.globals
            .bind(&WL_SEAT_INTERFACE, 1..=5)
            .expect("bind wl_seat"),
    )
}

fn notifier_only(version: u32) -> Fake<Rc<State>> {
    start(Offer {
        notifier_version: Some(version),
        inhibit: false,
    })
}

#[test]
fn a_watch_that_honors_inhibitors_toggles_with_idled_and_resumed() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    assert_eq!(notifier.version(), 2);
    assert!(notifier.supports_input_idle());

    let watch = notifier.watch(Duration::from_secs(5), true).expect("watch");
    assert_eq!(watch.timeout(), Duration::from_secs(5));
    assert!(watch.honors_inhibitors());
    assert!(!watch.is_idle(), "a watch starts active");
    fake.roundtrip();
    let seat_id = seat.proxy().expect("seat").id();
    assert_eq!(
        fake.log.with_prefix("get_"),
        vec![format!("get_idle_notification timeout=5000 seat={seat_id}")]
    );

    let seen = Rc::new(RefCell::new(Vec::new()));
    let subscription = {
        let seen = seen.clone();
        watch.subscribe(move |idle| seen.borrow_mut().push(*idle))
    };
    fake.run(|state| state.notifications.borrow()[0].post_event(IDLED, vec![]));
    assert!(fake.dispatch_until(WAIT, || watch.is_idle()));
    assert_eq!(*seen.borrow(), [true]);
    fake.run(|state| state.notifications.borrow()[0].post_event(RESUMED, vec![]));
    assert!(fake.dispatch_until(WAIT, || !watch.is_idle()));
    assert_eq!(*seen.borrow(), [true, false]);

    // Once unsubscribed, nothing is called, but the state follows.
    drop(subscription);
    fake.run(|state| state.notifications.borrow()[0].post_event(IDLED, vec![]));
    assert!(fake.dispatch_until(WAIT, || watch.is_idle()));
    assert_eq!(*seen.borrow(), [true, false]);
}

#[test]
fn a_watch_that_ignores_inhibitors_uses_the_input_request() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    let watch = notifier
        .watch(Duration::from_millis(1500), false)
        .expect("input watch");
    assert!(!watch.honors_inhibitors());
    assert_eq!(watch.timeout(), Duration::from_millis(1500));
    fake.roundtrip();
    let seat_id = seat.proxy().expect("seat").id();
    assert_eq!(
        fake.log.with_prefix("get_"),
        vec![format!(
            "get_input_idle_notification timeout=1500 seat={seat_id}"
        )]
    );
}

#[test]
fn version_one_refuses_watches_that_ignore_inhibitors() {
    let fake = notifier_only(1);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    assert_eq!(notifier.version(), 1);
    assert!(!notifier.supports_input_idle());
    assert!(matches!(
        notifier.watch(Duration::from_secs(1), false),
        Err(Error::Unsupported(_))
    ));
    fake.roundtrip();
    assert!(fake.log.with_prefix("get_").is_empty(), "nothing was sent");
    // The plain watch works on version 1.
    let watch = notifier
        .watch(Duration::from_secs(1), true)
        .expect("plain watch");
    fake.roundtrip();
    assert_eq!(fake.log.count("get_idle_notification"), 1);
    drop(watch);
}

#[test]
fn timeouts_go_out_in_milliseconds_clamped_to_u32() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    let zero = notifier.watch(Duration::ZERO, true).expect("zero");
    let long = notifier
        .watch(Duration::from_secs(10_000_000), true)
        .expect("long");
    fake.roundtrip();
    let lines = fake.log.with_prefix("get_");
    assert!(lines[0].contains("timeout=0 "), "{lines:?}");
    assert!(lines[1].contains("timeout=4294967295 "), "{lines:?}");
    drop((zero, long));
}

#[test]
fn dropping_a_watch_sends_destroy() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    let watch = notifier.watch(Duration::from_secs(1), true).expect("watch");
    fake.roundtrip();
    assert_eq!(fake.log.count("notification.destroy"), 0);
    drop(watch);
    // No roundtrip of ours in between: the drop flushed the request itself.
    assert!(
        fake.log.wait_for_prefix(WAIT, "notification.destroy"),
        "{:?}",
        fake.log.lines()
    );
}

#[test]
fn a_callback_may_drop_its_subscription_and_the_watch() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    let watch = Rc::new(RefCell::new(Some(
        notifier.watch(Duration::from_secs(1), true).expect("watch"),
    )));
    fake.roundtrip();

    let calls = Rc::new(RefCell::new(0));
    let subscription: Rc<RefCell<Option<hypertk_svc_wayland::Subscription>>> = Rc::default();
    {
        let calls = calls.clone();
        let watch_slot = watch.clone();
        let own = subscription.clone();
        let created = watch.borrow().as_ref().expect("watch").subscribe(move |_| {
            *calls.borrow_mut() += 1;
            // Drops this callback's own subscription and the watch.
            drop(own.borrow_mut().take());
            drop(watch_slot.borrow_mut().take());
        });
        *subscription.borrow_mut() = Some(created);
    }
    fake.run(|state| state.notifications.borrow()[0].post_event(IDLED, vec![]));
    assert!(fake.dispatch_until(WAIT, || *calls.borrow() == 1));
    assert!(watch.borrow().is_none());
    assert!(fake.log.wait_for_prefix(WAIT, "notification.destroy"));
    fake.roundtrip();
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn repeated_idled_without_resumed_calls_subscribers_once() {
    let fake = notifier_only(2);
    let seat = seat(&fake);
    let notifier = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect("notifier");
    let watch = notifier.watch(Duration::from_secs(1), true).expect("watch");
    fake.roundtrip();
    let calls = Rc::new(RefCell::new(0));
    let _subscription = {
        let calls = calls.clone();
        watch.subscribe(move |_| *calls.borrow_mut() += 1)
    };
    fake.run(|state| {
        let notification = state.notifications.borrow()[0].clone();
        notification.post_event(IDLED, vec![]);
        notification.post_event(IDLED, vec![]);
    });
    assert!(fake.dispatch_until(WAIT, || watch.is_idle()));
    fake.roundtrip();
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn a_missing_global_is_a_bind_error() {
    let fake = start(Offer {
        notifier_version: None,
        inhibit: false,
    });
    let seat = seat(&fake);
    let error = IdleNotifier::new(&fake.conn, &fake.globals, &seat).expect_err("no notifier");
    assert!(
        matches!(
            error,
            Error::Bind(BindError::Missing("ext_idle_notifier_v1"))
        ),
        "{error}"
    );
    let error = IdleInhibitors::new(&fake.conn, &fake.globals).expect_err("no inhibit manager");
    assert!(
        matches!(
            error,
            Error::Bind(BindError::Missing("zwp_idle_inhibit_manager_v1"))
        ),
        "{error}"
    );
}

#[test]
fn an_inhibitor_is_created_for_the_surface_and_destroyed_on_drop() {
    let fake = start(Offer {
        notifier_version: None,
        inhibit: true,
    });
    let compositor = CcWlCompositor::new(
        fake.globals
            .bind(&WL_COMPOSITOR_INTERFACE, 4..=4)
            .expect("compositor"),
    );
    let surface = CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let surface_proxy = surface.proxy().expect("surface proxy");
    assert_eq!(surface_proxy.class(), WL_SURFACE_INTERFACE.name);

    let inhibitors = IdleInhibitors::new(&fake.conn, &fake.globals).expect("inhibitors");
    let inhibitor = inhibitors.inhibit(&surface);
    assert_eq!(inhibitor.surface(), surface_proxy);
    fake.roundtrip();
    assert_eq!(
        fake.log.with_prefix("create_inhibitor"),
        vec![format!("create_inhibitor surface={}", surface_proxy.id())]
    );
    assert_eq!(fake.log.count("inhibitor.destroy"), 0);

    drop(inhibitor);
    assert!(
        fake.log.wait_for_prefix(WAIT, "inhibitor.destroy"),
        "{:?}",
        fake.log.lines()
    );
    // The surface is untouched.
    fake.roundtrip();
    assert_eq!(fake.log.count("surface.destroy"), 0);

    // Two inhibitors on one surface are independent.
    let first = inhibitors.inhibit(&surface);
    let second = inhibitors.inhibit(&surface);
    drop(first);
    assert!(fake.log.wait_for(WAIT, |lines| {
        lines
            .iter()
            .filter(|line| line.starts_with("inhibitor.destroy"))
            .count()
            == 2
    }));
    drop(second);
    assert!(fake.log.wait_for(WAIT, |lines| {
        lines
            .iter()
            .filter(|line| line.starts_with("inhibitor.destroy"))
            .count()
            == 3
    }));
}
