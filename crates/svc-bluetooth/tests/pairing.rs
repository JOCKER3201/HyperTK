//! HyperTK, no upstream counterpart: `PairingAgent` against a fake
//! bluetoothd on a private bus (`support/fake_bluez.rs`).
//!
//! Expected values come from BlueZ 5.88's `doc/org.bluez.Agent.rst` (method
//! signatures, the zero-padded passkeys, "empty reply", error names, `Cancel`
//! and `Release`) and `doc/org.bluez.AgentManager.rst` (`RegisterAgent`,
//! `UnregisterAgent`, `RequestDefaultAgent`, the capability strings), and
//! from `docs/api/hypertk-svc-bluetooth.md` sections 5 and 6. Every wait is
//! bounded.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::ObjectPath;
use hypertk_dbus::{Bus, Secret};
use hypertk_svc_bluetooth::agent::{DEFAULT_AGENT_PATH, ERROR_CANCELED, ERROR_REJECTED};
use hypertk_svc_bluetooth::{
    AgentCapability, AgentEvent, AgentOptions, Error, PairingAgent, PairingKind, PairingRequest,
};

use support::fake_bluez::{DEV1, DEV2, FakeBluez, call_from};
use support::{record, run, until};

type Reply = Result<zbus::Message, zbus::Error>;

/// What the prompt saw: requests in arrival order.
#[derive(Clone, Default)]
struct Prompts {
    requests: Rc<RefCell<Vec<PairingRequest>>>,
}

impl Prompts {
    fn callback(&self) -> impl FnMut(PairingRequest) + 'static {
        let requests = self.requests.clone();
        move |request| requests.borrow_mut().push(request)
    }

    fn count(&self) -> usize {
        self.requests.borrow().len()
    }

    /// Takes the oldest request not taken yet.
    fn take(&self) -> PairingRequest {
        self.requests.borrow_mut().remove(0)
    }
}

/// Waits for the reply of a call made on a worker thread.
async fn wait_reply(receiver: &Receiver<Reply>) -> Reply {
    loop {
        if let Ok(reply) = receiver.try_recv() {
            return reply;
        }
        sleep(Duration::from_millis(5)).await;
    }
}

fn error_name(reply: &Reply) -> String {
    match reply {
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        other => panic!("expected an error reply, got {other:?}"),
    }
}

fn device(path: &'static str) -> (ObjectPath<'static>,) {
    (ObjectPath::try_from(path).unwrap(),)
}

struct Setup {
    bus: PrivateBus,
    fake: FakeBluez,
}

fn setup(tag: &str) -> Option<Setup> {
    let bus = PrivateBus::start(tag)?;
    let fake = FakeBluez::start(&bus);
    Some(Setup { bus, fake })
}

/// An agent with default options and its prompts.
async fn agent(setup: &Setup) -> (Bus, PairingAgent, Prompts) {
    let system = setup.bus.connect().await.unwrap();
    let prompts = Prompts::default();
    let agent = PairingAgent::register(&system, AgentOptions::default(), prompts.callback())
        .await
        .unwrap();
    until(|| agent.is_registered()).await;
    (system, agent, prompts)
}

#[test]
fn registers_as_default_agent_and_unregisters_on_drop() {
    let Some(setup) = setup("pgreg") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let me = system.unique_name().unwrap();
        let prompts = Prompts::default();
        let agent = PairingAgent::register(&system, AgentOptions::default(), prompts.callback())
            .await
            .unwrap();
        let (events, callback) = record::<AgentEvent>();
        let _subscription = agent.subscribe(callback);
        until(|| agent.is_registered()).await;
        assert_eq!(
            events.borrow().as_slice(),
            [AgentEvent::Registered(setup.fake.unique_name())]
        );
        let calls = setup.fake.calls();
        let texts: Vec<&str> = calls.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "RegisterAgent /org/hypertk/bluetooth/agent KeyboardDisplay",
                "RequestDefaultAgent /org/hypertk/bluetooth/agent",
            ]
        );
        assert!(calls.iter().all(|c| c.sender == me));
        assert_eq!(DEFAULT_AGENT_PATH, "/org/hypertk/bluetooth/agent");

        drop(agent);
        until(|| {
            setup
                .fake
                .has_call("UnregisterAgent /org/hypertk/bluetooth/agent")
        })
        .await;
    });
}

#[test]
fn options_choose_the_capability_and_skip_the_default() {
    let Some(setup) = setup("pgopt") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let options = AgentOptions {
            path: String::from("/org/example/agent"),
            capability: AgentCapability::DisplayYesNo,
            request_default: false,
        };
        let agent = PairingAgent::register(&system, options, |_| {})
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        assert_eq!(
            setup.fake.call_texts(),
            ["RegisterAgent /org/example/agent DisplayYesNo"]
        );
        // The same path twice on one connection is an error.
        let again = PairingAgent::register(
            &system,
            AgentOptions {
                path: String::from("/org/example/agent"),
                ..AgentOptions::default()
            },
            |_| {},
        )
        .await;
        assert!(matches!(again, Err(Error::Dbus(_))), "{:?}", again.err());
    });
}

#[test]
fn a_failed_registration_is_an_event() {
    let Some(setup) = setup("pgfail") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        setup
            .fake
            .fail_next("RegisterAgent", "org.bluez.Error.AlreadyExists");
        let system = setup.bus.connect().await.unwrap();
        let agent = PairingAgent::register(&system, AgentOptions::default(), |_| {})
            .await
            .unwrap();
        let (events, callback) = record::<AgentEvent>();
        let _subscription = agent.subscribe(callback);
        until(|| !events.borrow().is_empty()).await;
        assert!(matches!(
            events.borrow().as_slice(),
            [AgentEvent::RegistrationFailed(text)] if text.contains("AlreadyExists")
        ));
        assert!(!agent.is_registered());
    });
}

#[test]
fn registers_when_bluetoothd_appears_later() {
    let Some(bus) = PrivateBus::start("pglate") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = bus.connect().await.unwrap();
        let agent = PairingAgent::register(&system, AgentOptions::default(), |_| {})
            .await
            .unwrap();
        let (events, callback) = record::<AgentEvent>();
        let _subscription = agent.subscribe(callback);
        assert!(!agent.is_registered());
        let fake = FakeBluez::start(&bus);
        until(|| agent.is_registered()).await;
        assert_eq!(
            events.borrow().as_slice(),
            [AgentEvent::Registered(fake.unique_name())]
        );
    });
}

#[test]
fn a_pin_code_is_checked_and_replied() {
    let Some(setup) = setup("pgpin") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let call = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        assert_eq!(request.device(), DEV2);
        assert_eq!(request.kind(), &PairingKind::RequestPinCode);
        assert_eq!(request.kind().passkey_text(), None);

        // An empty PIN and a 17-character one give the request back.
        let (request, error) = request.reply_pin_code(Secret::empty()).unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        let (request, error) = request
            .reply_pin_code(Secret::copy_from("12345678901234567"))
            .unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        // A passkey is not a PIN.
        let (request, error) = request.reply_passkey(1).unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        // 16 characters is the limit.
        request
            .reply_pin_code(Secret::copy_from("1234567890123456"))
            .map_err(|(_, e)| e)
            .unwrap();
        let reply = wait_reply(&call).await.unwrap();
        assert_eq!(
            reply.body().deserialize::<String>().unwrap(),
            "1234567890123456"
        );

        // `accept` on a PIN request is a rejection.
        let call = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        prompts.take().accept();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_REJECTED);
    });
}

#[test]
fn a_passkey_is_checked_and_replied() {
    let Some(setup) = setup("pgkey") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let call = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPasskey", device(DEV2));
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        assert_eq!(request.kind(), &PairingKind::RequestPasskey);
        let (request, error) = request.reply_passkey(1_000_000).unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        let (request, error) = request
            .reply_pin_code(Secret::copy_from("1234"))
            .unwrap_err();
        assert!(matches!(error, Error::InvalidArgument(_)));
        request.reply_passkey(123_456).map_err(|(_, e)| e).unwrap();
        let reply = wait_reply(&call).await.unwrap();
        assert_eq!(reply.body().deserialize::<u32>().unwrap(), 123_456);
    });
}

#[test]
fn confirmation_and_authorization_questions() {
    let Some(setup) = setup("pgconf") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();

        // RequestConfirmation(device, 4321): accept -> an empty reply.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestConfirmation",
            (ObjectPath::try_from(DEV2).unwrap(), 4321u32),
        );
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        assert_eq!(
            request.kind(),
            &PairingKind::RequestConfirmation { passkey: 4321 }
        );
        assert_eq!(request.kind().passkey_text().as_deref(), Some("004321"));
        request.accept();
        let reply = wait_reply(&call).await.unwrap();
        assert!(reply.body().signature().to_string().is_empty());

        // reject -> org.bluez.Error.Rejected.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestConfirmation",
            (ObjectPath::try_from(DEV2).unwrap(), 1u32),
        );
        until(|| prompts.count() == 1).await;
        prompts.take().reject();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_REJECTED);

        // cancel (the dialog was dismissed) -> org.bluez.Error.Canceled.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestConfirmation",
            (ObjectPath::try_from(DEV2).unwrap(), 1u32),
        );
        until(|| prompts.count() == 1).await;
        prompts.take().cancel();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELED);

        // RequestAuthorization: a dropped request is a cancellation.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestAuthorization",
            device(DEV2),
        );
        until(|| prompts.count() == 1).await;
        assert_eq!(prompts.take().kind(), &PairingKind::RequestAuthorization);
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELED);

        // AuthorizeService(device, uuid): accept.
        let uuid = "0000110b-0000-1000-8000-00805f9b34fb";
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "AuthorizeService",
            (ObjectPath::try_from(DEV1).unwrap(), uuid),
        );
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        assert_eq!(request.device(), DEV1);
        assert_eq!(
            request.kind(),
            &PairingKind::AuthorizeService {
                uuid: uuid.to_owned()
            }
        );
        request.accept();
        wait_reply(&call).await.unwrap();
    });
}

#[test]
fn display_requests_are_answered_at_once_and_stay_until_cancel() {
    let Some(setup) = setup("pgdisp") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();

        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "DisplayPasskey",
            (ObjectPath::try_from(DEV2).unwrap(), 7u32, 3u16),
        );
        // The call is answered although the request is still held here.
        wait_reply(&call).await.unwrap();
        until(|| prompts.count() == 1).await;
        let request = prompts.requests.borrow_mut().remove(0);
        assert_eq!(
            request.kind(),
            &PairingKind::DisplayPasskey {
                passkey: 7,
                entered: 3
            }
        );
        assert_eq!(request.kind().passkey_text().as_deref(), Some("000007"));
        assert!(!request.is_canceled());
        let canceled = Rc::new(RefCell::new(0));
        let count = canceled.clone();
        request.on_cancel(move || *count.borrow_mut() += 1);

        let reply = wait_reply(&setup.fake.call_agent(&me, DEFAULT_AGENT_PATH, "Cancel", ()))
            .await
            .unwrap();
        assert!(reply.body().signature().to_string().is_empty());
        until(|| *canceled.borrow() == 1).await;
        assert!(request.is_canceled());
        // A callback registered after the cancellation runs at once.
        let late = Rc::new(RefCell::new(false));
        let flag = late.clone();
        request.on_cancel(move || *flag.borrow_mut() = true);
        assert!(*late.borrow());

        // DisplayPinCode.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "DisplayPinCode",
            (ObjectPath::try_from(DEV2).unwrap(), "123456"),
        );
        wait_reply(&call).await.unwrap();
        until(|| prompts.count() == 1).await;
        assert_eq!(
            prompts.take().kind(),
            &PairingKind::DisplayPinCode {
                pincode: String::from("123456")
            }
        );
    });
}

#[test]
fn a_newer_request_reaches_the_prompt_before_the_older_is_cancelled() {
    let Some(setup) = setup("pgnew") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let me = system.unique_name().unwrap();
        // One log for prompts and cancellations, in order.
        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        let requests: Rc<RefCell<Vec<PairingRequest>>> = Rc::default();
        let (sink, held) = (log.clone(), requests.clone());
        let agent = PairingAgent::register(&system, AgentOptions::default(), move |request| {
            if let PairingKind::DisplayPasskey { entered, .. } = request.kind() {
                sink.borrow_mut().push(format!("prompt entered {entered}"));
                let entered = *entered;
                let sink = sink.clone();
                request
                    .on_cancel(move || sink.borrow_mut().push(format!("cancel entered {entered}")));
            } else {
                sink.borrow_mut().push(String::from("prompt other"));
            }
            held.borrow_mut().push(request);
        })
        .await
        .unwrap();
        until(|| agent.is_registered()).await;

        for entered in [3u16, 4] {
            let call = setup.fake.call_agent(
                &me,
                DEFAULT_AGENT_PATH,
                "DisplayPasskey",
                (ObjectPath::try_from(DEV2).unwrap(), 7u32, entered),
            );
            wait_reply(&call).await.unwrap();
        }
        until(|| log.borrow().len() == 3).await;
        assert_eq!(
            log.borrow().as_slice(),
            ["prompt entered 3", "prompt entered 4", "cancel entered 3"]
        );
        assert!(requests.borrow()[0].is_canceled());
        assert!(!requests.borrow()[1].is_canceled());
    });
}

#[test]
fn a_newer_request_cancels_a_pending_one() {
    let Some(setup) = setup("pgrep") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let first = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        let old = prompts.take();
        let canceled = Rc::new(RefCell::new(false));
        let flag = canceled.clone();
        old.on_cancel(move || *flag.borrow_mut() = true);
        let second = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPasskey", device(DEV2));
        until(|| prompts.count() == 1).await;
        assert_eq!(error_name(&wait_reply(&first).await), ERROR_CANCELED);
        assert!(*canceled.borrow());
        // The old request's answer is ignored (no panic, no reply).
        assert!(old.reply_pin_code(Secret::copy_from("1234")).is_ok());
        prompts.take().reply_passkey(5).map_err(|(_, e)| e).unwrap();
        assert_eq!(
            wait_reply(&second)
                .await
                .unwrap()
                .body()
                .deserialize::<u32>()
                .unwrap(),
            5
        );
    });
}

#[test]
fn cancel_ends_the_pending_request() {
    let Some(setup) = setup("pgcncl") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let call = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        let canceled = Rc::new(RefCell::new(false));
        let flag = canceled.clone();
        request.on_cancel(move || *flag.borrow_mut() = true);
        // Cancel() is answered while the request is pending (the interface
        // does not serialize its calls).
        wait_reply(&setup.fake.call_agent(&me, DEFAULT_AGENT_PATH, "Cancel", ()))
            .await
            .unwrap();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELED);
        assert!(*canceled.borrow());
        assert!(request.is_canceled());
        // A later answer is ignored.
        assert!(request.reply_pin_code(Secret::copy_from("1234")).is_ok());
    });
}

#[test]
fn release_unregisters_and_nothing_follows_until_a_new_owner() {
    let Some(setup) = setup("pgrel") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, _prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let (events, callback) = record::<AgentEvent>();
        let _subscription = agent.subscribe(callback);
        wait_reply(
            &setup
                .fake
                .call_agent(&me, DEFAULT_AGENT_PATH, "Release", ()),
        )
        .await
        .unwrap();
        until(|| !agent.is_registered()).await;
        assert_eq!(events.borrow().as_slice(), [AgentEvent::Unregistered]);
        sleep(Duration::from_millis(100)).await;
        assert_eq!(setup.fake.count_calls("RegisterAgent"), 1);
    });
}

#[test]
fn calls_from_other_connections_are_refused() {
    let Some(setup) = setup("pgdeny") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let stranger = setup.bus.blocking_connection().unwrap();
        for method in ["RequestPinCode", "RequestPasskey", "RequestAuthorization"] {
            let reply = wait_reply(&call_from(
                &stranger,
                &me,
                DEFAULT_AGENT_PATH,
                method,
                device(DEV2),
            ))
            .await;
            assert_eq!(
                error_name(&reply),
                "org.freedesktop.DBus.Error.AccessDenied"
            );
        }
        for method in ["Cancel", "Release"] {
            let reply =
                wait_reply(&call_from(&stranger, &me, DEFAULT_AGENT_PATH, method, ())).await;
            assert_eq!(
                error_name(&reply),
                "org.freedesktop.DBus.Error.AccessDenied"
            );
        }
        let reply = wait_reply(&call_from(
            &stranger,
            &me,
            DEFAULT_AGENT_PATH,
            "DisplayPasskey",
            (ObjectPath::try_from(DEV2).unwrap(), 1u32, 0u16),
        ))
        .await;
        assert_eq!(
            error_name(&reply),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        sleep(Duration::from_millis(50)).await;
        assert_eq!(prompts.count(), 0);
        // The real bluetoothd is still served.
        let call = setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestAuthorization",
            device(DEV2),
        );
        until(|| prompts.count() == 1).await;
        prompts.take().accept();
        wait_reply(&call).await.unwrap();
    });
}

#[test]
fn registers_again_with_a_new_bluetoothd() {
    let Some(setup) = setup("pgown") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let (events, callback) = record::<AgentEvent>();
        let _subscription = agent.subscribe(callback);
        let old_owner = setup.fake.unique_name();
        let pending =
            setup
                .fake
                .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        let request = prompts.take();

        setup.fake.release_name();
        until(|| !agent.is_registered()).await;
        // The question of the old bluetoothd is over.
        assert!(request.is_canceled());
        assert_eq!(error_name(&wait_reply(&pending).await), ERROR_CANCELED);

        let second = FakeBluez::start(&setup.bus);
        until(|| agent.is_registered()).await;
        assert_eq!(
            events.borrow().as_slice(),
            [
                AgentEvent::Unregistered,
                AgentEvent::Registered(second.unique_name()),
            ]
        );
        assert_ne!(second.unique_name(), old_owner);
        assert_eq!(
            second.call_texts(),
            [
                "RegisterAgent /org/hypertk/bluetooth/agent KeyboardDisplay",
                "RequestDefaultAgent /org/hypertk/bluetooth/agent",
            ]
        );
        // The old owner is a stranger now, the new one is served.
        let reply = wait_reply(&setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestAuthorization",
            device(DEV2),
        ))
        .await;
        assert_eq!(
            error_name(&reply),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        let call = second.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestAuthorization",
            device(DEV2),
        );
        until(|| prompts.count() == 1).await;
        prompts.take().accept();
        wait_reply(&call).await.unwrap();
    });
}

#[test]
fn dropping_the_agent_cancels_what_is_pending() {
    let Some(setup) = setup("pgdrop") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts) = agent(&setup).await;
        let me = system.unique_name().unwrap();
        let call = setup
            .fake
            .call_agent(&me, DEFAULT_AGENT_PATH, "RequestPinCode", device(DEV2));
        until(|| prompts.count() == 1).await;
        let request = prompts.take();
        drop(agent);
        assert!(request.is_canceled());
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELED);
        until(|| {
            setup
                .fake
                .has_call("UnregisterAgent /org/hypertk/bluetooth/agent")
        })
        .await;
        // The interface is gone with it.
        let reply = wait_reply(&setup.fake.call_agent(
            &me,
            DEFAULT_AGENT_PATH,
            "RequestAuthorization",
            device(DEV2),
        ))
        .await;
        assert!(reply.is_err());
    });
}
