//! HyperTK, no upstream counterpart: a fake polkitd (the Authority) and a
//! fake logind on a private bus standing in for the system bus. The real
//! polkitd, logind and PAM are never touched.
//!
//! Written from polkit 128's `data/org.freedesktop.PolicyKit1.Authority.xml`
//! and `...AuthenticationAgent.xml` (method signatures: the agent's object
//! path is a *string* in `RegisterAuthenticationAgent`) and
//! `org.freedesktop.login1(5)` (`GetSessionByPID`, the session's `Id`). Raw
//! message handlers on `zbus::blocking` connections, recording every call
//! with its sender.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::message::Type as MessageType;

pub const AGENT_INTERFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
pub const SESSION_PATH: &str = "/org/freedesktop/login1/session/c7";

pub type Reply = Result<zbus::Message, zbus::Error>;

/// A call the fake received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub sender: String,
    pub text: String,
}

#[derive(Default)]
struct State {
    calls: Vec<Call>,
    /// Method name to the error name its next call is answered with.
    failures: HashMap<String, String>,
}

struct Shared {
    connection: zbus::blocking::Connection,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The fake polkitd.
pub struct FakePolkit {
    shared: Arc<Shared>,
}

/// One identity argument: `("unix-user", {"uid": <u>})`.
pub fn user(uid: u32) -> (String, HashMap<String, OwnedValue>) {
    (
        String::from("unix-user"),
        HashMap::from([(
            String::from("uid"),
            Value::from(uid).try_into().expect("a plain value"),
        )]),
    )
}

pub fn group(gid: u32) -> (String, HashMap<String, OwnedValue>) {
    (
        String::from("unix-group"),
        HashMap::from([(
            String::from("gid"),
            Value::from(gid).try_into().expect("a plain value"),
        )]),
    )
}

/// The arguments of `BeginAuthentication`.
#[derive(Clone)]
pub struct Begin {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: HashMap<String, String>,
    pub cookie: String,
    pub identities: Vec<(String, HashMap<String, OwnedValue>)>,
}

impl Begin {
    pub fn new(cookie: &str, identities: Vec<(String, HashMap<String, OwnedValue>)>) -> Begin {
        Begin {
            action_id: String::from("org.example.run"),
            message: String::from("Authentication is needed"),
            icon_name: String::from("dialog-password"),
            details: HashMap::from([(String::from("program"), String::from("/usr/bin/true"))]),
            cookie: cookie.to_owned(),
            identities,
        }
    }
}

impl FakePolkit {
    /// Owns `org.freedesktop.PolicyKit1` on `bus`.
    pub fn start(bus: &PrivateBus) -> FakePolkit {
        let connection = bus.blocking_connection().expect("connect the fake polkitd");
        let shared = Arc::new(Shared {
            connection: connection.clone(),
            state: Mutex::new(State::default()),
        });
        connection
            .request_name("org.freedesktop.PolicyKit1")
            .expect("own org.freedesktop.PolicyKit1");
        let worker = shared.clone();
        let messages = zbus::blocking::MessageIterator::from(&connection);
        std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() == MessageType::MethodCall {
                    handle(&worker, message);
                }
            }
        });
        FakePolkit { shared }
    }

    pub fn unique_name(&self) -> String {
        self.shared.connection.unique_name().unwrap().to_string()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.shared.state().calls.clone()
    }

    pub fn call_texts(&self) -> Vec<String> {
        self.calls().into_iter().map(|call| call.text).collect()
    }

    pub fn find_call(&self, prefix: &str) -> Option<Call> {
        self.calls()
            .into_iter()
            .find(|call| call.text.starts_with(prefix))
    }

    pub fn count_calls(&self, prefix: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.text.starts_with(prefix))
            .count()
    }

    /// The next call of `method` is answered with this error name.
    pub fn fail_next(&self, method: &str, error_name: &str) {
        self.shared
            .state()
            .failures
            .insert(method.to_owned(), error_name.to_owned());
    }

    pub fn release_name(&self) {
        self.shared
            .connection
            .release_name("org.freedesktop.PolicyKit1")
            .unwrap();
    }

    /// Calls `BeginAuthentication` on the agent (`destination`, `path`); the
    /// reply arrives when the request ends.
    pub fn begin(&self, destination: &str, path: &str, begin: Begin) -> Receiver<Reply> {
        call_agent(
            &self.shared.connection,
            destination,
            path,
            "BeginAuthentication",
            (
                begin.action_id,
                begin.message,
                begin.icon_name,
                begin.details,
                begin.cookie,
                begin.identities,
            ),
        )
    }

    /// Calls `CancelAuthentication(cookie)`.
    pub fn cancel(&self, destination: &str, path: &str, cookie: &str) -> Receiver<Reply> {
        call_agent(
            &self.shared.connection,
            destination,
            path,
            "CancelAuthentication",
            (cookie.to_owned(),),
        )
    }
}

/// A blocking call of `AuthenticationAgent` from `connection` on a thread
/// of its own.
pub fn call_agent<B>(
    connection: &zbus::blocking::Connection,
    destination: &str,
    path: &str,
    method: &str,
    body: B,
) -> Receiver<Reply>
where
    B: zbus::export::serde::Serialize + hypertk_dbus::zvariant::DynamicType + Send + 'static,
{
    let (sender, receiver) = channel();
    let connection = connection.clone();
    let destination = destination.to_owned();
    let path = path.to_owned();
    let method = method.to_owned();
    std::thread::spawn(move || {
        let reply = connection.call_method(
            Some(destination.as_str()),
            path.as_str(),
            Some(AGENT_INTERFACE),
            method.as_str(),
            &body,
        );
        let _ = sender.send(reply);
    });
    receiver
}

type Struct = (String, HashMap<String, OwnedValue>);

/// `kind key=value ...` of a subject or identity struct, keys sorted.
fn describe(value: &Struct) -> String {
    let mut pairs: Vec<String> = value
        .1
        .iter()
        .map(|(key, value)| {
            let text = match &**value {
                Value::Str(text) => text.to_string(),
                Value::U32(number) => number.to_string(),
                other => format!("{other:?}"),
            };
            format!("{key}={text}")
        })
        .collect();
    pairs.sort();
    format!("{} {}", value.0, pairs.join(" "))
}

fn handle(shared: &Arc<Shared>, message: zbus::Message) {
    let header = message.header();
    let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
    let body = message.body();
    let connection = &shared.connection;
    let failure = shared.state().failures.remove(&member);
    let record = |text: String| {
        shared.state().calls.push(Call {
            sender: sender.clone(),
            text,
        });
    };
    match member.as_str() {
        "RegisterAuthenticationAgent" => {
            let (subject, locale, path): (Struct, String, String) = body.deserialize().unwrap();
            record(format!(
                "RegisterAuthenticationAgent {} locale={locale} path={path}",
                describe(&subject)
            ));
        }
        "UnregisterAuthenticationAgent" => {
            let (subject, path): (Struct, String) = body.deserialize().unwrap();
            record(format!(
                "UnregisterAuthenticationAgent {} path={path}",
                describe(&subject)
            ));
        }
        "AuthenticationAgentResponse2" => {
            let (uid, cookie, identity): (u32, String, Struct) = body.deserialize().unwrap();
            record(format!(
                "AuthenticationAgentResponse2 uid={uid} cookie={cookie} {}",
                describe(&identity)
            ));
        }
        _ => {
            connection
                .reply_error(
                    &header,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    &"unknown method",
                )
                .unwrap();
            return;
        }
    }
    match failure {
        Some(error) => connection
            .reply_error(&header, error, &"injected failure")
            .unwrap(),
        None => connection.reply(&header, &()).unwrap(),
    }
}

/// The fake logind: `GetSessionByPID(u) -> o` returns
/// [`SESSION_PATH`], whose `Id` is `c7`.
pub struct FakeLogind {
    connection: zbus::blocking::Connection,
    pids: Arc<Mutex<Vec<u32>>>,
}

impl FakeLogind {
    pub fn start(bus: &PrivateBus) -> FakeLogind {
        let connection = bus.blocking_connection().expect("connect the fake logind");
        connection
            .request_name("org.freedesktop.login1")
            .expect("own org.freedesktop.login1");
        let pids: Arc<Mutex<Vec<u32>>> = Arc::default();
        let worker = connection.clone();
        let seen = pids.clone();
        let messages = zbus::blocking::MessageIterator::from(&connection);
        std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() != MessageType::MethodCall {
                    continue;
                }
                let header = message.header();
                let member = header.member().map(|m| m.to_string()).unwrap_or_default();
                let path = header.path().map(|p| p.to_string()).unwrap_or_default();
                let body = message.body();
                match (path.as_str(), member.as_str()) {
                    ("/org/freedesktop/login1", "GetSessionByPID") => {
                        let (pid,): (u32,) = body.deserialize().unwrap();
                        seen.lock().unwrap().push(pid);
                        let session = ObjectPath::try_from(SESSION_PATH).unwrap();
                        worker.reply(&header, &(session,)).unwrap();
                    }
                    (SESSION_PATH, "Get") => {
                        let (interface, name): (String, String) = body.deserialize().unwrap();
                        assert_eq!(interface, "org.freedesktop.login1.Session");
                        assert_eq!(name, "Id");
                        worker.reply(&header, &(Value::from("c7"),)).unwrap();
                    }
                    _ => worker
                        .reply_error(
                            &header,
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            &"unknown method",
                        )
                        .unwrap(),
                }
            }
        });
        FakeLogind { connection, pids }
    }

    /// The pids `GetSessionByPID` was asked about.
    pub fn pids(&self) -> Vec<u32> {
        self.pids.lock().unwrap().clone()
    }
}
