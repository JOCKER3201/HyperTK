//! HyperTK, no upstream counterpart: NetworkManager's secret agent,
//! written from the installed `org.freedesktop.NetworkManager.SecretAgent.xml`
//! and `org.freedesktop.NetworkManager.AgentManager.xml`, the flag values of
//! NetworkManager's D-Bus API reference (`NMSecretAgentGetSecretsFlags`,
//! `NMSecretAgentCapabilities`) and its secret agent error names, and
//! `nm-settings-dbus(5)` for the setting keys.
//!
//! **Serving and registering.** The agent serves
//! `org.freedesktop.NetworkManager.SecretAgent` at
//! [`SECRET_AGENT_PATH`] (the path the interface description prescribes)
//! with [`hypertk_dbus::Served`] and a [`hypertk_dbus::Forwarder`], and calls
//! `AgentManager.RegisterWithCapabilities(identifier, capabilities)` at
//! `/org/freedesktop/NetworkManager/AgentManager`. NetworkManager knows the
//! agent by the caller's unique name and the identifier; when
//! NetworkManager's name gets a new owner (a restart) the agent registers
//! again ([`AgentEvent::Registered`] each time). Dropping the agent calls
//! `Unregister()` (not awaited) and removes the interface.
//!
//! **Sender check.** Every method first checks the caller with a
//! [`hypertk_dbus::SenderGate`] following `org.freedesktop.NetworkManager`:
//! anyone else gets `org.freedesktop.DBus.Error.AccessDenied`.
//!
//! **GetSecrets.**
//! - Without `ALLOW_INTERACTION` in the flags the agent has nothing to give
//!   (it stores no secrets): it answers `NoSecrets` at once and does not
//!   call the prompt.
//! - Otherwise it builds a [`SecretRequest`] and calls the prompt callback
//!   with it; the caller answers later ([`SecretRequest::respond`],
//!   [`SecretRequest::cancel`]); a request dropped unanswered counts as
//!   `cancel`. `REQUEST_NEW` means the secret NetworkManager had was wrong
//!   (the dialog says so).
//! - `CancelGetSecrets(path, setting)` cancels the pending request with the
//!   same connection path and setting name: its `on_cancel` callbacks run,
//!   later answers are ignored, and `GetSecrets` is answered with
//!   `AgentCanceled`.
//! - Replies: `respond` → the secrets map (below); `cancel` →
//!   `org.freedesktop.NetworkManager.SecretAgent.UserCanceled`; no
//!   interaction allowed → `...NoSecrets`; cancelled by NetworkManager →
//!   `...AgentCanceled`; a setting the agent cannot ask for → `...NoSecrets`.
//!
//! **Fields by setting** (what [`SecretRequest::fields`] lists and the reply
//! contains):
//! - `802-11-wireless-security` with `key-mgmt` `wpa-psk` or `sae`: `psk`
//!   ([`SecretKind::WifiPsk`]); `none` (WEP): `wep-key<N>` with N the
//!   setting's `wep-tx-keyidx` (default 0) ([`SecretKind::WifiWep`]);
//!   `ieee8021x` with `auth-alg` `leap`: `leap-password`.
//! - `802-1x`: `identity` (not secret, prefilled from the setting) and
//!   `password` ([`SecretKind::Enterprise`]).
//! - `vpn`: one field per hint that does not start with `x-vpn-message:`
//!   (those hints' texts become [`SecretKind::Vpn`]'s messages); without
//!   hints, `password`. The reply is `{"vpn": {"secrets": <a{ss}>}}`.
//! - `wireguard`: `private-key` ([`SecretKind::WireGuard`]).
//! - Others: `NoSecrets` without a prompt.
//!
//! Replies to every other setting carry `{setting: {key: <s>}}` for the
//! answered keys (`identity` included for `802-1x`).
//!
//! **SaveSecrets, DeleteSecrets**: the agent keeps no secrets (they are
//! system-owned, saved by NetworkManager): both answer success and change
//! nothing.
//!
//! Secrets live in [`Secret`]s and in the reply message only; they are never
//! logged.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Registration, Subscription, sleep, spawn_local, yield_now};
use hypertk_dbus::zvariant::{OwnedObjectPath, OwnedValue, Str};
use hypertk_dbus::{Bus, Forwarder, NameWatch, Reply, Secret, SenderGate, Served, forwarder};
use zbus::message::Header;

use crate::error::Error;
use crate::manager::NM_BUS_NAME;
use crate::manager::callbacks::Callbacks;
use crate::settings::{ConnectionSettings, SecretText, SettingsMap, WipeQueue};

/// How long [`SecretAgent::register`] waits for the bus to say who owns
/// NetworkManager's name.
const OWNER_WAIT: Duration = Duration::from_secs(5);

/// Where the agent serves its interface.
pub const SECRET_AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
/// The AgentManager object.
pub const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";

/// The error names of the agent's replies (NetworkManager's
/// `NMSecretAgentError`).
pub const ERROR_USER_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.UserCanceled";
/// `...SecretAgent.AgentCanceled`: NetworkManager cancelled the request.
pub const ERROR_AGENT_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled";
/// `...SecretAgent.NoSecrets`: the agent has no secrets to give.
pub const ERROR_NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
/// `...SecretAgent.InvalidConnection`: the connection is not one the agent can handle.
pub const ERROR_INVALID_CONNECTION: &str =
    "org.freedesktop.NetworkManager.SecretAgent.InvalidConnection";

/// `NMSecretAgentGetSecretsFlags`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct GetSecretsFlags(pub u32);

impl GetSecretsFlags {
    /// 0: no flags.
    pub const NONE: GetSecretsFlags = GetSecretsFlags(0);
    /// 0x1: the agent may ask the user.
    pub const ALLOW_INTERACTION: GetSecretsFlags = GetSecretsFlags(0x1);
    /// 0x2: the secrets NetworkManager had were wrong; ask for new ones.
    pub const REQUEST_NEW: GetSecretsFlags = GetSecretsFlags(0x2);
    /// 0x4: the user asked for the activation.
    pub const USER_REQUESTED: GetSecretsFlags = GetSecretsFlags(0x4);
    /// 0x8: WPS push-button is active.
    pub const WPS_PBC_ACTIVE: GetSecretsFlags = GetSecretsFlags(0x8);
    /// 0x40000000
    pub const NO_ERRORS: GetSecretsFlags = GetSecretsFlags(0x4000_0000);
    /// 0x80000000
    pub const ONLY_SYSTEM: GetSecretsFlags = GetSecretsFlags(0x8000_0000);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: GetSecretsFlags) -> bool {
        self.0 & other.0 == other.0
    }
}

/// `NMSecretAgentCapabilities`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct AgentCapabilities(pub u32);

impl AgentCapabilities {
    /// 0: no capabilities.
    pub const NONE: AgentCapabilities = AgentCapabilities(0);
    /// 0x1: the agent takes VPN hints (the secret names) in `GetSecrets`.
    pub const VPN_HINTS: AgentCapabilities = AgentCapabilities(0x1);
}

/// How the agent registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretAgentOptions {
    /// The identifier NetworkManager knows the agent by (reverse domain
    /// name, e.g. `org.hyperde.shell`).
    pub identifier: String,
    /// Default: `VPN_HINTS`.
    pub capabilities: AgentCapabilities,
}

impl Default for SecretAgentOptions {
    fn default() -> SecretAgentOptions {
        SecretAgentOptions {
            identifier: String::from("org.hypertk.SecretAgent"),
            capabilities: AgentCapabilities::VPN_HINTS,
        }
    }
}

/// What a request asks for (for the dialog's wording).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretKind {
    /// A WPA/WPA2 pre-shared key or WPA3 (SAE) password of this SSID.
    WifiPsk {
        /// The SSID.
        ssid: String,
    },
    /// A WEP key (`wep-key<index>`) of this SSID.
    WifiWep {
        /// The SSID.
        ssid: String,
        /// The index of the key (0 to 3).
        index: u32,
    },
    /// The LEAP password of this SSID.
    WifiLeap {
        /// The SSID.
        ssid: String,
    },
    /// 802.1X: identity and password (the SSID for Wi-Fi profiles).
    Enterprise {
        /// The SSID, or `None` for a wired profile.
        ssid: Option<String>,
    },
    /// A VPN plugin's secrets; `messages` are the `x-vpn-message:` hints'
    /// texts (the server's prompts).
    Vpn {
        /// The VPN plugin's service type (`vpn.service-type`).
        service_type: String,
        /// The texts of the `x-vpn-message:` hints.
        messages: Vec<String>,
    },
    /// A WireGuard private key.
    WireGuard,
}

/// One field of the dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretField {
    /// The setting key the answer goes to (`psk`, `password`, ...).
    pub key: String,
    /// Shown masked (false only for `identity`).
    pub is_secret: bool,
    /// The current value of a non-secret field (`identity`), for prefilling.
    pub value: Option<String>,
}

/// How often the sweep of answered requests' secrets tries, and how long it
/// waits between two tries (zbus encodes a reply within a few turns of the
/// loop).
const SWEEP_TRIES: u32 = 40;
const SWEEP_INTERVAL: Duration = Duration::from_millis(25);

/// The `AgentManager` interface's name.
const AGENT_MANAGER_INTERFACE: &str = "org.freedesktop.NetworkManager.AgentManager";
/// The `x-vpn-message:` hint prefix.
const VPN_MESSAGE_PREFIX: &str = "x-vpn-message:";

/// One pending `GetSecrets` call. `!Send`; answered once; dropping it
/// unanswered cancels it (`UserCanceled`).
pub struct SecretRequest {
    shared: Rc<RequestShared>,
}

/// What a request carries and the state of its answer.
struct RequestShared {
    agent: Weak<AgentInner>,
    id: u64,
    connection_path: String,
    connection: ConnectionSettings,
    setting_name: String,
    hints: Vec<String>,
    flags: GetSecretsFlags,
    kind: SecretKind,
    fields: Vec<SecretField>,
    state: RefCell<RequestState>,
}

struct RequestState {
    /// The reply of the waiting `GetSecrets` call; taken when answered.
    reply: Option<Reply<Outcome>>,
    /// NetworkManager (or a newer request) cancelled it.
    canceled: bool,
    cancel_callbacks: Vec<Box<dyn FnOnce()>>,
}

/// How a `GetSecrets` call ends (the interface turns it into a reply).
enum Outcome {
    Secrets(SettingsMap),
    UserCanceled,
    AgentCanceled,
    NoSecrets,
}

impl RequestShared {
    /// Answers the call once; a second answer, or one after a cancellation,
    /// is ignored.
    fn answer(&self, outcome: Outcome) {
        let reply = self.state.borrow_mut().reply.take();
        let Some(reply) = reply else { return };
        if let Some(agent) = self.agent.upgrade() {
            agent.forget(self);
        }
        reply.send(outcome);
    }

    /// NetworkManager cancelled the request (or the agent is going away):
    /// `AgentCanceled`, and the dialog's `on_cancel` callbacks run.
    fn cancel_by_manager(&self) {
        let (reply, callbacks) = {
            let mut state = self.state.borrow_mut();
            if state.canceled {
                return;
            }
            state.canceled = true;
            (
                state.reply.take(),
                std::mem::take(&mut state.cancel_callbacks),
            )
        };
        if let Some(reply) = reply {
            if let Some(agent) = self.agent.upgrade() {
                agent.forget(self);
            }
            reply.send(Outcome::AgentCanceled);
        }
        for callback in callbacks {
            callback();
        }
    }
}

impl SecretRequest {
    /// `connection_path`.
    pub fn connection_path(&self) -> &str {
        &self.shared.connection_path
    }

    /// The connection settings NetworkManager sent (no secrets).
    pub fn connection(&self) -> &ConnectionSettings {
        &self.shared.connection
    }

    /// `connection.id` of those settings.
    pub fn connection_id(&self) -> String {
        self.shared.connection.id().unwrap_or_default()
    }

    /// `setting_name`.
    pub fn setting_name(&self) -> &str {
        &self.shared.setting_name
    }

    /// `hints`.
    pub fn hints(&self) -> &[String] {
        &self.shared.hints
    }

    /// `flags`.
    pub fn flags(&self) -> GetSecretsFlags {
        self.shared.flags
    }

    /// The secret was asked for before and was wrong (`REQUEST_NEW`).
    pub fn is_retry(&self) -> bool {
        self.flags().contains(GetSecretsFlags::REQUEST_NEW)
    }

    /// What is asked for.
    pub fn kind(&self) -> &SecretKind {
        &self.shared.kind
    }

    /// The fields to ask for, in order (module docs).
    pub fn fields(&self) -> &[SecretField] {
        &self.shared.fields
    }

    /// Answers with values for the fields' keys (keys not in `fields` are
    /// ignored; a missing key is left out of the reply). Ignored after a
    /// cancellation by NetworkManager.
    pub fn respond(self, values: Vec<(String, Secret)>) {
        let shared = &self.shared;
        let answered: Vec<(&SecretField, &Secret)> = shared
            .fields
            .iter()
            .filter_map(|field| {
                values
                    .iter()
                    .find(|(key, _)| *key == field.key)
                    .map(|(_, secret)| (field, secret))
            })
            .collect();
        // Every secret goes into the reply as a variant that shares its
        // buffer with a guard (see `SecretText`); the guards are wiped once
        // zbus has encoded the reply and let go of it.
        let (map, guards) = secrets_reply(&shared.setting_name, &answered);
        shared.answer(Outcome::Secrets(map));
        match shared.agent.upgrade() {
            Some(agent) => agent.keep_for_wipe(guards),
            // No agent to sweep later: the guards wipe what they can now.
            None => drop(guards),
        }
    }

    /// The user dismissed the dialog: `UserCanceled`.
    pub fn cancel(self) {
        self.shared.answer(Outcome::UserCanceled);
    }

    /// NetworkManager cancelled the request (`CancelGetSecrets`).
    pub fn is_canceled(&self) -> bool {
        self.shared.state.borrow().canceled
    }

    /// Runs `callback` once when NetworkManager cancels the request (at
    /// once when it already has); the dialog closes.
    pub fn on_cancel(&self, callback: impl FnOnce() + 'static) {
        let canceled = {
            let mut state = self.shared.state.borrow_mut();
            if !state.canceled {
                state.cancel_callbacks.push(Box::new(callback));
                return;
            }
            true
        };
        if canceled {
            callback();
        }
    }
}

impl Drop for SecretRequest {
    fn drop(&mut self) {
        // Dropped unanswered: the user went away.
        self.shared.answer(Outcome::UserCanceled);
    }
}

impl std::fmt::Debug for SecretRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRequest")
            .field("connection_path", &self.shared.connection_path)
            .field("setting_name", &self.shared.setting_name)
            .field("kind", &self.shared.kind)
            .finish_non_exhaustive()
    }
}

/// What a request asks for and the fields to show, from the setting that
/// needs secrets; `None` for a setting the agent cannot ask for.
fn describe(
    connection: &ConnectionSettings,
    setting: &str,
    hints: &[String],
) -> Option<(SecretKind, Vec<SecretField>)> {
    let secret = |key: &str| SecretField {
        key: key.to_owned(),
        is_secret: true,
        value: None,
    };
    let ssid = || {
        connection
            .ssid()
            .map(|ssid| String::from_utf8_lossy(&ssid).into_owned())
    };
    match setting {
        "802-11-wireless-security" => {
            let ssid_text = ssid().unwrap_or_default();
            match connection.key_mgmt().as_deref() {
                Some("wpa-psk" | "sae") => {
                    Some((SecretKind::WifiPsk { ssid: ssid_text }, vec![secret("psk")]))
                }
                Some("none") => {
                    let index = connection
                        .get_u64(setting, "wep-tx-keyidx")
                        .and_then(|index| u32::try_from(index).ok())
                        .unwrap_or(0);
                    Some((
                        SecretKind::WifiWep {
                            ssid: ssid_text,
                            index,
                        },
                        vec![secret(&format!("wep-key{index}"))],
                    ))
                }
                Some("ieee8021x")
                    if connection.get_str(setting, "auth-alg").as_deref() == Some("leap") =>
                {
                    Some((
                        SecretKind::WifiLeap { ssid: ssid_text },
                        vec![secret("leap-password")],
                    ))
                }
                _ => None,
            }
        }
        "802-1x" => Some((
            SecretKind::Enterprise { ssid: ssid() },
            vec![
                SecretField {
                    key: String::from("identity"),
                    is_secret: false,
                    value: connection.get_str("802-1x", "identity"),
                },
                secret("password"),
            ],
        )),
        "vpn" => {
            let mut messages = Vec::new();
            let mut fields = Vec::new();
            for hint in hints {
                match hint.strip_prefix(VPN_MESSAGE_PREFIX) {
                    Some(message) => messages.push(message.to_owned()),
                    None => fields.push(secret(hint)),
                }
            }
            if fields.is_empty() {
                fields.push(secret("password"));
            }
            Some((
                SecretKind::Vpn {
                    service_type: connection.vpn_service_type().unwrap_or_default(),
                    messages,
                },
                fields,
            ))
        }
        "wireguard" => Some((SecretKind::WireGuard, vec![secret("private-key")])),
        _ => None,
    }
}

/// The reply of `GetSecrets` for the answered fields of `setting_name`: each
/// secret is a string variant (for `vpn`, a string of the `a{ss}` under
/// `secrets`) that shares its buffer with one of the returned guards, so that
/// the guards can overwrite what zbus was given once it lets go.
fn secrets_reply(
    setting_name: &str,
    answered: &[(&SecretField, &Secret)],
) -> (SettingsMap, Vec<SecretText>) {
    let mut guards: Vec<SecretText> = Vec::with_capacity(answered.len());
    let mut keys: std::collections::BTreeMap<String, OwnedValue> = Default::default();
    if setting_name == "vpn" {
        let mut secrets: HashMap<String, Str<'static>> = HashMap::new();
        for (field, secret) in answered {
            let text = SecretText::new(secret.expose());
            secrets.insert(field.key.clone(), text.shared_str());
            guards.push(text);
        }
        keys.insert(String::from("secrets"), OwnedValue::from(secrets));
    } else {
        for (field, secret) in answered {
            let text = SecretText::new(secret.expose());
            keys.insert(field.key.clone(), text.value());
            guards.push(text);
        }
    }
    let mut map = SettingsMap::new();
    map.insert(setting_name.to_owned(), keys);
    (map, guards)
}

// ---- the served interface -------------------------------------------------

/// What `GetSecrets` brings to the main thread.
struct GetCall {
    connection: SettingsMap,
    connection_path: String,
    setting_name: String,
    hints: Vec<String>,
    flags: u32,
}

/// What the interface forwards to the main thread.
enum Request {
    Get(Box<GetCall>, Reply<Outcome>),
    Cancel(String, String),
}

/// The errors of the agent's replies.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    #[zbus(name = "NetworkManager.SecretAgent.UserCanceled")]
    UserCanceled(String),
    #[zbus(name = "NetworkManager.SecretAgent.AgentCanceled")]
    AgentCanceled(String),
    #[zbus(name = "NetworkManager.SecretAgent.NoSecrets")]
    NoSecrets(String),
    #[zbus(name = "DBus.Error.AccessDenied")]
    AccessDenied(String),
}

/// The served `org.freedesktop.NetworkManager.SecretAgent`: `Send + Sync`,
/// keeps no `Rc` state; everything happens on the main thread through the
/// forwarder.
struct AgentInterface {
    gate: SenderGate,
    forward: Forwarder<Request>,
}

impl AgentInterface {
    /// Refuses a caller that is not NetworkManager.
    fn check(&self, header: &Header<'_>) -> Result<(), AgentError> {
        self.gate.check(header).map_err(|error| match error {
            zbus::fdo::Error::AccessDenied(text) => AgentError::AccessDenied(text),
            other => AgentError::ZBus(other.into()),
        })
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl AgentInterface {
    async fn get_secrets(
        &self,
        connection: SettingsMap,
        connection_path: OwnedObjectPath,
        setting_name: String,
        hints: Vec<String>,
        flags: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SettingsMap, AgentError> {
        let allowed = self.check(&header);
        drop(header);
        allowed?;
        let call = GetCall {
            connection,
            connection_path: connection_path.as_str().to_owned(),
            setting_name,
            hints,
            flags,
        };
        let outcome = self
            .forward
            .call(|reply| Request::Get(Box::new(call), reply))
            .await
            .map_err(|_| AgentError::AgentCanceled(String::from("the agent is gone")))?;
        match outcome {
            Outcome::Secrets(secrets) => Ok(secrets),
            Outcome::UserCanceled => Err(AgentError::UserCanceled(String::from(
                "the user canceled the request",
            ))),
            Outcome::AgentCanceled => Err(AgentError::AgentCanceled(String::from(
                "the request was canceled",
            ))),
            Outcome::NoSecrets => Err(AgentError::NoSecrets(String::from(
                "the agent has no secrets to give",
            ))),
        }
    }

    async fn cancel_get_secrets(
        &self,
        connection_path: OwnedObjectPath,
        setting_name: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        let allowed = self.check(&header);
        drop(header);
        allowed?;
        // No answer is needed; the request order of the channel is kept.
        drop(self.forward.send(Request::Cancel(
            connection_path.as_str().to_owned(),
            setting_name,
        )));
        Ok(())
    }

    async fn save_secrets(
        &self,
        _connection: SettingsMap,
        _connection_path: OwnedObjectPath,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        // The agent keeps no secrets: NetworkManager saves them itself.
        let allowed = self.check(&header);
        drop(header);
        allowed
    }

    async fn delete_secrets(
        &self,
        _connection: SettingsMap,
        _connection_path: OwnedObjectPath,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        let allowed = self.check(&header);
        drop(header);
        allowed
    }
}

// ---- the agent ------------------------------------------------------------

/// The registration changes of the agent.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// Registered with the NetworkManager instance of this unique name.
    Registered(String),
    /// NetworkManager left the bus (the agent registers again when it
    /// comes back).
    Unregistered,
    /// A registration call failed (logged too).
    RegistrationFailed(String),
}

/// The agent's state on the main thread.
struct AgentInner {
    bus: Bus,
    options: SecretAgentOptions,
    prompt: RefCell<Box<dyn FnMut(SecretRequest)>>,
    pending: RefCell<HashMap<(String, String), Rc<RequestShared>>>,
    next_id: Cell<u64>,
    /// NetworkManager is registered with this agent.
    registered: Cell<bool>,
    /// The NetworkManager owner the agent is registered with (or is
    /// registering with right now).
    owner: RefCell<Option<String>>,
    events: Rc<Callbacks<AgentEvent>>,
    /// The guards of the secrets of answered requests, wiped as soon as
    /// zbus has let go of the replies.
    spent: WipeQueue,
    /// A task is sweeping `spent`.
    sweeping: Cell<bool>,
    me: Weak<AgentInner>,
}

impl AgentInner {
    /// Takes a finished request out of the pending list (when it is still
    /// the one stored for its key).
    fn forget(&self, request: &RequestShared) {
        let key = (
            request.connection_path.clone(),
            request.setting_name.clone(),
        );
        let mut pending = self.pending.borrow_mut();
        if pending
            .get(&key)
            .is_some_and(|stored| stored.id == request.id)
        {
            pending.remove(&key);
        }
    }

    /// Takes over the guards of an answered request and wipes them when
    /// zbus has finished with the reply: it holds the secrets' buffers until
    /// it has encoded the message, so a task tries again a few times
    /// ([`SWEEP_TRIES`] every [`SWEEP_INTERVAL`]); what is still shared
    /// then is wiped by the next answer's sweep or when the agent goes.
    fn keep_for_wipe(&self, guards: Vec<SecretText>) {
        self.spent.push(guards);
        if self.sweeping.replace(true) {
            return;
        }
        let weak = self.me.clone();
        spawn_local(async move {
            for _ in 0..SWEEP_TRIES {
                sleep(SWEEP_INTERVAL).await;
                let Some(inner) = weak.upgrade() else { return };
                if inner.spent.sweep() == 0 {
                    break;
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.sweeping.set(false);
            }
        })
        .detach();
    }

    fn handle(&self, request: Request) {
        match request {
            Request::Get(call, reply) => self.handle_get(*call, reply),
            Request::Cancel(path, setting) => {
                let request = self.pending.borrow_mut().remove(&(path, setting));
                if let Some(request) = request {
                    request.cancel_by_manager();
                }
            }
        }
    }

    fn handle_get(&self, call: GetCall, reply: Reply<Outcome>) {
        let flags = GetSecretsFlags(call.flags);
        if !flags.contains(GetSecretsFlags::ALLOW_INTERACTION) {
            reply.send(Outcome::NoSecrets);
            return;
        }
        let connection = ConnectionSettings::from_map(call.connection);
        let Some((kind, fields)) = describe(&connection, &call.setting_name, &call.hints) else {
            reply.send(Outcome::NoSecrets);
            return;
        };
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let key = (call.connection_path.clone(), call.setting_name.clone());
        let shared = Rc::new(RequestShared {
            agent: self.me.clone(),
            id,
            connection_path: call.connection_path,
            connection,
            setting_name: call.setting_name,
            hints: call.hints,
            flags,
            kind,
            fields,
            state: RefCell::new(RequestState {
                reply: Some(reply),
                canceled: false,
                cancel_callbacks: Vec::new(),
            }),
        });
        // A second request for the same setting replaces the first.
        let replaced = self.pending.borrow_mut().insert(key, shared.clone());
        if let Some(replaced) = replaced {
            replaced.cancel_by_manager();
        }
        let request = SecretRequest { shared };
        match self.prompt.try_borrow_mut() {
            Ok(mut prompt) => prompt(request),
            Err(_) => {
                log::warn!("the secret prompt was re-entered; the request is canceled");
                request.cancel();
            }
        }
    }

    /// Cancels every pending request (NetworkManager is gone).
    fn cancel_all(&self) {
        let pending: Vec<Rc<RequestShared>> = self
            .pending
            .borrow_mut()
            .drain()
            .map(|(_, request)| request)
            .collect();
        for request in pending {
            request.cancel_by_manager();
        }
    }

    /// The owner of NetworkManager's name changed.
    fn owner_changed(&self, new_owner: Option<String>) {
        match new_owner {
            None => {
                self.owner.borrow_mut().take();
                self.cancel_all();
                if self.registered.replace(false) {
                    self.events.emit(&AgentEvent::Unregistered);
                }
            }
            Some(owner) => {
                if self.owner.borrow().as_deref() == Some(owner.as_str()) {
                    return;
                }
                let weak = self.me.clone();
                spawn_local(async move {
                    if let Some(inner) = weak.upgrade() {
                        inner.register_with(owner, true).await;
                    }
                })
                .detach();
            }
        }
    }

    /// Calls `RegisterWithCapabilities` on this NetworkManager instance.
    /// `announce` emits the event at once (otherwise the caller does).
    async fn register_with(&self, owner: String, announce: bool) -> bool {
        *self.owner.borrow_mut() = Some(owner.clone());
        let result = self
            .bus
            .call(
                NM_BUS_NAME,
                AGENT_MANAGER_PATH,
                AGENT_MANAGER_INTERFACE,
                "RegisterWithCapabilities",
                &(
                    self.options.identifier.as_str(),
                    self.options.capabilities.0,
                ),
            )
            .await;
        // NetworkManager may have gone or changed while the call ran.
        if self.owner.borrow().as_deref() != Some(owner.as_str()) {
            return false;
        }
        match result {
            Ok(_) => {
                self.registered.set(true);
                if announce {
                    self.events.emit(&AgentEvent::Registered(owner));
                }
                true
            }
            Err(error) => {
                log::warn!("registering the secret agent failed: {error}");
                self.owner.borrow_mut().take();
                self.events
                    .emit(&AgentEvent::RegistrationFailed(error.to_string()));
                false
            }
        }
    }
}

/// The secret agent. `!Send`; dropping it unregisters.
pub struct SecretAgent {
    inner: Rc<AgentInner>,
    _served: Served<AgentInterface>,
    _forwarding: Registration,
    _gate: Subscription,
    _owner_changes: Subscription,
    _watch: NameWatch,
}

impl SecretAgent {
    /// Serves the interface on `system` and registers with NetworkManager
    /// (now when it is on the bus, else when it appears). `prompt` gets
    /// every request that needs the user. Errors: the path is already
    /// served on this connection, the bus refuses the match rule.
    /// Registration failures do not fail this call: they come as
    /// [`AgentEvent::RegistrationFailed`].
    ///
    /// When NetworkManager is on the bus the agent is registered when this
    /// returns ([`SecretAgent::is_registered`]); that first
    /// [`AgentEvent::Registered`] is emitted on the loop's next turn, so a
    /// subscriber added right after this call still gets it.
    pub async fn register(
        system: &Bus,
        options: SecretAgentOptions,
        prompt: impl FnMut(SecretRequest) + 'static,
    ) -> Result<SecretAgent, Error> {
        let event_loop = EventLoop::current().ok_or(Error::Unavailable)?;
        let watch = NameWatch::new(system, NM_BUS_NAME)?;
        // The first answer of the bus about the owner.
        let mut waited = Duration::ZERO;
        while !watch.is_known() && waited < OWNER_WAIT {
            sleep(Duration::from_millis(2)).await;
            waited += Duration::from_millis(2);
        }
        let (gate, gate_subscription) = SenderGate::follow(&watch);
        let inner = Rc::new_cyclic(|me| AgentInner {
            bus: system.clone(),
            options,
            prompt: RefCell::new(Box::new(prompt)),
            pending: RefCell::new(HashMap::new()),
            next_id: Cell::new(1),
            registered: Cell::new(false),
            owner: RefCell::new(None),
            events: Callbacks::new(),
            spent: WipeQueue::default(),
            sweeping: Cell::new(false),
            me: me.clone(),
        });
        let weak = Rc::downgrade(&inner);
        let (forward, forwarding) = forwarder(&event_loop, move |request| {
            if let Some(inner) = weak.upgrade() {
                inner.handle(request);
            }
        })
        .map_err(|error| Error::from(zbus::Error::from(error)))?;
        let served =
            Served::new(system, SECRET_AGENT_PATH, AgentInterface { gate, forward }).await?;
        let seen = watch.owner();
        if let Some(owner) = seen.clone()
            && inner.register_with(owner.clone(), false).await
        {
            // Announced on the next turn, for a subscriber that is added
            // right after this call.
            let weak = Rc::downgrade(&inner);
            spawn_local(async move {
                yield_now().await;
                if let Some(inner) = weak.upgrade()
                    && inner.owner.borrow().as_deref() == Some(owner.as_str())
                {
                    inner.events.emit(&AgentEvent::Registered(owner));
                }
            })
            .detach();
        }
        let weak = Rc::downgrade(&inner);
        let owner_changes = watch.subscribe(move |change| {
            if let Some(inner) = weak.upgrade() {
                inner.owner_changed(change.new_owner.clone());
            }
        });
        // An owner that changed before the subscription existed.
        let now = watch.owner();
        if now != seen {
            inner.owner_changed(now);
        }
        Ok(SecretAgent {
            inner,
            _served: served,
            _forwarding: forwarding,
            _gate: gate_subscription,
            _owner_changes: owner_changes,
            _watch: watch,
        })
    }

    /// Registered with the current NetworkManager.
    pub fn is_registered(&self) -> bool {
        self.inner.registered.get()
    }

    /// Registration changes, in order.
    pub fn subscribe(&self, callback: impl FnMut(&AgentEvent) + 'static) -> Subscription {
        self.inner.events.subscribe(callback)
    }
}

impl Drop for SecretAgent {
    fn drop(&mut self) {
        // The dialogs close; NetworkManager is told, not awaited.
        self.inner.cancel_all();
        let registered = self.inner.owner.borrow_mut().take().is_some();
        if registered && EventLoop::current().is_some() {
            let bus = self.inner.bus.clone();
            spawn_local(async move {
                if let Err(error) = bus
                    .call(
                        NM_BUS_NAME,
                        AGENT_MANAGER_PATH,
                        AGENT_MANAGER_INTERFACE,
                        "Unregister",
                        &(),
                    )
                    .await
                {
                    log::debug!("unregistering the secret agent failed: {error}");
                }
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::DBusError;

    #[test]
    fn error_names_are_the_networkmanager_ones() {
        assert_eq!(
            AgentError::UserCanceled(String::new()).name().as_str(),
            ERROR_USER_CANCELED
        );
        assert_eq!(
            AgentError::AgentCanceled(String::new()).name().as_str(),
            ERROR_AGENT_CANCELED
        );
        assert_eq!(
            AgentError::NoSecrets(String::new()).name().as_str(),
            ERROR_NO_SECRETS
        );
        assert_eq!(
            AgentError::AccessDenied(String::new()).name().as_str(),
            hypertk_dbus::sender::ACCESS_DENIED
        );
    }

    #[test]
    fn interface_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<AgentInterface>();
        check::<Request>();
    }

    /// The secrets of an answered request are overwritten once zbus has
    /// sent the reply (`keep_for_wipe`), and the reply still carries them.
    #[test]
    fn the_secrets_of_an_answer_are_wiped_after_the_reply() {
        use hypertk_dbus::testing::PrivateBus;
        use hypertk_dbus::zvariant::ObjectPath;

        let Some(bus) = PrivateBus::start("agwipe") else {
            return;
        };
        let event_loop = EventLoop::new().unwrap();
        // The test plays NetworkManager: it owns the name and calls the agent.
        let manager = bus.blocking_connection().unwrap();
        // It accepts the agent's registration, which is all it answers.
        let calls = zbus::blocking::MessageIterator::from(&manager);
        let answering = manager.clone();
        std::thread::spawn(move || {
            for message in calls.flatten() {
                if message
                    .header()
                    .member()
                    .is_some_and(|member| member.as_str() == "RegisterWithCapabilities")
                {
                    answering.reply(&message.header(), &()).ok();
                }
            }
        });
        manager.request_name(NM_BUS_NAME).unwrap();
        let system = event_loop.block_on(bus.connect()).unwrap().unwrap();
        let requests: Rc<RefCell<Vec<SecretRequest>>> = Rc::default();
        let sink = requests.clone();
        let agent = event_loop
            .block_on(SecretAgent::register(
                &system,
                SecretAgentOptions::default(),
                move |request| sink.borrow_mut().push(request),
            ))
            .unwrap()
            .unwrap();
        let target = system.unique_name().unwrap();
        let calling = manager.clone();
        let caller = std::thread::spawn(move || {
            let mut wifi = std::collections::BTreeMap::new();
            wifi.insert(String::from("ssid"), crate::settings::owned_bytes(b"Home"));
            let mut security = std::collections::BTreeMap::new();
            security.insert(
                String::from("key-mgmt"),
                crate::settings::owned_str("wpa-psk"),
            );
            let mut connection = SettingsMap::new();
            connection.insert(String::from("802-11-wireless"), wifi);
            connection.insert(String::from("802-11-wireless-security"), security);
            let reply = calling
                .call_method(
                    Some(target.as_str()),
                    SECRET_AGENT_PATH,
                    Some("org.freedesktop.NetworkManager.SecretAgent"),
                    "GetSecrets",
                    &(
                        connection,
                        ObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/1").unwrap(),
                        "802-11-wireless-security",
                        Vec::<String>::new(),
                        1u32,
                    ),
                )
                .unwrap();
            let answer: SettingsMap = reply.body().deserialize().unwrap();
            answer["802-11-wireless-security"]["psk"]
                .downcast_ref::<&str>()
                .unwrap()
                .to_owned()
        });
        let inner = agent.inner.clone();
        let outcome = event_loop
            .block_on(futures_lite::future::or(
                async {
                    while requests.borrow().is_empty() {
                        sleep(Duration::from_millis(5)).await;
                    }
                    let request = requests.borrow_mut().remove(0);
                    request.respond(vec![(String::from("psk"), Secret::copy_from("hunter22"))]);
                    // The reply reaches the caller, then the sweep wipes.
                    while !caller.is_finished() || inner.spent.wiped() == 0 {
                        sleep(Duration::from_millis(5)).await;
                    }
                    true
                },
                async {
                    sleep(Duration::from_secs(20)).await;
                    false
                },
            ))
            .unwrap();
        assert!(outcome, "the secret was not wiped in time");
        assert_eq!(caller.join().unwrap(), "hunter22");
        assert_eq!(inner.spent.wiped(), 1);
        assert_eq!(inner.spent.sweep(), 0);
    }

    /// The reply is built from the guards' own buffers, for every setting and
    /// for the `a{ss}` of `vpn`: a copy in the reply would be out of the
    /// guards' reach.
    #[test]
    fn the_reply_shares_its_buffers_with_the_guards() {
        let field = |key: &str| SecretField {
            key: key.to_owned(),
            is_secret: true,
            value: None,
        };
        for (setting, keys) in [
            ("802-11-wireless-security", vec!["psk"]),
            ("802-1x", vec!["password"]),
            ("vpn", vec!["password", "otp"]),
        ] {
            let fields: Vec<SecretField> = keys.iter().map(|key| field(key)).collect();
            let secrets: Vec<Secret> = keys
                .iter()
                .map(|key| Secret::copy_from(&format!("secret-of-{key}")))
                .collect();
            let answered: Vec<(&SecretField, &Secret)> = fields.iter().zip(&secrets).collect();
            let (map, mut guards) = secrets_reply(setting, &answered);
            assert_eq!(guards.len(), keys.len(), "{setting}");
            assert!(
                guards.iter_mut().all(|guard| !guard.is_unshared()),
                "{setting}: every buffer is shared with the reply"
            );
            drop(map);
            assert!(
                guards.iter_mut().all(|guard| guard.is_unshared()),
                "{setting}: nothing else holds the buffers"
            );
            for guard in &mut guards {
                let bytes = guard.wipe().expect("unshared");
                assert!(bytes.iter().all(|&byte| byte == 0), "{setting}");
            }
        }
    }

    /// The VPN reply (`{"vpn": {"secrets": <a{ss}>}}`) shares its strings'
    /// buffers with guards too: they are overwritten once zbus has sent it.
    #[test]
    fn the_vpn_secrets_of_an_answer_are_wiped_after_the_reply() {
        use hypertk_dbus::testing::PrivateBus;
        use hypertk_dbus::zvariant::ObjectPath;

        let Some(bus) = PrivateBus::start("agvpnwp") else {
            return;
        };
        let event_loop = EventLoop::new().unwrap();
        let manager = bus.blocking_connection().unwrap();
        let calls = zbus::blocking::MessageIterator::from(&manager);
        let answering = manager.clone();
        std::thread::spawn(move || {
            for message in calls.flatten() {
                if message
                    .header()
                    .member()
                    .is_some_and(|member| member.as_str() == "RegisterWithCapabilities")
                {
                    answering.reply(&message.header(), &()).ok();
                }
            }
        });
        manager.request_name(NM_BUS_NAME).unwrap();
        let system = event_loop.block_on(bus.connect()).unwrap().unwrap();
        let requests: Rc<RefCell<Vec<SecretRequest>>> = Rc::default();
        let sink = requests.clone();
        let agent = event_loop
            .block_on(SecretAgent::register(
                &system,
                SecretAgentOptions::default(),
                move |request| sink.borrow_mut().push(request),
            ))
            .unwrap()
            .unwrap();
        let target = system.unique_name().unwrap();
        let calling = manager.clone();
        let caller = std::thread::spawn(move || {
            let mut vpn = std::collections::BTreeMap::new();
            vpn.insert(
                String::from("service-type"),
                crate::settings::owned_str("org.freedesktop.NetworkManager.openvpn"),
            );
            let mut connection = SettingsMap::new();
            connection.insert(String::from("vpn"), vpn);
            let reply = calling
                .call_method(
                    Some(target.as_str()),
                    SECRET_AGENT_PATH,
                    Some("org.freedesktop.NetworkManager.SecretAgent"),
                    "GetSecrets",
                    &(
                        connection,
                        ObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/2").unwrap(),
                        "vpn",
                        vec![
                            String::from("password"),
                            String::from("x-vpn-message:Enter the token"),
                        ],
                        1u32,
                    ),
                )
                .unwrap();
            let answer: SettingsMap = reply.body().deserialize().unwrap();
            let secrets: HashMap<String, String> = answer["vpn"]["secrets"]
                .try_clone()
                .unwrap()
                .try_into()
                .unwrap();
            secrets
        });
        let inner = agent.inner.clone();
        let outcome = event_loop
            .block_on(futures_lite::future::or(
                async {
                    while requests.borrow().is_empty() {
                        sleep(Duration::from_millis(5)).await;
                    }
                    let request = requests.borrow_mut().remove(0);
                    assert_eq!(
                        request.kind(),
                        &SecretKind::Vpn {
                            service_type: String::from("org.freedesktop.NetworkManager.openvpn"),
                            messages: vec![String::from("Enter the token")],
                        }
                    );
                    request.respond(vec![(String::from("password"), Secret::copy_from("t0ken"))]);
                    while !caller.is_finished() || inner.spent.wiped() == 0 {
                        sleep(Duration::from_millis(5)).await;
                    }
                    true
                },
                async {
                    sleep(Duration::from_secs(20)).await;
                    false
                },
            ))
            .unwrap();
        assert!(outcome, "the VPN secret was not wiped in time");
        let secrets = caller.join().unwrap();
        assert_eq!(secrets.get("password").map(String::as_str), Some("t0ken"));
        assert_eq!(inner.spent.wiped(), 1);
        assert_eq!(inner.spent.sweep(), 0);
    }
}
