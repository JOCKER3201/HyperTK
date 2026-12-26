// HyperTK integration test, no upstream counterpart.
//
// Gamma control against a fake compositor (HyperWM's server core on a
// thread). Expected values come from wlr-gamma-control-unstable-v1: the
// request opcodes, `gamma_size`/`failed`, and a `set_gamma` file of exactly
// `3 · size` native-endian `u16`s (the fake reads it from offset 0 and
// checks its seals).

mod control_support;

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::Read;
use std::rc::Rc;
use std::time::Duration;

use control_support::{Fake, Log};
use hypertk_protocols::BindError;
use hypertk_protocols::wayland::{CcWlOutput, CcWlSeat, WL_OUTPUT_INTERFACE, WL_SEAT_INTERFACE};
use hypertk_protocols::wlr_gamma_control_unstable_v1::{
    ZWLR_GAMMA_CONTROL_MANAGER_V1_INTERFACE, ZWLR_GAMMA_CONTROL_V1_INTERFACE,
};
use hypertk_svc_wayland::{Error, GammaManager, GammaRamp, GammaState};
use hypertk_wayland_client::RawArgument;
use hyperwm_wayland_server::{Display, Global, Resource};

const WAIT: Duration = Duration::from_secs(5);

/// `zwlr_gamma_control_v1` events.
const GAMMA_SIZE: u16 = 0;
const FAILED: u16 = 1;

/// The seals a ramp file must carry: shrink, grow and write.
const SEAL_SHRINK: u32 = 0x2;
const SEAL_GROW: u32 = 0x4;
const SEAL_WRITE: u32 = 0x8;

#[derive(Default)]
struct State {
    controls: RefCell<Vec<Resource>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("hex"))
        .collect()
}

fn setup(display: &Display, log: &Log, with_manager: bool) -> (Vec<Global>, Rc<State>) {
    let state = Rc::new(State::default());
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
                    // release
                    if opcode == 0 {
                        log.push(format!("output.release id={}", resource.id()));
                        resource.destroy();
                    }
                });
            },
        )
        .expect("output global"),
    );
    if with_manager {
        let manager_log = log.clone();
        let manager_state = state.clone();
        globals.push(
            Global::create(
                display,
                &ZWLR_GAMMA_CONTROL_MANAGER_V1_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &ZWLR_GAMMA_CONTROL_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("manager");
                    let log = manager_log.clone();
                    let state = manager_state.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        // get_gamma_control(new_id, output)
                        0 => {
                            let id = args.new_id();
                            let output = args.object().expect("output");
                            log.push(format!("get_gamma_control output={}", output.id()));
                            let client = resource.client().expect("client");
                            let control = Resource::create(
                                &client,
                                &ZWLR_GAMMA_CONTROL_V1_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("control");
                            let log = log.clone();
                            control.set_dispatcher(
                                move |resource, opcode, mut args| match opcode {
                                    // set_gamma(fd)
                                    0 => {
                                        let fd = args.fd();
                                        let seals = rustix::fs::fcntl_get_seals(&fd)
                                            .map(|seals| seals.bits())
                                            .unwrap_or(0);
                                        let mut file = std::fs::File::from(fd);
                                        let mut bytes = Vec::new();
                                        file.read_to_end(&mut bytes).expect("read the ramp file");
                                        log.push(format!(
                                            "set_gamma seals={seals} bytes={}",
                                            hex(&bytes)
                                        ));
                                    }
                                    // destroy
                                    1 => {
                                        log.push(format!("gamma.destroy id={}", resource.id()));
                                        resource.destroy();
                                    }
                                    _ => {}
                                },
                            );
                            state.controls.borrow_mut().push(control);
                        }
                        1 => {
                            log.push("gamma_manager.destroy");
                            resource.destroy();
                        }
                        _ => {}
                    });
                },
            )
            .expect("gamma global"),
        );
    }
    (globals, state)
}

fn start(with_manager: bool) -> Fake<Rc<State>> {
    Fake::start("control_gamma", move |display, log| {
        setup(display, log, with_manager)
    })
}

fn output(fake: &Fake<Rc<State>>) -> hypertk_wayland_client::Sp<CcWlOutput> {
    CcWlOutput::new(
        fake.globals
            .bind(&WL_OUTPUT_INTERFACE, 1..=4)
            .expect("bind wl_output"),
    )
}

/// Sends `gamma_size(size)` on the `index`th control and waits for it.
fn send_size(fake: &Fake<Rc<State>>, index: usize, size: u32) {
    fake.run(move |state| {
        state.controls.borrow()[index].post_event(GAMMA_SIZE, vec![RawArgument::Uint(size)]);
    });
}

#[test]
fn a_control_becomes_ready_with_the_size_and_notifies() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let output_proxy = output.proxy().expect("output proxy");
    let control = manager.control(&output_proxy);
    assert_eq!(control.output(), output_proxy);
    assert_eq!(control.state(), GammaState::Pending);
    assert_eq!(control.size(), None);
    fake.roundtrip();
    assert_eq!(
        fake.log.with_prefix("get_gamma_control"),
        vec![format!("get_gamma_control output={}", output_proxy.id())]
    );

    let states = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let states = states.clone();
        control.subscribe(move |state| states.borrow_mut().push(*state))
    };
    send_size(&fake, 0, 4);
    assert!(fake.dispatch_until(WAIT, || control.size().is_some()));
    assert_eq!(control.state(), GammaState::Ready { size: 4 });
    assert_eq!(control.size(), Some(4));
    assert_eq!(*states.borrow(), [GammaState::Ready { size: 4 }]);
    assert_eq!(
        fake.log.count("output.release"),
        0,
        "the output of the screens is never released"
    );
}

#[test]
fn set_sends_a_sealed_file_with_exactly_the_ramp() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    send_size(&fake, 0, 4);
    assert!(fake.dispatch_until(WAIT, || control.size().is_some()));

    let ramp = GammaRamp::from_temperature(4, 4000, 1.0);
    control.set(&ramp).expect("set");
    // No roundtrip of ours: `set` flushed the request.
    assert!(
        fake.log.wait_for_prefix(WAIT, "set_gamma"),
        "{:?}",
        fake.log.lines()
    );
    let line = fake.log.with_prefix("set_gamma").remove(0);
    let (seals, bytes) = line
        .strip_prefix("set_gamma seals=")
        .and_then(|rest| rest.split_once(" bytes="))
        .expect("log line");
    let seals: u32 = seals.parse().expect("seals");
    assert_eq!(
        seals & (SEAL_SHRINK | SEAL_GROW | SEAL_WRITE),
        SEAL_SHRINK | SEAL_GROW | SEAL_WRITE,
        "seals {seals:#x}"
    );
    let bytes = unhex(bytes);
    assert_eq!(bytes.len(), 24, "3 channels of 4 entries of 2 bytes");
    assert_eq!(bytes, ramp.to_bytes());
    // The published values of the contract, read back from the file.
    let values: Vec<u16> = bytes
        .chunks(2)
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(&values[..4], &[0, 21845, 43690, 65535]);
    assert_eq!(&values[4..8], &[0, 17987, 35974, 53962]);
    assert_eq!(&values[8..], &[0, 13054, 26109, 39164]);

    // A second set replaces the first.
    control.set(&GammaRamp::identity(4)).expect("second set");
    assert!(fake.log.wait_for(WAIT, |lines| {
        lines
            .iter()
            .filter(|line| line.starts_with("set_gamma"))
            .count()
            == 2
    }));
}

#[test]
fn a_ramp_of_the_wrong_size_is_refused_and_nothing_is_sent() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    send_size(&fake, 0, 4);
    assert!(fake.dispatch_until(WAIT, || control.size().is_some()));

    assert!(matches!(
        control.set(&GammaRamp::identity(5)),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        control.set(&GammaRamp::identity(0)),
        Err(Error::Invalid(_))
    ));
    // Channels of different lengths are wrong as well.
    let mut ragged = GammaRamp::identity(4);
    ragged.blue.pop();
    assert!(matches!(control.set(&ragged), Err(Error::Invalid(_))));
    fake.roundtrip();
    assert_eq!(fake.log.count("set_gamma"), 0);
    // The control still works afterwards.
    control.set(&GammaRamp::identity(4)).expect("valid ramp");
    assert!(fake.log.wait_for_prefix(WAIT, "set_gamma"));
}

#[test]
fn set_before_the_size_is_known_fails_without_sending() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    assert!(matches!(
        control.set(&GammaRamp::identity(4)),
        Err(Error::Failed(_))
    ));
    fake.roundtrip();
    assert_eq!(fake.log.count("set_gamma"), 0);
}

#[test]
fn failed_ends_the_control_and_set_fails() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    let states = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let states = states.clone();
        control.subscribe(move |state| states.borrow_mut().push(*state))
    };
    fake.run(|state| state.controls.borrow()[0].post_event(FAILED, vec![]));
    assert!(fake.dispatch_until(WAIT, || control.state() == GammaState::Failed));
    assert_eq!(*states.borrow(), [GammaState::Failed]);
    assert_eq!(control.size(), None);
    assert!(matches!(
        control.set(&GammaRamp::identity(4)),
        Err(Error::Failed(_))
    ));
    // The protocol wants the failed object destroyed.
    assert!(
        fake.log.wait_for_prefix(WAIT, "gamma.destroy"),
        "{:?}",
        fake.log.lines()
    );
    fake.roundtrip();
    assert_eq!(fake.log.count("set_gamma"), 0);
}

#[test]
fn dropping_the_control_sends_destroy() {
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    assert_eq!(fake.log.count("gamma.destroy"), 0);
    drop(control);
    assert!(
        fake.log.wait_for_prefix(WAIT, "gamma.destroy"),
        "{:?}",
        fake.log.lines()
    );
    assert_eq!(fake.log.count("output.release"), 0);
}

#[test]
fn a_proxy_that_is_no_output_gives_a_failed_control() {
    let fake = start(true);
    let seat = CcWlSeat::new(fake.globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&seat.proxy().expect("seat proxy"));
    assert_eq!(control.state(), GammaState::Failed);
    fake.roundtrip();
    assert_eq!(fake.log.count("get_gamma_control"), 0);
    assert!(matches!(
        control.set(&GammaRamp::identity(4)),
        Err(Error::Failed(_))
    ));
}

#[test]
fn two_controls_for_two_outputs_are_independent() {
    let fake = start(true);
    let first_output = output(&fake);
    let second_output = CcWlOutput::new(
        fake.globals
            .bind(&WL_OUTPUT_INTERFACE, 1..=4)
            .expect("second wl_output"),
    );
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let first = manager.control(&first_output.proxy().expect("first proxy"));
    let second = manager.control(&second_output.proxy().expect("second proxy"));
    fake.roundtrip();
    assert_eq!(fake.log.count("get_gamma_control"), 2);
    send_size(&fake, 1, 8);
    assert!(fake.dispatch_until(WAIT, || second.size().is_some()));
    assert_eq!(first.state(), GammaState::Pending);
    assert_eq!(second.size(), Some(8));
    second
        .set(&GammaRamp::from_temperature(8, 3000, 1.0))
        .expect("set");
    assert!(fake.log.wait_for_prefix(WAIT, "set_gamma"));
    // Dropping one control leaves the other.
    drop(first);
    assert!(fake.log.wait_for_prefix(WAIT, "gamma.destroy"));
    assert_eq!(second.size(), Some(8));
}

#[test]
fn a_missing_manager_is_a_bind_error() {
    let fake = start(false);
    let error = GammaManager::new(&fake.conn, &fake.globals).expect_err("no manager");
    assert!(
        matches!(
            error,
            Error::Bind(BindError::Missing("zwlr_gamma_control_manager_v1"))
        ),
        "{error}"
    );
}

#[test]
fn the_output_wrapper_is_never_asked_to_send_a_destructor() {
    // The wl_output wrapper that names the output in `get_gamma_control` is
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
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    send_size(&fake, 0, 4);
    assert!(fake.dispatch_until(WAIT, || control.size().is_some()));
    drop(control);
    fake.roundtrip();
    hypertk_wayland_client::log_set_handler_client(None);
    let messages = MESSAGES.lock().unwrap().clone();
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("destructor request on the wrapper")),
        "{messages:?}"
    );
    assert_eq!(fake.log.count("output.release"), 0);
}

#[test]
fn a_gamma_size_above_the_bound_is_refused() {
    use hypertk_svc_wayland::gamma::MAX_GAMMA_SIZE;
    // The largest size taken works.
    let fake = start(true);
    let output = output(&fake);
    let manager = GammaManager::new(&fake.conn, &fake.globals).expect("manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    send_size(&fake, 0, MAX_GAMMA_SIZE);
    assert!(fake.dispatch_until(WAIT, || control.size().is_some()));
    assert_eq!(control.size(), Some(1 << 20));

    // One more: the control fails at once (it is destroyed) and set names
    // the size, without generating or sending anything.
    let other = manager.control(&output.proxy().expect("output proxy"));
    fake.roundtrip();
    let states = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let states = states.clone();
        other.subscribe(move |state| states.borrow_mut().push(*state))
    };
    send_size(&fake, 1, MAX_GAMMA_SIZE + 1);
    assert!(fake.dispatch_until(WAIT, || other.state() == GammaState::Failed));
    assert_eq!(*states.borrow(), [GammaState::Failed]);
    assert_eq!(other.size(), None);
    assert!(
        fake.log.wait_for_prefix(WAIT, "gamma.destroy"),
        "{:?}",
        fake.log.lines()
    );
    match other.set(&GammaRamp::identity(4)) {
        Err(Error::Invalid(message)) => {
            assert!(message.contains("1048577"), "{message}")
        }
        result => panic!("{result:?}"),
    }
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let _probe = {
        let sizes = sizes.clone();
        other.subscribe(move |state| sizes.borrow_mut().push(*state))
    };
    fake.roundtrip();
    assert!(
        sizes.borrow().is_empty(),
        "the refused control stays failed"
    );
    assert_eq!(fake.log.count("set_gamma"), 0);
}
