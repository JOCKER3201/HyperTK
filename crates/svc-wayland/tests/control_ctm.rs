// HyperTK integration test, no upstream counterpart.
//
// CTM control against a fake compositor (HyperWM's server core on a thread).
// Expected values come from hyperwm-ctm-control-v1 (`set_ctm_for_output`
// with nine `wl_fixed_t` components, `commit`, `destroy`) and from
// wl_fixed_t's 24.8 format worked out by hand (0.5 is 128, 1.0 is 256,
// 0.823415 · 256 = 210.79 is 211).

mod control_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use control_support::{Fake, Log};
use hypertk_protocols::BindError;
use hypertk_protocols::hyperwm_ctm_control_v1::HYPERWM_CTM_CONTROL_MANAGER_V1_INTERFACE;
use hypertk_protocols::wayland::{CcWlOutput, CcWlSeat, WL_OUTPUT_INTERFACE, WL_SEAT_INTERFACE};
use hypertk_svc_wayland::{Ctm, CtmControl, Error};
use hyperwm_wayland_server::{Display, Global, Resource};

const WAIT: Duration = Duration::from_secs(5);

/// `hyperwm_ctm_control_manager_v1` event `blocked` (since version 2).
const BLOCKED: u16 = 0;

/// The manager resources the fake handed out.
type Managers = Rc<RefCell<Vec<Resource>>>;

fn setup(display: &Display, log: &Log, version: Option<u32>) -> (Vec<Global>, Managers) {
    let managers = Managers::default();
    let mut globals = Vec::new();
    globals.push(
        Global::create(display, &WL_SEAT_INTERFACE, 5, |client, version, id| {
            Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
        })
        .expect("seat global"),
    );
    let output_log = log.clone();
    globals.push(
        Global::create(
            display,
            &WL_OUTPUT_INTERFACE,
            4,
            move |client, version, id| {
                let output =
                    Resource::create(client, &WL_OUTPUT_INTERFACE, version, id).expect("output");
                let log = output_log.clone();
                output.set_dispatcher(move |resource, opcode, _| {
                    if opcode == 0 {
                        log.push(format!("output.release id={}", resource.id()));
                        resource.destroy();
                    }
                });
            },
        )
        .expect("output global"),
    );
    if let Some(version) = version {
        let manager_log = log.clone();
        let managers = managers.clone();
        globals.push(
            Global::create(
                display,
                &HYPERWM_CTM_CONTROL_MANAGER_V1_INTERFACE,
                version,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &HYPERWM_CTM_CONTROL_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("manager");
                    manager_log.push(format!("ctm.bound version={version}"));
                    let log = manager_log.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        // set_ctm_for_output(output, 9 × fixed)
                        0 => {
                            let output = args.object().expect("output");
                            let values: Vec<String> =
                                (0..9).map(|_| args.fixed().0.to_string()).collect();
                            log.push(format!(
                                "set_ctm output={} m={}",
                                output.id(),
                                values.join(",")
                            ));
                        }
                        1 => log.push("commit"),
                        2 => {
                            log.push("ctm.destroy");
                            resource.destroy();
                        }
                        _ => {}
                    });
                    managers.borrow_mut().push(manager);
                },
            )
            .expect("ctm global"),
        );
    }
    (globals, managers)
}

/// A fake compositor that offers the CTM manager at version 2 (what
/// HyperWM offers) or, with `false`, not at all.
fn start(with_manager: bool) -> Fake<Managers> {
    start_at(with_manager.then_some(2))
}

fn start_at(version: Option<u32>) -> Fake<Managers> {
    Fake::start("control_ctm", move |display, log| {
        setup(display, log, version)
    })
}

fn output(fake: &Fake<Managers>) -> hypertk_wayland_client::Sp<CcWlOutput> {
    CcWlOutput::new(
        fake.globals
            .bind(&WL_OUTPUT_INTERFACE, 1..=4)
            .expect("bind wl_output"),
    )
}

#[test]
fn set_then_commit_reach_the_compositor_in_order() {
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");

    control
        .set(&output_proxy, Ctm::diagonal(0.5, 1.0, 2.0))
        .expect("set");
    control.commit();
    // No roundtrip of ours: both requests were flushed.
    assert!(
        fake.log.wait_for_prefix(WAIT, "commit"),
        "{:?}",
        fake.log.lines()
    );
    assert_eq!(
        fake.log.lines(),
        vec![
            "ctm.bound version=2".to_owned(),
            format!(
                "set_ctm output={} m=128,0,0,0,256,0,0,0,512",
                output_proxy.id()
            ),
            "commit".to_owned()
        ]
    );
    assert_eq!(fake.log.count("output.release"), 0);
}

#[test]
fn components_are_fixed_point_rounded_to_nearest() {
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    // 4000 K: (1, 0.823415, 0.597612) · 256 = (256, 210.79, 152.99).
    control
        .set(&output_proxy, Ctm::from_temperature(4000))
        .expect("set");
    // A matrix with off-diagonal parts: 0.25 is 64, 0.125 is 32, 3.0 is 768.
    control
        .set(
            &output_proxy,
            Ctm([0.5, 0.25, 0.0, 0.125, 1.0, 3.0, 0.0, 0.0, 0.75]),
        )
        .expect("set");
    fake.roundtrip();
    let lines = fake.log.with_prefix("set_ctm");
    let id = output_proxy.id();
    assert_eq!(
        lines[0],
        format!("set_ctm output={id} m=256,0,0,0,211,0,0,0,153")
    );
    assert_eq!(
        lines[1],
        format!("set_ctm output={id} m=128,64,0,32,256,768,0,0,192")
    );
}

#[test]
fn invalid_matrices_are_refused_before_anything_is_sent() {
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");

    let mut off_diagonal = Ctm::IDENTITY;
    off_diagonal.0[3] = -0.1;
    for ctm in [
        Ctm::diagonal(-0.5, 1.0, 1.0),
        Ctm::diagonal(1.0, f64::NAN, 1.0),
        Ctm::diagonal(1.0, 1.0, f64::INFINITY),
        Ctm::diagonal(1.0, 1.0, f64::NEG_INFINITY),
        // Not representable as a wl_fixed_t (24.8).
        Ctm::diagonal(9_000_000.0, 1.0, 1.0),
        off_diagonal,
    ] {
        assert!(
            matches!(control.set(&output_proxy, ctm), Err(Error::Invalid(_))),
            "{ctm:?}"
        );
    }
    // The connection is alive and nothing arrived.
    fake.roundtrip();
    assert_eq!(fake.log.count("set_ctm"), 0);
    // The largest component the format carries is accepted.
    control
        .set(&output_proxy, Ctm::diagonal(Ctm::MAX_COMPONENT, 0.0, 1.0))
        .expect("the largest component");
    fake.roundtrip();
    assert_eq!(fake.log.count("set_ctm"), 1);
}

#[test]
fn a_proxy_that_is_no_output_is_refused() {
    let fake = start(true);
    let seat = CcWlSeat::new(fake.globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    assert!(matches!(
        control.set(&seat.proxy().expect("seat proxy"), Ctm::IDENTITY),
        Err(Error::Invalid(_))
    ));
    fake.roundtrip();
    assert_eq!(fake.log.count("set_ctm"), 0);
}

#[test]
fn reset_stores_the_identity() {
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    control.reset(&output_proxy);
    control.commit();
    assert!(fake.log.wait_for_prefix(WAIT, "commit"));
    assert_eq!(
        fake.log.with_prefix("set_ctm"),
        vec![format!(
            "set_ctm output={} m=256,0,0,0,256,0,0,0,256",
            output_proxy.id()
        )]
    );
}

#[test]
fn the_last_clone_dropped_destroys_the_manager() {
    let fake = start(true);
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    let clone = control.clone();
    fake.roundtrip();
    drop(control);
    fake.roundtrip();
    assert_eq!(fake.log.count("ctm.destroy"), 0, "a clone is still alive");
    clone.commit();
    drop(clone);
    assert!(
        fake.log.wait_for_prefix(WAIT, "ctm.destroy"),
        "{:?}",
        fake.log.lines()
    );
    assert_eq!(
        fake.log.lines().last().map(String::as_str),
        Some("ctm.destroy")
    );
}

#[test]
fn a_missing_manager_is_a_bind_error() {
    let fake = start(false);
    let error = CtmControl::new(&fake.conn, &fake.globals).expect_err("no manager");
    assert!(
        matches!(
            error,
            Error::Bind(BindError::Missing("hyperwm_ctm_control_manager_v1"))
        ),
        "{error}"
    );
}

#[test]
fn the_output_wrapper_is_never_asked_to_send_a_destructor() {
    // The wl_output wrapper that names the output in `set_ctm_for_output` is
    // marked destroyed after the request: dropping it must not try to send
    // `release` on a wrapper, which libwayland's port logs as "destructor
    // request on the wrapper".
    use std::sync::{Arc, Mutex};
    static MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    hypertk_wayland_client::log_set_handler_client(Some(Arc::new(|message: &str| {
        MESSAGES.lock().unwrap().push(message.to_owned());
    })));
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    for _ in 0..3 {
        control
            .set(&output_proxy, Ctm::diagonal(0.5, 1.0, 2.0))
            .expect("set");
    }
    control.reset(&output_proxy);
    control.commit();
    assert!(
        fake.log.wait_for_prefix(WAIT, "commit"),
        "{:?}",
        fake.log.lines()
    );
    hypertk_wayland_client::log_set_handler_client(None);
    let messages = MESSAGES.lock().unwrap().clone();
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("destructor request on the wrapper")),
        "{messages:?}"
    );
    assert_eq!(fake.log.count("set_ctm"), 4);
    assert_eq!(fake.log.count("output.release"), 0);
}

#[test]
fn a_version_1_global_is_bound_at_version_1() {
    let fake = start_at(Some(1));
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    control.set(&output_proxy, Ctm::IDENTITY).expect("set");
    control.commit();
    assert!(fake.log.wait_for_prefix(WAIT, "commit"));
    assert_eq!(fake.log.with_prefix("ctm.bound"), ["ctm.bound version=1"]);
}

#[test]
fn a_blocked_manager_is_destroyed_and_answers_gone() {
    let fake = start(true);
    let output = output(&fake);
    let output_proxy = output.proxy().expect("output proxy");
    let control = CtmControl::new(&fake.conn, &fake.globals).expect("control");
    fake.roundtrip();
    assert_eq!(fake.log.with_prefix("ctm.bound"), ["ctm.bound version=2"]);
    // Before `blocked` the manager works.
    control.set(&output_proxy, Ctm::IDENTITY).expect("set");

    fake.run(|managers| managers.borrow()[0].post_event(BLOCKED, vec![]));
    // The handler destroys the manager, as the protocol asks of the client.
    assert!(
        fake.dispatch_until(WAIT, || fake.log.count("ctm.destroy") == 1),
        "{:?}",
        fake.log.lines()
    );
    assert!(matches!(
        control.set(&output_proxy, Ctm::diagonal(0.5, 1.0, 1.0)),
        Err(Error::Gone)
    ));
    // Neither the matrix nor a commit reaches the compositor any more.
    control.commit();
    fake.roundtrip();
    assert_eq!(fake.log.count("set_ctm"), 1, "{:?}", fake.log.lines());
    assert_eq!(fake.log.count("commit"), 0, "{:?}", fake.log.lines());
    // A refused argument is still reported as such, and `reset` stays quiet.
    assert!(matches!(
        control.set(&output_proxy, Ctm::diagonal(-1.0, 1.0, 1.0)),
        Err(Error::Invalid(_))
    ));
    control.reset(&output_proxy);
    // Dropping the handle sends no second destroy.
    drop(control);
    fake.roundtrip();
    assert_eq!(fake.log.count("ctm.destroy"), 1);
}
