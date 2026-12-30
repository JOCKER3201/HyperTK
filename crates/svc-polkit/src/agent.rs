//! HyperTK, no upstream counterpart: the session's polkit authentication
//! agent, written from polkit 128's
//! `data/org.freedesktop.PolicyKit1.AuthenticationAgent.xml` and
//! `data/org.freedesktop.PolicyKit1.Authority.xml`.
//!
//! **Registering.** The agent serves
//! `org.freedesktop.PolicyKit1.AuthenticationAgent` at
//! [`PolkitAgentOptions::object_path`] with [`hypertk_dbus::Served`] and a
//! [`hypertk_dbus::Forwarder`], then calls
//! `Authority.RegisterAuthenticationAgent(subject, locale, object_path)` on
//! `org.freedesktop.PolicyKit1` at `/org/freedesktop/PolicyKit1/Authority`
//! with the subject `("unix-session", {"session-id": <id>})`. The session id
//! is, in this order: [`PolkitAgentOptions::session_id`]; logind's session of
//! this process (`org.freedesktop.login1` `GetSessionByPID(own pid)`, then
//! the session object's `Id` property), because polkitd compares the subject
//! with the session logind gives the calling process (from its cgroup), so a
//! variable inherited from another session must not win (polkit-gnome and
//! polkit-kde take the same order); `XDG_SESSION_ID`; else
//! [`Error::NoSession`]. The locale
//! is [`PolkitAgentOptions::locale`], else the first non-empty of
//! `LC_ALL`, `LC_MESSAGES`, `LANG`, else `C` (no `setlocale`). When
//! `org.freedesktop.PolicyKit1` gets a new owner (polkitd restarted), the
//! agent registers again. Dropping the agent cancels its requests and calls
//! `UnregisterAuthenticationAgent(subject, object_path)` (not awaited).
//!
//! **Sender check.** `BeginAuthentication` and `CancelAuthentication` are
//! accepted only from the owner of `org.freedesktop.PolicyKit1` (a
//! [`hypertk_dbus::SenderGate`]); anyone else gets
//! `org.freedesktop.DBus.Error.AccessDenied`.
//!
//! **BeginAuthentication(action_id, message, icon_name, details, cookie,
//! identities)** creates an [`AuthRequest`], calls the prompt callback with
//! it, then starts the helper for [`AuthRequest::default_identity`] (the
//! caller may switch with [`AuthRequest::start`]). The method call is
//! answered when the request ends: success → an empty reply (after the
//! helper's `SUCCESS`; with [`PolkitAgentOptions::respond_to_authority`]
//! the agent first calls `AuthenticationAgentResponse2(own uid, cookie,
//! identity)` itself); cancelled (by the user or by
//! `CancelAuthentication`) → `org.freedesktop.PolicyKit1.Error.Cancelled`;
//! a helper that cannot run → `org.freedesktop.PolicyKit1.Error.Failed`.
//! Several requests may be pending at once (one per cookie).
//!
//! **CancelAuthentication(cookie)** cancels the request with that cookie:
//! its helper is stopped, [`AuthEvent::Canceled`](crate::AuthEvent::Canceled) is delivered, the
//! `BeginAuthentication` call gets `Cancelled`. An unknown cookie is
//! answered with `org.freedesktop.PolicyKit1.Error.Failed`. A
//! `BeginAuthentication` whose cookie belongs to a pending request is
//! answered with `Failed` too (and creates nothing).
//!
//! **polkitd leaving** (or a new owner) cancels every pending request with
//! `Canceled { by_daemon: true }`: polkitd forgets them with its process.
//! Dropping the agent cancels them the same way.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use hypertk_core::{EventLoop, Registration, Subscription, Task, spawn_local};
use hypertk_dbus::zbus::names::ErrorName;
use hypertk_dbus::zvariant::{OwnedObjectPath, OwnedValue};
use hypertk_dbus::{Bus, Canceled, Forwarder, NameWatch, Reply, SenderGate, Served};

use crate::error::Error;
use crate::identity::{Identity, Subject};
use crate::request::shared::{Callbacks, wait_known};
use crate::request::{AuthRequest, Begin, Environment, Outcome};

const POLKIT_NAME: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const LOGIND_NAME: &str = "org.freedesktop.login1";

/// polkit's default object path for an agent (the one polkit's own agent
/// library registers).
pub const DEFAULT_AGENT_PATH: &str = "/org/freedesktop/PolicyKit1/AuthenticationAgent";
/// The setuid helper polkit installs.
pub const DEFAULT_HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
/// polkit's socket-activated helper, used instead when the path exists.
pub const DEFAULT_HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";

/// The error names of the agent's replies (polkit's `PolkitError`).
pub const ERROR_CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
/// `org.freedesktop.PolicyKit1.Error.Failed`: the authentication failed.
pub const ERROR_FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";

/// How the agent registers and runs the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolkitAgentOptions {
    /// The session to register for; `None`: logind's session of this
    /// process, then `XDG_SESSION_ID`.
    pub session_id: Option<String>,
    /// The locale polkit translates messages into; `None`: from the
    /// environment (module docs).
    pub locale: Option<String>,
    /// [`DEFAULT_AGENT_PATH`].
    pub object_path: String,
    /// The helper program ([`DEFAULT_HELPER`]).
    pub helper: PathBuf,
    /// polkit's helper socket ([`DEFAULT_HELPER_SOCKET`]); used instead of
    /// `helper` when the path exists. `None`: always the program.
    pub helper_socket: Option<PathBuf>,
    /// More variables for the helper program. It is started with
    /// `env_clear`, then `LANG`, `LANGUAGE` and `LC_MESSAGES` from this
    /// process's environment (the only variables polkit's helper reads from
    /// its caller: it clears everything else and sets those three again for
    /// PAM, so that PAM's prompts and messages are localized), then these
    /// variables, which win over the inherited ones (default: none). Not
    /// used with the helper socket.
    pub helper_env: Vec<(OsString, OsString)>,
    /// Call `AuthenticationAgentResponse2` after the helper's `SUCCESS`
    /// (for helpers that do not answer the Authority themselves; polkitd
    /// accepts the call only from uid 0). Default false: polkit's helper
    /// answers the Authority itself.
    pub respond_to_authority: bool,
}

impl Default for PolkitAgentOptions {
    fn default() -> PolkitAgentOptions {
        PolkitAgentOptions {
            session_id: None,
            locale: None,
            object_path: String::from(DEFAULT_AGENT_PATH),
            helper: PathBuf::from(DEFAULT_HELPER),
            helper_socket: Some(PathBuf::from(DEFAULT_HELPER_SOCKET)),
            helper_env: Vec::new(),
            respond_to_authority: false,
        }
    }
}

/// The agent's registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolkitAgentEvent {
    /// Registered with the polkitd of this unique name.
    Registered(String),
    /// polkitd left the bus (the agent registers again when it returns).
    Unregistered,
    /// `RegisterAuthenticationAgent` failed (its error text; e.g. another
    /// agent is registered for the session).
    RegistrationFailed(String),
}

// ---------------------------------------------------------------------------
// The served interface (Send + Sync; it forwards to the main thread).

type RawIdentity = (String, HashMap<String, OwnedValue>);

/// What the interface asks the main thread to do.
enum Request {
    Begin {
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<RawIdentity>,
        reply: Reply<Outcome>,
    },
    /// Answered with whether a request had that cookie.
    Cancel { cookie: String, reply: Reply<bool> },
}

/// An error reply: a D-Bus error name and its text.
#[derive(Debug)]
struct AgentError {
    name: ErrorName<'static>,
    description: String,
}

impl AgentError {
    fn cancelled() -> AgentError {
        AgentError {
            name: ErrorName::from_static_str_unchecked(ERROR_CANCELLED),
            description: String::from("the authentication was cancelled"),
        }
    }

    fn failed(description: &str) -> AgentError {
        AgentError {
            name: ErrorName::from_static_str_unchecked(ERROR_FAILED),
            description: description.to_owned(),
        }
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.description)
    }
}

impl std::error::Error for AgentError {}

impl zbus::DBusError for AgentError {
    fn create_reply(&self, call: &zbus::message::Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name.clone())?.build(&(self.description.as_str(),))
    }

    fn name(&self) -> ErrorName<'_> {
        self.name.clone()
    }

    fn description(&self) -> Option<&str> {
        Some(&self.description)
    }
}

impl From<zbus::fdo::Error> for AgentError {
    fn from(error: zbus::fdo::Error) -> AgentError {
        AgentError {
            name: zbus::DBusError::name(&error).into_owned(),
            description: zbus::DBusError::description(&error)
                .unwrap_or_default()
                .to_owned(),
        }
    }
}

struct AgentInterface {
    gate: SenderGate,
    forward: Forwarder<Request>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl AgentInterface {
    #[allow(
        clippy::too_many_arguments,
        reason = "the six arguments of BeginAuthentication are the D-Bus method's signature"
    )]
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<RawIdentity>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        let outcome = self
            .forward
            .call(|reply| Request::Begin {
                action_id,
                message,
                icon_name,
                details,
                cookie,
                identities,
                reply,
            })
            .await
            .map_err(|Canceled| AgentError::failed("the authentication agent is gone"))?;
        match outcome {
            Outcome::Succeeded => Ok(()),
            Outcome::Cancelled => Err(AgentError::cancelled()),
            Outcome::Failed(text) => Err(AgentError::failed(&text)),
        }
    }

    async fn cancel_authentication(
        &self,
        cookie: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        let found = self
            .forward
            .call(|reply| Request::Cancel { cookie, reply })
            .await
            .map_err(|Canceled| AgentError::failed("the authentication agent is gone"))?;
        if found {
            Ok(())
        } else {
            Err(AgentError::failed("no authentication with that cookie"))
        }
    }
}

// ---------------------------------------------------------------------------
// The agent.

/// The authentication agent. `!Send`; dropping it unregisters.
pub struct PolkitAgent {
    inner: Rc<AgentInner>,
}

type Prompt = Box<dyn FnMut(AuthRequest)>;

struct AgentInner {
    bus: Bus,
    options: PolkitAgentOptions,
    locale: String,
    session_id: String,
    environment: Rc<Environment>,
    state: RefCell<AgentState>,
    callbacks: Rc<Callbacks<PolkitAgentEvent>>,
    prompt: RefCell<Prompt>,
    /// The running `RegisterAuthenticationAgent` call, cancelled by
    /// dropping it.
    registration: RefCell<Option<Task<()>>>,
    _served: Served<AgentInterface>,
    _forward: Registration,
    _watch: NameWatch,
    subscriptions: RefCell<Vec<Subscription>>,
}

#[derive(Default)]
struct AgentState {
    registered: bool,
    /// Requests that have not finished, oldest first.
    requests: Vec<AuthRequest>,
}

/// The locale: the option, else the first non-empty of `LC_ALL`,
/// `LC_MESSAGES`, `LANG`, else `C` (no `setlocale`).
fn locale_of(options: &PolkitAgentOptions) -> String {
    locale_in(options, &process_variable)
}

/// A lookup of environment variables: the process's, or a test's.
type Variables<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A variable of this process's environment (`None` when it is unset or
/// not UTF-8).
fn process_variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// [`locale_of`] over the given variables.
fn locale_in(options: &PolkitAgentOptions, variable: Variables<'_>) -> String {
    if let Some(locale) = options.locale.as_ref().filter(|l| !l.is_empty()) {
        return locale.clone();
    }
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(variable)
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| String::from("C"))
}

/// The variables polkit's helper reads from its caller before it clears its
/// environment (`polkitagenthelper-pam.c`: `LANG`, `LANGUAGE`,
/// `LC_MESSAGES`, set again for PAM), taken from `variable` in that order;
/// an unset variable is left out, an empty one is passed as it is.
pub(crate) fn inherited_helper_env(
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    ["LANG", "LANGUAGE", "LC_MESSAGES"]
        .into_iter()
        .filter_map(|name| variable(name).map(|value| (OsString::from(name), value)))
        .collect()
}

/// The session to register for, from its sources in the order of the module
/// documentation: the option; `logind`, logind's session of this process
/// (`None` when logind did not answer); `XDG_SESSION_ID`, read from the given
/// variables. Empty values count as unset.
fn choose_session(
    options: &PolkitAgentOptions,
    logind: Option<String>,
    variable: Variables<'_>,
) -> Option<String> {
    options
        .session_id
        .clone()
        .filter(|id| !id.is_empty())
        .or_else(|| logind.filter(|id| !id.is_empty()))
        .or_else(|| variable("XDG_SESSION_ID").filter(|id| !id.is_empty()))
}

/// The session id: the option, logind's session of this process, then
/// `XDG_SESSION_ID`.
async fn session_of(system: &Bus, options: &PolkitAgentOptions) -> Result<String, Error> {
    let given = options.session_id.as_ref().is_some_and(|id| !id.is_empty());
    let logind = if given {
        None
    } else {
        logind_session(system).await
    };
    choose_session(options, logind, &process_variable).ok_or(Error::NoSession)
}

/// logind's session of this process: `GetSessionByPID(own pid)`, then the
/// session object's `Id` property. `None` when logind does not answer or
/// puts the process in no session.
async fn logind_session(system: &Bus) -> Option<String> {
    let pid = std::process::id();
    let reply = system
        .call(
            LOGIND_NAME,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSessionByPID",
            &(pid,),
        )
        .await
        .ok()?;
    let session: OwnedObjectPath = reply.body().deserialize().ok()?;
    let reply = system
        .call(
            LOGIND_NAME,
            session.as_str(),
            "org.freedesktop.DBus.Properties",
            "Get",
            &("org.freedesktop.login1.Session", "Id"),
        )
        .await
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    <&str>::try_from(&value)
        .ok()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// Whether `cookie` can be sent as the helper's first line: not empty, no
/// newline or NUL (the rest would reach the helper as the answer to its
/// first prompt), and with its newline within the 4096 bytes the helper
/// reads.
fn cookie_fits_one_line(cookie: &str) -> bool {
    !cookie.is_empty() && cookie.len() < 4096 && !cookie.bytes().any(|b| b == b'\n' || b == 0)
}

impl PolkitAgent {
    /// Resolves the session, serves the interface on `system` and registers
    /// with polkitd (now when it is on the bus, else when it appears).
    /// `prompt` gets every [`AuthRequest`]. Errors: `NoSession`, the path is
    /// already served on this connection. Registration failures come as
    /// [`PolkitAgentEvent::RegistrationFailed`].
    pub async fn register(
        system: &Bus,
        options: PolkitAgentOptions,
        prompt: impl FnMut(AuthRequest) + 'static,
    ) -> Result<PolkitAgent, Error> {
        let event_loop = EventLoop::current().ok_or_else(|| {
            Error::Dbus(hypertk_dbus::Error::Gone(String::from(
                "this thread has no event loop",
            )))
        })?;
        hypertk_dbus::zvariant::ObjectPath::try_from(options.object_path.as_str())
            .map_err(hypertk_dbus::Error::from)?;
        let session_id = session_of(system, &options).await?;
        let locale = locale_of(&options);

        let watch = NameWatch::new(system, POLKIT_NAME)?;
        wait_known(&watch).await;
        let (gate, gate_subscription) = SenderGate::follow(&watch);

        // The handler needs the agent that is built after the forwarder.
        let cell: Rc<OnceCell<Weak<AgentInner>>> = Rc::new(OnceCell::new());
        let target = cell.clone();
        let (forward, forward_registration) =
            hypertk_dbus::forwarder(&event_loop, move |request| {
                if let Some(inner) = target.get().and_then(Weak::upgrade) {
                    inner.handle(request);
                }
            })
            .map_err(|e| Error::Dbus(hypertk_dbus::Error::Gone(e.to_string())))?;
        let served = Served::new(
            system,
            &options.object_path,
            AgentInterface { gate, forward },
        )
        .await?;

        let environment = Rc::new(Environment {
            helper: options.helper.clone(),
            helper_socket: options.helper_socket.clone(),
            helper_env: options.helper_env.clone(),
            respond_to_authority: options.respond_to_authority,
            bus: system.clone(),
        });
        let inner = Rc::new(AgentInner {
            bus: system.clone(),
            options,
            locale,
            session_id,
            environment,
            state: RefCell::new(AgentState::default()),
            callbacks: Callbacks::new(),
            prompt: RefCell::new(Box::new(prompt)),
            registration: RefCell::new(None),
            _served: served,
            _forward: forward_registration,
            _watch: watch.clone(),
            subscriptions: RefCell::new(vec![gate_subscription]),
        });
        let _ = cell.set(Rc::downgrade(&inner));

        let weak = Rc::downgrade(&inner);
        let subscription = watch.subscribe(move |change| {
            if let Some(inner) = weak.upgrade() {
                inner.owner_changed(change.new_owner.clone());
            }
        });
        inner.subscriptions.borrow_mut().push(subscription);
        if let Some(owner) = watch.owner() {
            inner.start_registration(owner);
        }
        Ok(PolkitAgent { inner })
    }

    /// The session id registered for.
    pub fn session_id(&self) -> String {
        self.inner.session_id.clone()
    }

    /// Registered with the current polkitd.
    pub fn is_registered(&self) -> bool {
        self.inner.state.borrow().registered
    }

    /// The requests not finished yet, oldest first.
    pub fn pending(&self) -> Vec<AuthRequest> {
        let mut state = self.inner.state.borrow_mut();
        state.requests.retain(|request| !request.is_finished());
        state.requests.clone()
    }

    /// Registration changes, in order.
    pub fn subscribe(&self, callback: impl FnMut(&PolkitAgentEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl Drop for PolkitAgent {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.registration.borrow_mut().take();
        let (registered, requests) = {
            let mut state = inner.state.borrow_mut();
            (
                std::mem::replace(&mut state.registered, false),
                std::mem::take(&mut state.requests),
            )
        };
        for request in requests {
            request.cancel_by_daemon();
        }
        if registered && EventLoop::current().is_some() {
            let bus = inner.bus.clone();
            let subject = Subject::UnixSession {
                session_id: inner.session_id.clone(),
            }
            .to_dbus();
            let path = inner.options.object_path.clone();
            spawn_local(async move {
                if let Err(error) = bus
                    .call(
                        POLKIT_NAME,
                        AUTHORITY_PATH,
                        AUTHORITY_INTERFACE,
                        "UnregisterAuthenticationAgent",
                        &(subject, path.as_str()),
                    )
                    .await
                {
                    log::debug!("UnregisterAuthenticationAgent failed: {error}");
                }
            })
            .detach();
        }
    }
}

impl AgentInner {
    /// One request from the interface, on the main thread.
    fn handle(self: &Rc<Self>, request: Request) {
        match request {
            Request::Begin {
                action_id,
                message,
                icon_name,
                details,
                cookie,
                identities,
                reply,
            } => {
                self.forget_finished();
                if !cookie_fits_one_line(&cookie) {
                    log::warn!("BeginAuthentication with a malformed cookie; refused");
                    reply.send(Outcome::Failed(String::from(
                        "the cookie is not a single line of at most 4095 bytes",
                    )));
                    return;
                }
                let duplicate = self
                    .state
                    .borrow()
                    .requests
                    .iter()
                    .any(|request| !request.is_finished() && request.cookie() == cookie);
                if duplicate {
                    reply.send(Outcome::Failed(String::from(
                        "an authentication with that cookie is pending",
                    )));
                    return;
                }
                let identities = identities
                    .into_iter()
                    .map(|(kind, details)| {
                        let details: BTreeMap<String, OwnedValue> = details.into_iter().collect();
                        Identity::from_dbus(&kind, &details)
                    })
                    .collect();
                let begin = Begin {
                    action_id,
                    message,
                    icon_name,
                    details: details.into_iter().collect(),
                    cookie,
                    identities,
                };
                let request = AuthRequest::create(self.environment.clone(), begin, reply);
                self.state.borrow_mut().requests.push(request.clone());
                match self.prompt.try_borrow_mut() {
                    Ok(mut prompt) => prompt(request.clone()),
                    Err(_) => log::warn!("an authentication prompt was re-entered"),
                }
                request.start_default();
            }
            Request::Cancel { cookie, reply } => {
                self.forget_finished();
                let found = self
                    .state
                    .borrow()
                    .requests
                    .iter()
                    .find(|request| !request.is_finished() && request.cookie() == cookie)
                    .cloned();
                let known = found.is_some();
                if let Some(request) = found {
                    request.cancel_by_daemon();
                }
                reply.send(known);
            }
        }
    }

    /// Drops the requests that are over (the agent keeps no finished
    /// request, nor the callbacks the prompt subscribed to it).
    fn forget_finished(&self) {
        self.state
            .borrow_mut()
            .requests
            .retain(|request| !request.is_finished());
    }

    /// polkitd left or changed: what it knew about us is gone.
    fn lost(self: &Rc<Self>) {
        self.registration.borrow_mut().take();
        let (was, requests) = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::replace(&mut state.registered, false),
                std::mem::take(&mut state.requests),
            )
        };
        for request in requests {
            request.cancel_by_daemon();
        }
        if was {
            self.callbacks.emit(&PolkitAgentEvent::Unregistered);
        }
    }

    fn owner_changed(self: &Rc<Self>, owner: Option<String>) {
        self.lost();
        if let Some(owner) = owner {
            self.start_registration(owner);
        }
    }

    /// Registers with the polkitd owned by `owner` (replacing a running
    /// attempt).
    fn start_registration(self: &Rc<Self>, owner: String) {
        let weak = Rc::downgrade(self);
        let bus = self.bus.clone();
        let subject = Subject::UnixSession {
            session_id: self.session_id.clone(),
        }
        .to_dbus();
        let locale = self.locale.clone();
        let path = self.options.object_path.clone();
        let task = spawn_local(async move {
            let result = bus
                .call(
                    POLKIT_NAME,
                    AUTHORITY_PATH,
                    AUTHORITY_INTERFACE,
                    "RegisterAuthenticationAgent",
                    &(subject, locale.as_str(), path.as_str()),
                )
                .await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            match result {
                Ok(_) => {
                    inner.state.borrow_mut().registered = true;
                    inner.callbacks.emit(&PolkitAgentEvent::Registered(owner));
                }
                Err(error) => {
                    log::warn!("registering the polkit agent failed: {error}");
                    inner
                        .callbacks
                        .emit(&PolkitAgentEvent::RegistrationFailed(error.to_string()));
                }
            }
        });
        *self.registration.borrow_mut() = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_are_polkits() {
        let options = PolkitAgentOptions::default();
        assert_eq!(options.object_path, DEFAULT_AGENT_PATH);
        assert_eq!(options.helper, PathBuf::from(DEFAULT_HELPER));
        assert_eq!(
            options.helper_socket,
            Some(PathBuf::from(DEFAULT_HELPER_SOCKET))
        );
        assert!(options.helper_env.is_empty());
        assert!(!options.respond_to_authority);
        assert_eq!(options.session_id, None);
    }

    #[test]
    fn the_helper_inherits_the_three_locale_variables() {
        let environment: HashMap<&str, OsString> = HashMap::from([
            ("LANG", OsString::from("en_GB.UTF-8")),
            ("LC_MESSAGES", OsString::new()),
            ("LC_ALL", OsString::from("de_DE.UTF-8")),
            ("HOME", OsString::from("/nowhere")),
            ("LANGUAGE", OsString::from("pl:en")),
        ]);
        let inherited = inherited_helper_env(&|name| environment.get(name).cloned());
        assert_eq!(
            inherited,
            [
                (OsString::from("LANG"), OsString::from("en_GB.UTF-8")),
                (OsString::from("LANGUAGE"), OsString::from("pl:en")),
                (OsString::from("LC_MESSAGES"), OsString::new()),
            ]
        );
        assert!(inherited_helper_env(&|_| None).is_empty());
    }

    #[test]
    fn the_locale_option_wins_over_the_environment() {
        let options = PolkitAgentOptions {
            locale: Some(String::from("de_DE.UTF-8")),
            ..PolkitAgentOptions::default()
        };
        assert_eq!(locale_of(&options), "de_DE.UTF-8");
    }

    #[test]
    fn cookies_must_fit_one_line() {
        assert!(cookie_fits_one_line("3-a1b2c3-1-4d5e6f"));
        assert!(!cookie_fits_one_line(""));
        assert!(!cookie_fits_one_line("cookie\nright-password"));
        assert!(!cookie_fits_one_line("cookie\0"));
        assert!(cookie_fits_one_line(&"c".repeat(4095)));
        assert!(!cookie_fits_one_line(&"c".repeat(4096)));
    }

    #[test]
    fn error_replies_carry_polkits_names() {
        assert_eq!(
            AgentError::cancelled().name.as_str(),
            "org.freedesktop.PolicyKit1.Error.Cancelled"
        );
        assert_eq!(
            AgentError::failed("x").name.as_str(),
            "org.freedesktop.PolicyKit1.Error.Failed"
        );
        // A refused call keeps the standard name.
        let refused = AgentError::from(zbus::fdo::Error::AccessDenied(String::from("no")));
        assert_eq!(
            refused.name.as_str(),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
    }

    /// The variables of a fake environment, for the lookups above.
    fn variables(list: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            list.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    /// The order of `session_of`: the option, logind's session of the
    /// process, then `XDG_SESSION_ID`.
    #[test]
    fn the_session_comes_from_the_option_then_logind_then_the_environment() {
        let env = variables(&[("XDG_SESSION_ID", "c9")]);
        let mut options = PolkitAgentOptions::default();
        // logind's session of the process wins over an inherited variable.
        assert_eq!(
            choose_session(&options, Some(String::from("c3")), &env).as_deref(),
            Some("c3")
        );
        // Without an answer from logind: the variable.
        assert_eq!(choose_session(&options, None, &env).as_deref(), Some("c9"));
        // The option wins over both.
        options.session_id = Some(String::from("c2"));
        assert_eq!(
            choose_session(&options, Some(String::from("c3")), &env).as_deref(),
            Some("c2")
        );
        // An empty option, answer or variable counts as unset.
        options.session_id = Some(String::new());
        assert_eq!(
            choose_session(&options, Some(String::new()), &env).as_deref(),
            Some("c9")
        );
        let empty = variables(&[("XDG_SESSION_ID", "")]);
        assert_eq!(choose_session(&options, None, &empty), None);
        options.session_id = None;
        assert_eq!(choose_session(&options, None, &variables(&[])), None);
    }

    /// The locale is the first non-empty of `LC_ALL`, `LC_MESSAGES`,
    /// `LANG` (`locale(7)`'s precedence), else `C`.
    #[test]
    fn the_locale_follows_the_precedence_of_the_variables() {
        let options = PolkitAgentOptions::default();
        let all = variables(&[
            ("LC_ALL", "pl_PL.UTF-8"),
            ("LC_MESSAGES", "de_DE.UTF-8"),
            ("LANG", "en_GB.UTF-8"),
        ]);
        assert_eq!(locale_in(&options, &all), "pl_PL.UTF-8");
        let skipped = variables(&[
            ("LC_ALL", ""),
            ("LC_MESSAGES", "de_DE.UTF-8"),
            ("LANG", "en_GB.UTF-8"),
        ]);
        assert_eq!(locale_in(&options, &skipped), "de_DE.UTF-8");
        assert_eq!(
            locale_in(&options, &variables(&[("LANG", "en_GB.UTF-8")])),
            "en_GB.UTF-8"
        );
        assert_eq!(locale_in(&options, &variables(&[])), "C");
    }
}
