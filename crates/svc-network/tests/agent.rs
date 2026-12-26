//! HyperTK, no upstream counterpart: `hypertk-svc-network`'s secret agent
//! against a fake NetworkManager on a private bus.
//!
//! Expected behaviour: the installed `org.freedesktop.NetworkManager.SecretAgent.xml`
//! and `.AgentManager.xml` (methods, signatures), the flag values and error
//! names of NetworkManager's D-Bus API reference (`NMSecretAgentGetSecretsFlags`:
//! ALLOW_INTERACTION 0x1, REQUEST_NEW 0x2; `NMSecretAgentCapabilities`:
//! VPN_HINTS 0x1; errors `org.freedesktop.NetworkManager.SecretAgent.UserCanceled`,
//! `AgentCanceled`, `NoSecrets`), `nm-settings-dbus(5)` (the keys) and the D-Bus
//! Specification (`org.freedesktop.DBus.Error.AccessDenied`). The calls to the
//! agent come from the fake's connection (the owner of NetworkManager's
//! name) or from an unrelated one, on helper threads; every wait is
//! bounded (20 s).

mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::Duration;

use hypertk_core::EventLoop;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{ObjectPath, OwnedValue};
use hypertk_dbus::{Bus, Secret};
use hypertk_svc_network::agent::{AGENT_MANAGER_PATH, SECRET_AGENT_PATH};
use hypertk_svc_network::{
    AgentCapabilities, AgentEvent, ConnectionSettings, GetSecretsFlags, SecretAgent,
    SecretAgentOptions, SecretField, SecretKind, SecretRequest,
};
use support::fake_nm::{self as fake, FakeNm, SettingsMap};
use support::{record, run, settle, until};

const AGENT_INTERFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";
const WIRELESS_SECURITY: &str = "802-11-wireless-security";

struct Env {
    event_loop: EventLoop,
    bus: PrivateBus,
    fake: FakeNm,
    system: Bus,
}

fn setup(tag: &str) -> Option<Env> {
    let event_loop = EventLoop::new().unwrap();
    let bus = PrivateBus::start(tag)?;
    let fake = FakeNm::start(&bus);
    let system = run(&event_loop, bus.connect()).unwrap();
    Some(Env {
        event_loop,
        bus,
        fake,
        system,
    })
}

type Requests = Rc<RefCell<Vec<SecretRequest>>>;

fn options() -> SecretAgentOptions {
    SecretAgentOptions {
        identifier: String::from("org.hypertk.test"),
        capabilities: AgentCapabilities::VPN_HINTS,
    }
}

/// An agent whose prompt keeps every request it gets.
fn start_agent(env: &Env) -> (SecretAgent, Requests) {
    let requests: Requests = Rc::default();
    let sink = requests.clone();
    let agent = run(
        &env.event_loop,
        SecretAgent::register(&env.system, options(), move |request| {
            sink.borrow_mut().push(request)
        }),
    )
    .unwrap();
    (agent, requests)
}

/// How a call to the agent ended: its reply or its error's D-Bus name.
type Answer = Result<SettingsMap, String>;

fn agent_name(env: &Env) -> String {
    env.system.unique_name().unwrap()
}

/// `GetSecrets` from `caller`, on a thread (the call waits for the agent,
/// which lives on the test's loop).
fn get_secrets(
    caller: &zbus::blocking::Connection,
    agent: &str,
    connection: SettingsMap,
    profile: &str,
    setting: &str,
    hints: &[&str],
    flags: u32,
) -> JoinHandle<Answer> {
    let caller = caller.clone();
    let agent = agent.to_owned();
    let profile = profile.to_owned();
    let setting = setting.to_owned();
    let hints: Vec<String> = hints.iter().map(|hint| hint.to_string()).collect();
    std::thread::spawn(move || {
        let result = caller.call_method(
            Some(agent.as_str()),
            SECRET_AGENT_PATH,
            Some(AGENT_INTERFACE),
            "GetSecrets",
            &(
                connection,
                ObjectPath::try_from(profile).unwrap(),
                setting,
                hints,
                flags,
            ),
        );
        match result {
            Ok(reply) => Ok(reply.body().deserialize::<SettingsMap>().unwrap()),
            Err(zbus::Error::MethodError(name, _, _)) => Err(name.to_string()),
            Err(other) => Err(format!("{other}")),
        }
    })
}

fn call_simple(
    caller: &zbus::blocking::Connection,
    agent: &str,
    member: &'static str,
    connection: SettingsMap,
    profile: &str,
) -> JoinHandle<Result<(), String>> {
    let caller = caller.clone();
    let agent = agent.to_owned();
    let profile = profile.to_owned();
    std::thread::spawn(move || {
        match caller.call_method(
            Some(agent.as_str()),
            SECRET_AGENT_PATH,
            Some(AGENT_INTERFACE),
            member,
            &(connection, ObjectPath::try_from(profile).unwrap()),
        ) {
            Ok(_) => Ok(()),
            Err(zbus::Error::MethodError(name, _, _)) => Err(name.to_string()),
            Err(other) => Err(format!("{other}")),
        }
    })
}

/// Waits for the thread (the loop keeps running) and returns its result.
fn finish<T: Send + 'static>(env: &Env, handle: JoinHandle<T>) -> T {
    run(&env.event_loop, until(|| handle.is_finished()));
    handle.join().unwrap()
}

fn first_request(env: &Env, requests: &Requests) -> SecretRequest {
    run(&env.event_loop, until(|| !requests.borrow().is_empty()));
    requests.borrow_mut().remove(0)
}

fn home_connection(env: &Env) -> SettingsMap {
    env.fake.profile_settings(&fake::profile(1)).unwrap()
}

const USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
const AGENT_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled";
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

// ---- registration ---------------------------------------------------------------

#[test]
fn registers_with_the_agent_manager() {
    let Some(env) = setup("agreg") else { return };
    let requests: Requests = Rc::default();
    let sink = requests.clone();
    let agent = run(
        &env.event_loop,
        SecretAgent::register(&env.system, options(), move |request| {
            sink.borrow_mut().push(request)
        }),
    )
    .unwrap();
    assert!(agent.is_registered());
    // The first announcement comes on the loop's next turn.
    let (events, callback) = record::<AgentEvent>();
    let _subscription = agent.subscribe(callback);
    run(&env.event_loop, until(|| !events.borrow().is_empty()));
    assert_eq!(
        *events.borrow(),
        [AgentEvent::Registered(env.fake.unique_name())]
    );
    let calls = env.fake.calls_of("RegisterWithCapabilities");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, AGENT_MANAGER_PATH);
    assert_eq!(calls[0].interface, fake::AGENT_MANAGER);
    assert_eq!(calls[0].sender, agent_name(&env));
    assert_eq!(
        calls[0].args::<(String, u32)>(),
        (String::from("org.hypertk.test"), 1)
    );
    assert_eq!(env.fake.count("Register"), 0);
}

#[test]
fn registers_when_networkmanager_appears_and_again_after_it_restarts() {
    let Some(env) = setup("agrest") else { return };
    env.fake.release_name();
    let (agent, _requests) = start_agent(&env);
    // NetworkManager is not there: nothing registered, no failure.
    assert!(!agent.is_registered());
    let (events, callback) = record::<AgentEvent>();
    let _subscription = agent.subscribe(callback);
    env.fake.take_name();
    run(&env.event_loop, until(|| agent.is_registered()));
    run(&env.event_loop, until(|| !events.borrow().is_empty()));
    assert_eq!(env.fake.count("RegisterWithCapabilities"), 1);

    // A restart: a new daemon takes the name.
    env.fake.release_name();
    run(&env.event_loop, until(|| !agent.is_registered()));
    let second = FakeNm::start(&env.bus);
    run(&env.event_loop, until(|| agent.is_registered()));
    run(&env.event_loop, until(|| events.borrow().len() == 3));
    assert_eq!(
        *events.borrow(),
        [
            AgentEvent::Registered(env.fake.unique_name()),
            AgentEvent::Unregistered,
            AgentEvent::Registered(second.unique_name()),
        ]
    );
    assert_eq!(second.count("RegisterWithCapabilities"), 1);
    // The new owner is the one the agent answers now.
    let answer = get_secrets(
        &second.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        0,
    );
    assert_eq!(finish(&env, answer), Err(NO_SECRETS.to_owned()));
}

#[test]
fn a_pending_request_is_canceled_when_networkmanager_leaves_the_bus() {
    let Some(env) = setup("agleave") else { return };
    let (agent, requests) = start_agent(&env);
    let (events, callback) = record::<AgentEvent>();
    let _subscription = agent.subscribe(callback);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    let closed = Rc::new(RefCell::new(0));
    let counter = closed.clone();
    request.on_cancel(move || *counter.borrow_mut() += 1);
    assert!(!request.is_canceled());

    // NetworkManager releases its name while the question is open.
    env.fake.release_name();
    assert_eq!(finish(&env, call), Err(AGENT_CANCELED.to_owned()));
    run(&env.event_loop, until(|| !agent.is_registered()));
    assert_eq!(*closed.borrow(), 1);
    assert!(request.is_canceled());
    assert_eq!(events.borrow().last(), Some(&AgentEvent::Unregistered));
    // Late callbacks run at once; a late answer is ignored.
    let late = Rc::new(RefCell::new(false));
    let flag = late.clone();
    request.on_cancel(move || *flag.borrow_mut() = true);
    assert!(*late.borrow());
    request.respond(vec![(String::from("psk"), Secret::copy_from("too late"))]);
}

#[test]
fn dropping_the_agent_cancels_what_is_pending() {
    let Some(env) = setup("agdrpend") else { return };
    let (agent, requests) = start_agent(&env);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    let closed = Rc::new(RefCell::new(0));
    let counter = closed.clone();
    request.on_cancel(move || *counter.borrow_mut() += 1);

    drop(agent);
    // The dialog closes at once; NetworkManager's call ends with
    // AgentCanceled, and the agent unregisters.
    assert_eq!(*closed.borrow(), 1);
    assert!(request.is_canceled());
    assert_eq!(finish(&env, call), Err(AGENT_CANCELED.to_owned()));
    run(&env.event_loop, until(|| env.fake.count("Unregister") == 1));
}

#[test]
fn unregisters_when_dropped() {
    let Some(env) = setup("agdrop") else { return };
    let (agent, _requests) = start_agent(&env);
    drop(agent);
    run(&env.event_loop, until(|| env.fake.count("Unregister") == 1));
    let call = &env.fake.calls_of("Unregister")[0];
    assert_eq!(call.path, AGENT_MANAGER_PATH);
    assert_eq!(call.sender, agent_name(&env));
    // The interface is gone too.
    run(&env.event_loop, settle(Duration::from_millis(100)));
    let answer = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let result = finish(&env, answer);
    assert!(result.is_err());
    assert_ne!(result, Err(NO_SECRETS.to_owned()));
}

// ---- GetSecrets -------------------------------------------------------------------

#[test]
fn asks_for_a_wifi_key_and_answers_with_it() {
    let Some(env) = setup("agpsk") else { return };
    let (_agent, requests) = start_agent(&env);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(request.connection_path(), fake::profile(1));
    assert_eq!(request.connection_id(), "Home");
    assert_eq!(request.setting_name(), WIRELESS_SECURITY);
    assert_eq!(request.flags(), GetSecretsFlags::ALLOW_INTERACTION);
    assert!(!request.is_retry());
    assert!(!request.is_canceled());
    assert!(request.hints().is_empty());
    assert_eq!(
        *request.kind(),
        SecretKind::WifiPsk {
            ssid: String::from("Home")
        }
    );
    assert_eq!(
        request.fields(),
        [SecretField {
            key: String::from("psk"),
            is_secret: true,
            value: None
        }]
    );
    // No secret appears in what a log could print.
    assert!(!format!("{request:?}").contains("hunter22"));
    request.respond(vec![(String::from("psk"), Secret::copy_from("hunter22"))]);
    let reply = finish(&env, call).unwrap();
    assert_eq!(
        reply,
        fake::settings(vec![(
            WIRELESS_SECURITY,
            vec![("psk", fake::s("hunter22"))]
        )])
    );
}

#[test]
fn answers_no_secrets_without_interaction() {
    let Some(env) = setup("agnone") else { return };
    let (_agent, requests) = start_agent(&env);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        0,
    );
    assert_eq!(finish(&env, call), Err(NO_SECRETS.to_owned()));
    // A setting the agent cannot ask for.
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        "802-11-wireless",
        &[],
        1,
    );
    assert_eq!(finish(&env, call), Err(NO_SECRETS.to_owned()));
    assert!(requests.borrow().is_empty());
}

#[test]
fn a_cancelled_or_dropped_request_is_user_canceled() {
    let Some(env) = setup("agcan") else { return };
    let (_agent, requests) = start_agent(&env);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    first_request(&env, &requests).cancel();
    assert_eq!(finish(&env, call), Err(USER_CANCELED.to_owned()));

    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    drop(first_request(&env, &requests));
    assert_eq!(finish(&env, call), Err(USER_CANCELED.to_owned()));
}

#[test]
fn networkmanager_can_cancel_a_pending_request() {
    let Some(env) = setup("agcnm") else { return };
    let (_agent, requests) = start_agent(&env);
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    let closed = Rc::new(RefCell::new(0));
    let counter = closed.clone();
    request.on_cancel(move || *counter.borrow_mut() += 1);
    let cancel = {
        let connection = env.fake.connection.clone();
        let agent = agent_name(&env);
        std::thread::spawn(move || {
            connection
                .call_method(
                    Some(agent.as_str()),
                    SECRET_AGENT_PATH,
                    Some(AGENT_INTERFACE),
                    "CancelGetSecrets",
                    &(
                        ObjectPath::try_from(fake::profile(1)).unwrap(),
                        WIRELESS_SECURITY,
                    ),
                )
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    };
    assert_eq!(finish(&env, cancel), Ok(()));
    assert_eq!(finish(&env, call), Err(AGENT_CANCELED.to_owned()));
    assert_eq!(*closed.borrow(), 1);
    assert!(request.is_canceled());
    // Late callbacks run at once; a late answer is ignored.
    let late = Rc::new(RefCell::new(false));
    let flag = late.clone();
    request.on_cancel(move || *flag.borrow_mut() = true);
    assert!(*late.borrow());
    request.respond(vec![(String::from("psk"), Secret::copy_from("too late"))]);
}

#[test]
fn a_second_request_for_the_same_setting_replaces_the_first() {
    let Some(env) = setup("agtwo") else { return };
    let (_agent, requests) = start_agent(&env);
    let first_call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let first = first_request(&env, &requests);
    let closed = Rc::new(RefCell::new(false));
    let flag = closed.clone();
    first.on_cancel(move || *flag.borrow_mut() = true);
    let second_call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        3,
    );
    let second = first_request(&env, &requests);
    assert_eq!(finish(&env, first_call), Err(AGENT_CANCELED.to_owned()));
    assert!(*closed.borrow());
    assert!(second.is_retry());
    assert!(!second.is_canceled());
    second.respond(vec![(String::from("psk"), Secret::copy_from("again"))]);
    assert!(finish(&env, second_call).is_ok());
}

#[test]
fn asks_for_the_802_1x_identity_and_password() {
    let Some(env) = setup("ageap") else { return };
    let (_agent, requests) = start_agent(&env);
    let mut connection = home_connection(&env);
    connection.insert(
        String::from("802-1x"),
        fake::props(vec![
            ("identity", fake::s("alice")),
            ("eap", fake::strings(&["peap"])),
        ]),
    );
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        connection,
        &fake::profile(1),
        "802-1x",
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(
        *request.kind(),
        SecretKind::Enterprise {
            ssid: Some(String::from("Home"))
        }
    );
    assert_eq!(
        request.fields(),
        [
            SecretField {
                key: String::from("identity"),
                is_secret: false,
                value: Some(String::from("alice"))
            },
            SecretField {
                key: String::from("password"),
                is_secret: true,
                value: None
            },
        ]
    );
    request.respond(vec![
        (String::from("identity"), Secret::copy_from("alice2")),
        (String::from("password"), Secret::copy_from("pw")),
        (String::from("unrelated"), Secret::copy_from("ignored")),
    ]);
    assert_eq!(
        finish(&env, call).unwrap(),
        fake::settings(vec![(
            "802-1x",
            vec![("identity", fake::s("alice2")), ("password", fake::s("pw"))]
        )])
    );
}

#[test]
fn asks_for_vpn_secrets_by_their_hints() {
    let Some(env) = setup("agvpn") else { return };
    let (_agent, requests) = start_agent(&env);
    let connection = env.fake.profile_settings(&fake::profile(3)).unwrap();
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        connection.clone(),
        &fake::profile(3),
        "vpn",
        &["password", "x-vpn-message:Enter your OTP"],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(
        *request.kind(),
        SecretKind::Vpn {
            service_type: String::from("org.freedesktop.NetworkManager.openvpn"),
            messages: vec![String::from("Enter your OTP")],
        }
    );
    assert_eq!(
        request.hints(),
        ["password", "x-vpn-message:Enter your OTP"]
    );
    assert_eq!(request.fields().len(), 1);
    assert_eq!(request.fields()[0].key, "password");
    request.respond(vec![(
        String::from("password"),
        Secret::copy_from("123456"),
    )]);
    let reply = finish(&env, call).unwrap();
    let secrets: HashMap<String, String> = reply["vpn"]["secrets"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(
        secrets,
        HashMap::from([(String::from("password"), String::from("123456"))])
    );
    assert_eq!(reply["vpn"].len(), 1);

    // Without hints the field is `password`.
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        connection,
        &fake::profile(3),
        "vpn",
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(request.fields()[0].key, "password");
    request.cancel();
    assert_eq!(finish(&env, call), Err(USER_CANCELED.to_owned()));
}

#[test]
fn asks_for_the_wep_key_of_the_transmit_index() {
    let Some(env) = setup("agwep") else { return };
    let (_agent, requests) = start_agent(&env);
    let mut connection = home_connection(&env);
    connection.insert(
        String::from(WIRELESS_SECURITY),
        fake::props(vec![
            ("key-mgmt", fake::s("none")),
            ("wep-tx-keyidx", fake::v(2u32)),
        ]),
    );
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        connection,
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(
        *request.kind(),
        SecretKind::WifiWep {
            ssid: String::from("Home"),
            index: 2
        }
    );
    assert_eq!(request.fields()[0].key, "wep-key2");
    request.respond(vec![(String::from("wep-key2"), Secret::copy_from("abcde"))]);
    assert_eq!(
        finish(&env, call).unwrap(),
        fake::settings(vec![(
            WIRELESS_SECURITY,
            vec![("wep-key2", fake::s("abcde"))]
        )])
    );
}

#[test]
fn asks_for_a_wireguard_key() {
    let Some(env) = setup("agwg") else { return };
    let (_agent, requests) = start_agent(&env);
    let connection = env.fake.profile_settings(&fake::profile(4)).unwrap();
    let call = get_secrets(
        &env.fake.connection,
        &agent_name(&env),
        connection,
        &fake::profile(4),
        "wireguard",
        &[],
        1,
    );
    let request = first_request(&env, &requests);
    assert_eq!(*request.kind(), SecretKind::WireGuard);
    assert_eq!(request.fields()[0].key, "private-key");
    request.respond(vec![(
        String::from("private-key"),
        Secret::copy_from("KEY"),
    )]);
    assert_eq!(
        finish(&env, call).unwrap(),
        fake::settings(vec![("wireguard", vec![("private-key", fake::s("KEY"))])])
    );
}

// ---- who may call -----------------------------------------------------------------

#[test]
fn refuses_every_caller_but_networkmanager() {
    let Some(env) = setup("agsend") else { return };
    let (_agent, requests) = start_agent(&env);
    let stranger = env.bus.blocking_connection().unwrap();
    let call = get_secrets(
        &stranger,
        &agent_name(&env),
        home_connection(&env),
        &fake::profile(1),
        WIRELESS_SECURITY,
        &[],
        1,
    );
    assert_eq!(finish(&env, call), Err(ACCESS_DENIED.to_owned()));
    for member in ["SaveSecrets", "DeleteSecrets"] {
        let call = call_simple(
            &stranger,
            &agent_name(&env),
            member,
            home_connection(&env),
            &fake::profile(1),
        );
        assert_eq!(
            finish(&env, call),
            Err(ACCESS_DENIED.to_owned()),
            "{member}"
        );
    }
    let cancel = {
        let stranger = stranger.clone();
        let agent = agent_name(&env);
        std::thread::spawn(move || {
            stranger
                .call_method(
                    Some(agent.as_str()),
                    SECRET_AGENT_PATH,
                    Some(AGENT_INTERFACE),
                    "CancelGetSecrets",
                    &(
                        ObjectPath::try_from(fake::profile(1)).unwrap(),
                        WIRELESS_SECURITY,
                    ),
                )
                .is_err()
        })
    };
    assert!(finish(&env, cancel));
    run(&env.event_loop, settle(Duration::from_millis(100)));
    assert!(requests.borrow().is_empty());

    // NetworkManager itself is answered with an empty reply.
    for member in ["SaveSecrets", "DeleteSecrets"] {
        let call = call_simple(
            &env.fake.connection,
            &agent_name(&env),
            member,
            home_connection(&env),
            &fake::profile(1),
        );
        assert_eq!(finish(&env, call), Ok(()), "{member}");
    }
}

// ---- no secrets in output ----------------------------------------------------------

#[test]
fn secrets_stay_out_of_debug_output() {
    let mut settings = ConnectionSettings::default();
    settings.set(WIRELESS_SECURITY, "key-mgmt", fake::s("wpa-psk"));
    settings.set(WIRELESS_SECURITY, "psk", fake::s("topsecret-psk"));
    settings.set("802-1x", "password", fake::s("topsecret-pw"));
    let secrets: HashMap<String, String> =
        HashMap::from([(String::from("password"), String::from("topsecret-vpn"))]);
    settings.set("vpn", "secrets", OwnedValue::from(secrets));
    let shown = format!("{settings:?}");
    assert!(!shown.contains("topsecret"), "{shown}");
    assert!(shown.contains("wpa-psk"));
    assert!(shown.contains("key-mgmt"));
    assert_eq!(
        format!("{:?}", Secret::copy_from("topsecret")),
        "Secret(..)"
    );
}
