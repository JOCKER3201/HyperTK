//! HyperTK, no upstream counterpart: the BlueZ pairing agent, written from
//! BlueZ 5.88's `doc/org.bluez.Agent.rst` and `doc/org.bluez.AgentManager.rst`.
//!
//! **Serving and registering.** The agent serves `org.bluez.Agent1` at its
//! path ([`AgentOptions::path`]) with [`hypertk_dbus::Served`] and a
//! [`hypertk_dbus::Forwarder`], then calls `AgentManager1.RegisterAgent(path,
//! capability)` and, with [`AgentOptions::request_default`],
//! `RequestDefaultAgent(path)` on `org.bluez` at `/org/bluez`. When
//! `org.bluez` gets a new owner (bluetoothd restarted) both calls are made
//! again. `Release()` (bluetoothd unregistered the agent) gives
//! [`AgentEvent::Unregistered`]. Dropping the agent calls
//! `UnregisterAgent(path)` (not awaited) and removes the interface.
//!
//! **Sender check.** Every method first checks the caller with a
//! [`hypertk_dbus::SenderGate`] following `org.bluez`; anyone else gets
//! `org.freedesktop.DBus.Error.AccessDenied`.
//!
//! **Requests.** Each method call (but `Release` and `Cancel`) becomes a
//! [`PairingRequest`] handed to the prompt callback:
//! - `RequestPinCode(device) → s`: answered with
//!   [`PairingRequest::reply_pin_code`] (1 to 16 characters,
//!   alphanumeric per the documentation; checked: length only).
//! - `RequestPasskey(device) → u`: [`PairingRequest::reply_passkey`]
//!   (0 to 999999).
//! - `RequestConfirmation(device, passkey)`, `RequestAuthorization(device)`,
//!   `AuthorizeService(device, uuid)`: [`PairingRequest::accept`] (an empty
//!   reply) or [`PairingRequest::reject`].
//! - `DisplayPinCode(device, pincode)` and `DisplayPasskey(device, passkey,
//!   entered)`: the agent answers the call at once (an empty reply, as the
//!   documentation asks) and still hands the request to the prompt; it
//!   stays "showing" until BlueZ calls `Cancel` (its `on_cancel` callbacks
//!   run) or the next request arrives. `DisplayPasskey` may come several
//!   times with a growing `entered`: each call is a new request. When a
//!   new request replaces a showing or pending one, the prompt callback
//!   gets the new request first and the replaced request's `on_cancel`
//!   callbacks run after it returns, so that a consumer can update a shown
//!   display question in place (same device, a new `entered`) instead of
//!   closing and reopening it.
//! - Replies: `reject` → `org.bluez.Error.Rejected`; [`PairingRequest::cancel`]
//!   (the user dismissed the dialog) and a request dropped unanswered →
//!   `org.bluez.Error.Canceled`.
//! - `Cancel()`: the pending request (the latest one not answered, and a
//!   showing display request) is cancelled: `on_cancel` callbacks run and
//!   the method call is answered with `org.bluez.Error.Canceled`; later
//!   answers are ignored.
//!
//! Passkeys are shown zero-padded to six digits (the documentation's
//! note): [`PairingKind::passkey_text`].
//!
//! **The PIN code in memory.** A PIN code arrives as a [`Secret`] and goes
//! into the reply of `RequestPinCode` as a string that shares one buffer with
//! a guard; once `zbus` has encoded the reply and let go of the string, the
//! loop's thread overwrites the buffer (tried every 25 ms, 40 times; what is
//! still shared then is overwritten by the next answer's sweep or when the
//! agent goes). The reply message's own buffers inside `zbus` and the bus are
//! out of reach.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use hypertk_core::{EventLoop, Registration, Subscription, Task, sleep, spawn_local};
use hypertk_dbus::zbus::names::ErrorName;
use hypertk_dbus::zvariant::{ObjectPath, Str};
use hypertk_dbus::{Bus, Canceled, Forwarder, NameWatch, Reply, Secret, SenderGate, Served};

use crate::bluez::BLUEZ_BUS_NAME;
use crate::bluez::shared::{Callbacks, wait_known};
use crate::error::Error;

/// The default object path of the agent (HyperTK's; BlueZ lets the agent
/// choose).
pub const DEFAULT_AGENT_PATH: &str = "/org/hypertk/bluetooth/agent";

/// The error names of the agent's replies (`org.bluez.Agent(5)`).
pub const ERROR_REJECTED: &str = "org.bluez.Error.Rejected";
/// `org.bluez.Error.Canceled`: the user cancelled the request.
pub const ERROR_CANCELED: &str = "org.bluez.Error.Canceled";

/// The capability passed to `RegisterAgent` (`org.bluez.AgentManager(5)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum AgentCapability {
    /// The device can only show a passkey.
    DisplayOnly,
    /// The device can show a passkey and ask for a yes or no.
    DisplayYesNo,
    /// The device can only take typed input.
    KeyboardOnly,
    /// The device has neither input nor output (just-works pairing).
    NoInputNoOutput,
    /// The default: the shell shows text and has a keyboard (on screen or
    /// not).
    #[default]
    KeyboardDisplay,
}

impl AgentCapability {
    /// The string BlueZ takes (`"KeyboardDisplay"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            AgentCapability::DisplayOnly => "DisplayOnly",
            AgentCapability::DisplayYesNo => "DisplayYesNo",
            AgentCapability::KeyboardOnly => "KeyboardOnly",
            AgentCapability::NoInputNoOutput => "NoInputNoOutput",
            AgentCapability::KeyboardDisplay => "KeyboardDisplay",
        }
    }
}

/// How the agent registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentOptions {
    /// The object path ([`DEFAULT_AGENT_PATH`]).
    pub path: String,
    /// Default `KeyboardDisplay`.
    pub capability: AgentCapability,
    /// Also `RequestDefaultAgent` (default true: the shell is the
    /// session's agent for pairings other programs or devices start).
    pub request_default: bool,
}

impl Default for AgentOptions {
    fn default() -> AgentOptions {
        AgentOptions {
            path: String::from(DEFAULT_AGENT_PATH),
            capability: AgentCapability::KeyboardDisplay,
            request_default: true,
        }
    }
}

/// What BlueZ asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingKind {
    /// Type a PIN code (legacy pairing).
    RequestPinCode,
    /// Show this PIN code until cancelled.
    DisplayPinCode {
        /// The PIN code to show.
        pincode: String,
    },
    /// Type the passkey shown on the device.
    RequestPasskey,
    /// Show this passkey; `entered` keys were typed on the remote side.
    DisplayPasskey {
        /// The passkey to show.
        passkey: u32,
        /// How many keys the remote side has typed so far.
        entered: u16,
    },
    /// Confirm that the device shows this passkey.
    RequestConfirmation {
        /// The passkey the device shows.
        passkey: u32,
    },
    /// Allow an incoming pairing (just-works or cable pairing).
    RequestAuthorization,
    /// Allow a connection to a service (its UUID).
    AuthorizeService {
        /// The service's UUID.
        uuid: String,
    },
}

impl PairingKind {
    /// The passkey zero-padded to six digits, for the kinds that carry one.
    pub fn passkey_text(&self) -> Option<String> {
        match self {
            PairingKind::DisplayPasskey { passkey, .. }
            | PairingKind::RequestConfirmation { passkey } => Some(format!("{passkey:06}")),
            _ => None,
        }
    }
}

/// What the user (or the program) answered.
enum Answer {
    Pin(Secret),
    Passkey(u32),
    Accept,
    Reject,
    Cancel,
}

/// The state of one request, shared by the agent (which cancels it) and the
/// handle the prompt callback got.
struct RequestInner {
    device: String,
    kind: PairingKind,
    state: RefCell<RequestState>,
}

struct RequestState {
    /// The pending method call, until it is answered.
    reply: Option<Reply<Answer>>,
    /// BlueZ cancelled the request (or a newer one replaced it).
    canceled: bool,
    /// Answered, dismissed or cancelled: nothing more happens.
    finished: bool,
    on_cancel: Vec<Box<dyn FnOnce()>>,
}

impl RequestInner {
    fn new(device: String, kind: PairingKind, reply: Option<Reply<Answer>>) -> Rc<RequestInner> {
        Rc::new(RequestInner {
            device,
            kind,
            state: RefCell::new(RequestState {
                reply,
                canceled: false,
                finished: false,
                on_cancel: Vec::new(),
            }),
        })
    }

    /// Answers the pending call (if any) and ends the request. Nothing when
    /// it already ended.
    fn finish(&self, answer: Answer) {
        let (reply, callbacks) = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            (state.reply.take(), std::mem::take(&mut state.on_cancel))
        };
        // The callbacks of a request that is answered never run.
        drop(callbacks);
        if let Some(reply) = reply {
            reply.send(answer);
        }
    }

    /// BlueZ cancelled it (`Cancel`, or a newer request replaced it): the
    /// pending call gets `Canceled` and the `on_cancel` callbacks run.
    fn cancel_by_daemon(&self) {
        let (reply, callbacks) = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            state.canceled = true;
            (state.reply.take(), std::mem::take(&mut state.on_cancel))
        };
        if let Some(reply) = reply {
            reply.send(Answer::Cancel);
        }
        for callback in callbacks {
            callback();
        }
    }
}

/// One question of BlueZ. `!Send`; answered once; dropping it unanswered
/// sends `org.bluez.Error.Canceled` (display kinds were answered already).
pub struct PairingRequest {
    inner: Rc<RequestInner>,
}

impl PairingRequest {
    /// The device's object path (look it up in [`Bluetooth`](crate::Bluetooth)
    /// for its name and icon).
    pub fn device(&self) -> &str {
        &self.inner.device
    }

    /// What is asked.
    pub fn kind(&self) -> &PairingKind {
        &self.inner.kind
    }

    /// Confirms or authorizes (an empty reply); for display kinds it only
    /// marks the request as seen. For `RequestPinCode` and
    /// `RequestPasskey` it is a rejection.
    pub fn accept(self) {
        let answer = match self.inner.kind {
            PairingKind::RequestPinCode | PairingKind::RequestPasskey => Answer::Reject,
            _ => Answer::Accept,
        };
        self.inner.finish(answer);
    }

    /// `org.bluez.Error.Rejected`.
    pub fn reject(self) {
        self.inner.finish(Answer::Reject);
    }

    /// `org.bluez.Error.Canceled` (the user dismissed the dialog).
    pub fn cancel(self) {
        self.inner.finish(Answer::Cancel);
    }

    /// Answers `RequestPinCode`. Errors (the request is kept): another
    /// kind, or a PIN outside 1 to 16 characters.
    pub fn reply_pin_code(self, pin: Secret) -> Result<(), (PairingRequest, Error)> {
        if self.inner.kind != PairingKind::RequestPinCode {
            return Err((
                self,
                Error::InvalidArgument(String::from("this request does not ask for a PIN code")),
            ));
        }
        let length = pin.expose().chars().count();
        if !(1..=16).contains(&length) {
            return Err((
                self,
                Error::InvalidArgument(String::from("a PIN code has 1 to 16 characters")),
            ));
        }
        self.inner.finish(Answer::Pin(pin));
        Ok(())
    }

    /// Answers `RequestPasskey`. Errors (the request is kept): another
    /// kind, or a passkey above 999999.
    pub fn reply_passkey(self, passkey: u32) -> Result<(), (PairingRequest, Error)> {
        if self.inner.kind != PairingKind::RequestPasskey {
            return Err((
                self,
                Error::InvalidArgument(String::from("this request does not ask for a passkey")),
            ));
        }
        if passkey > 999_999 {
            return Err((
                self,
                Error::InvalidArgument(String::from("a passkey is at most 999999")),
            ));
        }
        self.inner.finish(Answer::Passkey(passkey));
        Ok(())
    }

    /// BlueZ cancelled the request (`Cancel`).
    pub fn is_canceled(&self) -> bool {
        self.inner.state.borrow().canceled
    }

    /// Runs `callback` once when BlueZ cancels the request (at once when it
    /// already has): the dialog closes.
    pub fn on_cancel(&self, callback: impl FnOnce() + 'static) {
        {
            let mut state = self.inner.state.borrow_mut();
            if !state.canceled {
                // A request that ended another way never runs it.
                if !state.finished {
                    state.on_cancel.push(Box::new(callback));
                }
                return;
            }
        }
        callback();
    }
}

impl Drop for PairingRequest {
    fn drop(&mut self) {
        // Unanswered: BlueZ's call gets `Canceled`.
        self.inner.finish(Answer::Cancel);
    }
}

impl std::fmt::Debug for PairingRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingRequest")
            .field("device", &self.inner.device)
            .finish_non_exhaustive()
    }
}

/// The agent's registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    /// Registered (and default, when asked) with the bluetoothd of this
    /// unique name.
    Registered(String),
    /// bluetoothd released the agent or left the bus.
    Unregistered,
    /// `RegisterAgent` or `RequestDefaultAgent` failed (its error text).
    RegistrationFailed(String),
}

// ---------------------------------------------------------------------------
// The served interface (Send + Sync; it forwards to the main thread).

/// What the interface asks the main thread to do.
enum Request {
    /// A call that waits for the user's answer.
    Ask {
        device: String,
        kind: PairingKind,
        reply: Reply<Answer>,
    },
    /// A display call (already answered on the bus).
    Show {
        device: String,
        kind: PairingKind,
    },
    Cancel,
    Release,
    /// The guard of a PIN code handed to `zbus` for a reply: overwritten once
    /// `zbus` has let go of it.
    Wipe(PinText),
}

/// How often the sweep of answered PIN codes tries, and how long it waits
/// between two tries (zbus encodes a reply within a few turns of its loop).
const SWEEP_TRIES: u32 = 40;
const SWEEP_INTERVAL: Duration = Duration::from_millis(25);

/// The text of a PIN code as the buffer of a D-Bus string that this crate can
/// overwrite: the strings made by [`shared_str`](PinText::shared_str) share
/// the buffer with the guard. When the guard is the last owner (the strings
/// are dropped: `zbus` has encoded them), [`wipe`](PinText::wipe) overwrites
/// it, and so does dropping the guard. While it is shared the guard cannot
/// touch it. `Send` (made on `zbus`' thread, wiped on the loop's thread).
struct PinText {
    text: Arc<str>,
}

impl PinText {
    /// Copies the secret's text into a new buffer.
    fn new(secret: &Secret) -> PinText {
        PinText {
            text: Arc::from(secret.expose()),
        }
    }

    /// A string that shares the buffer.
    fn shared_str(&self) -> Str<'static> {
        Str::from(Arc::clone(&self.text))
    }

    /// Whether nothing else shares the buffer.
    fn is_unshared(&mut self) -> bool {
        Arc::get_mut(&mut self.text).is_some()
    }

    /// Overwrites the buffer with zeros when nothing else shares it and
    /// returns the zeroed bytes (callers drop them; tests look at them);
    /// `None` when it is still shared or was wiped before.
    fn wipe(&mut self) -> Option<Arc<[u8]>> {
        // `get_mut` is the standard library's uniqueness check (no other
        // `Arc` and no `Weak`); nothing can clone `self.text` while `self` is
        // borrowed mutably.
        if !self.is_unshared() || self.text.is_empty() {
            return None;
        }
        let text = std::mem::replace(&mut self.text, Arc::from(""));
        // The same allocation seen as bytes: a safe way to write to it.
        let mut bytes: Arc<[u8]> = Arc::from(text);
        let slice = Arc::get_mut(&mut bytes)?;
        slice.fill(0);
        std::hint::black_box(&*slice);
        Some(bytes)
    }
}

impl Drop for PinText {
    fn drop(&mut self) {
        drop(self.wipe());
    }
}

/// The reply of `RequestPinCode` for `pin` (which is overwritten as it is
/// dropped here): a string that shares its buffer with the returned guard,
/// so that the guard can overwrite what `zbus` was given.
fn pin_reply(pin: Secret) -> (Str<'static>, PinText) {
    let guard = PinText::new(&pin);
    let reply = guard.shared_str();
    (reply, guard)
}

/// An error reply: a D-Bus error name and its text. (`#[derive(DBusError)]`
/// would name a wrapped `zbus::Error` `org.freedesktop.zbus.Error`, losing
/// the standard name of a refused call.)
#[derive(Debug)]
struct AgentError {
    name: ErrorName<'static>,
    description: String,
}

impl AgentError {
    fn rejected() -> AgentError {
        AgentError {
            name: ErrorName::from_static_str_unchecked(ERROR_REJECTED),
            description: String::from("the request was rejected"),
        }
    }

    fn canceled() -> AgentError {
        AgentError {
            name: ErrorName::from_static_str_unchecked(ERROR_CANCELED),
            description: String::from("the request was canceled"),
        }
    }

    fn failed(description: &str) -> AgentError {
        AgentError {
            name: ErrorName::from_static_str_unchecked("org.freedesktop.DBus.Error.Failed"),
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

struct Agent1 {
    gate: SenderGate,
    forward: Forwarder<Request>,
}

impl Agent1 {
    async fn ask(&self, device: ObjectPath<'_>, kind: PairingKind) -> Result<Answer, AgentError> {
        let device = device.to_string();
        match self
            .forward
            .call(|reply| Request::Ask {
                device,
                kind,
                reply,
            })
            .await
        {
            Ok(answer) => Ok(answer),
            Err(Canceled) => Err(AgentError::canceled()),
        }
    }

    fn show(&self, device: ObjectPath<'_>, kind: PairingKind) -> Result<(), AgentError> {
        self.send(Request::Show {
            device: device.to_string(),
            kind,
        })
    }

    fn send(&self, request: Request) -> Result<(), AgentError> {
        self.forward
            .send(request)
            .map_err(|_| AgentError::failed("the pairing agent is gone"))
    }
}

/// An answer that means "no value": the error reply it stands for.
fn refusal(answer: Answer) -> AgentError {
    match answer {
        Answer::Cancel => AgentError::canceled(),
        _ => AgentError::rejected(),
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent1 {
    async fn release(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        self.send(Request::Release)
    }

    async fn request_pin_code(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<Str<'static>, AgentError> {
        self.gate.check(&header)?;
        match self.ask(device, PairingKind::RequestPinCode).await? {
            Answer::Pin(pin) => {
                let (reply, guard) = pin_reply(pin);
                // The loop's thread overwrites the buffer once zbus has
                // encoded the reply and dropped `reply`. Without an agent left
                // the guard is dropped here (it cannot wipe a shared buffer).
                let _ = self.forward.send(Request::Wipe(guard));
                Ok(reply)
            }
            other => Err(refusal(other)),
        }
    }

    async fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pincode: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        self.show(device, PairingKind::DisplayPinCode { pincode })
    }

    async fn request_passkey(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<u32, AgentError> {
        self.gate.check(&header)?;
        match self.ask(device, PairingKind::RequestPasskey).await? {
            Answer::Passkey(passkey) => Ok(passkey),
            other => Err(refusal(other)),
        }
    }

    async fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        entered: u16,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        self.show(device, PairingKind::DisplayPasskey { passkey, entered })
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        match self
            .ask(device, PairingKind::RequestConfirmation { passkey })
            .await?
        {
            Answer::Accept => Ok(()),
            other => Err(refusal(other)),
        }
    }

    async fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        match self.ask(device, PairingKind::RequestAuthorization).await? {
            Answer::Accept => Ok(()),
            other => Err(refusal(other)),
        }
    }

    async fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        uuid: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        match self
            .ask(device, PairingKind::AuthorizeService { uuid })
            .await?
        {
            Answer::Accept => Ok(()),
            other => Err(refusal(other)),
        }
    }

    async fn cancel(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), AgentError> {
        self.gate.check(&header)?;
        self.send(Request::Cancel)
    }
}

// ---------------------------------------------------------------------------
// The agent.

/// The pairing agent. `!Send`; dropping it unregisters.
pub struct PairingAgent {
    inner: Rc<AgentInner>,
}

type Prompt = Box<dyn FnMut(PairingRequest)>;

struct AgentInner {
    bus: Bus,
    options: AgentOptions,
    state: RefCell<AgentState>,
    callbacks: Rc<Callbacks<AgentEvent>>,
    prompt: RefCell<Prompt>,
    /// The running `RegisterAgent` sequence, cancelled by dropping it.
    registration: RefCell<Option<Task<()>>>,
    /// Kept for their lifetime: the interface, the forwarder's registration,
    /// the owner watch and its subscriptions.
    _served: Served<Agent1>,
    _forward: Registration,
    _watch: NameWatch,
    subscriptions: RefCell<Vec<Subscription>>,
    /// The guards of answered PIN codes, overwritten as soon as zbus has let
    /// go of their buffers.
    spent: RefCell<Vec<PinText>>,
    /// A task is sweeping `spent`.
    sweeping: Cell<bool>,
    /// How many buffers the sweeps have overwritten (tests).
    wiped: Cell<usize>,
}

#[derive(Default)]
struct AgentState {
    registered: bool,
    /// The request BlueZ is waiting on, or the display request on show.
    current: Option<Rc<RequestInner>>,
}

impl PairingAgent {
    /// Serves the interface on `system` and registers with bluetoothd (now
    /// when it is on the bus, else when it appears). Errors: the path is
    /// already served on this connection, the bus refuses the match rule.
    /// Registration failures come as [`AgentEvent::RegistrationFailed`].
    pub async fn register(
        system: &Bus,
        options: AgentOptions,
        prompt: impl FnMut(PairingRequest) + 'static,
    ) -> Result<PairingAgent, Error> {
        let event_loop = EventLoop::current().ok_or_else(|| {
            Error::Dbus(hypertk_dbus::Error::Gone(String::from(
                "this thread has no event loop",
            )))
        })?;
        ObjectPath::try_from(options.path.as_str()).map_err(hypertk_dbus::Error::from)?;
        let watch = NameWatch::new(system, BLUEZ_BUS_NAME)?;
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
        let served = Served::new(system, &options.path, Agent1 { gate, forward }).await?;

        let inner = Rc::new(AgentInner {
            bus: system.clone(),
            options,
            state: RefCell::new(AgentState::default()),
            callbacks: Callbacks::new(),
            prompt: RefCell::new(Box::new(prompt)),
            registration: RefCell::new(None),
            _served: served,
            _forward: forward_registration,
            _watch: watch.clone(),
            subscriptions: RefCell::new(vec![gate_subscription]),
            spent: RefCell::new(Vec::new()),
            sweeping: Cell::new(false),
            wiped: Cell::new(0),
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
        Ok(PairingAgent { inner })
    }

    /// Registered with the current bluetoothd.
    pub fn is_registered(&self) -> bool {
        self.inner.state.borrow().registered
    }

    /// Registration changes, in order.
    pub fn subscribe(&self, callback: impl FnMut(&AgentEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl Drop for PairingAgent {
    fn drop(&mut self) {
        let inner = &self.inner;
        inner.registration.borrow_mut().take();
        let (registered, current) = {
            let mut state = inner.state.borrow_mut();
            (
                std::mem::replace(&mut state.registered, false),
                state.current.take(),
            )
        };
        if let Some(request) = current {
            request.cancel_by_daemon();
        }
        if registered && EventLoop::current().is_some() {
            let bus = inner.bus.clone();
            let path = inner.options.path.clone();
            spawn_local(async move {
                let Ok(path) = ObjectPath::try_from(path.as_str()) else {
                    return;
                };
                if let Err(error) = bus
                    .call(
                        BLUEZ_BUS_NAME,
                        "/org/bluez",
                        "org.bluez.AgentManager1",
                        "UnregisterAgent",
                        &(path,),
                    )
                    .await
                {
                    log::debug!("UnregisterAgent failed: {error}");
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
            Request::Ask {
                device,
                kind,
                reply,
            } => self.present(device, kind, Some(reply)),
            Request::Show { device, kind } => self.present(device, kind, None),
            Request::Cancel => {
                let current = self.state.borrow_mut().current.take();
                if let Some(request) = current {
                    request.cancel_by_daemon();
                }
            }
            Request::Release => self.lost(),
            Request::Wipe(guard) => self.keep_for_wipe(guard),
        }
    }

    /// Takes over the guard of an answered PIN code and overwrites it when
    /// zbus has finished with the reply ([`SWEEP_TRIES`] tries every
    /// [`SWEEP_INTERVAL`]); what is still shared then is overwritten by the
    /// next answer's sweep or when the agent goes.
    fn keep_for_wipe(self: &Rc<Self>, guard: PinText) {
        self.spent.borrow_mut().push(guard);
        if self.sweeping.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        spawn_local(async move {
            for _ in 0..SWEEP_TRIES {
                sleep(SWEEP_INTERVAL).await;
                let Some(inner) = weak.upgrade() else { return };
                if inner.sweep() == 0 {
                    break;
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.sweeping.set(false);
            }
        })
        .detach();
    }

    /// Overwrites the guards whose buffers are unshared now; how many are left.
    fn sweep(&self) -> usize {
        let mut spent = self.spent.borrow_mut();
        spent.retain_mut(|guard| {
            if !guard.is_unshared() {
                return true;
            }
            if guard.wipe().is_some() {
                self.wiped.set(self.wiped.get() + 1);
            }
            false
        });
        spent.len()
    }

    /// A new question: the prompt gets it first, then the one it replaces
    /// is cancelled (so that a display can be updated in place).
    fn present(self: &Rc<Self>, device: String, kind: PairingKind, reply: Option<Reply<Answer>>) {
        let request = RequestInner::new(device, kind, reply);
        let old = self.state.borrow_mut().current.replace(request.clone());
        match self.prompt.try_borrow_mut() {
            Ok(mut prompt) => prompt(PairingRequest { inner: request }),
            Err(_) => {
                log::warn!("a pairing prompt was re-entered; the request is cancelled");
                request.cancel_by_daemon();
            }
        }
        if let Some(old) = old {
            old.cancel_by_daemon();
        }
    }

    /// bluetoothd released the agent or left: nothing is registered.
    fn lost(self: &Rc<Self>) {
        self.registration.borrow_mut().take();
        let (was, current) = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::replace(&mut state.registered, false),
                state.current.take(),
            )
        };
        if let Some(request) = current {
            request.cancel_by_daemon();
        }
        if was {
            self.callbacks.emit(&AgentEvent::Unregistered);
        }
    }

    fn owner_changed(self: &Rc<Self>, owner: Option<String>) {
        self.lost();
        if let Some(owner) = owner {
            self.start_registration(owner);
        }
    }

    /// Registers with the bluetoothd owned by `owner` (replacing a running
    /// attempt).
    fn start_registration(self: &Rc<Self>, owner: String) {
        let weak = Rc::downgrade(self);
        let bus = self.bus.clone();
        let options = self.options.clone();
        let task = spawn_local(async move {
            let result = register_with(&bus, &options).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            match result {
                Ok(()) => {
                    inner.state.borrow_mut().registered = true;
                    inner.callbacks.emit(&AgentEvent::Registered(owner));
                }
                Err(error) => {
                    log::warn!("registering the Bluetooth agent failed: {error}");
                    inner
                        .callbacks
                        .emit(&AgentEvent::RegistrationFailed(error.to_string()));
                }
            }
        });
        *self.registration.borrow_mut() = Some(task);
    }
}

/// `RegisterAgent`, then `RequestDefaultAgent` when asked.
async fn register_with(bus: &Bus, options: &AgentOptions) -> Result<(), Error> {
    let path = ObjectPath::try_from(options.path.as_str()).map_err(hypertk_dbus::Error::from)?;
    bus.call(
        BLUEZ_BUS_NAME,
        "/org/bluez",
        "org.bluez.AgentManager1",
        "RegisterAgent",
        &(&path, options.capability.as_str()),
    )
    .await?;
    if options.request_default {
        bus.call(
            BLUEZ_BUS_NAME,
            "/org/bluez",
            "org.bluez.AgentManager1",
            "RequestDefaultAgent",
            &(&path,),
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passkeys_are_zero_padded_to_six_digits() {
        let display = PairingKind::DisplayPasskey {
            passkey: 7,
            entered: 0,
        };
        assert_eq!(display.passkey_text().as_deref(), Some("000007"));
        let confirm = PairingKind::RequestConfirmation { passkey: 999_999 };
        assert_eq!(confirm.passkey_text().as_deref(), Some("999999"));
        assert_eq!(PairingKind::RequestPinCode.passkey_text(), None);
    }

    #[test]
    fn capabilities_use_bluez_strings() {
        assert_eq!(AgentCapability::KeyboardDisplay.as_str(), "KeyboardDisplay");
        assert_eq!(AgentCapability::NoInputNoOutput.as_str(), "NoInputNoOutput");
        assert_eq!(AgentOptions::default().path, DEFAULT_AGENT_PATH);
    }

    #[test]
    fn a_pin_text_is_wiped_only_when_unshared() {
        let mut guard = PinText::new(&Secret::copy_from("0000"));
        let reply = guard.shared_str();
        assert!(guard.wipe().is_none(), "shared with the reply");
        assert_eq!(reply.as_str(), "0000");
        drop(reply);
        let bytes = guard.wipe().expect("unshared now");
        assert_eq!(&*bytes, &[0, 0, 0, 0]);
        assert!(guard.wipe().is_none(), "wiped once");
    }

    /// The reply `RequestPinCode` hands to zbus is the guard's own buffer, not
    /// a copy: only then can the guard overwrite what zbus held.
    #[test]
    fn the_pin_reply_shares_its_buffer_with_the_guard() {
        let (reply, mut guard) = pin_reply(Secret::copy_from("1234"));
        assert_eq!(reply.as_str(), "1234");
        assert!(!guard.is_unshared(), "shared with the reply");
        drop(reply);
        assert!(guard.is_unshared());
        assert_eq!(guard.wipe().as_deref(), Some(&[0u8; 4][..]));
    }

    #[test]
    fn requests_are_send() {
        fn check<T: Send>() {}
        check::<Request>();
    }

    /// The PIN code of an answered `RequestPinCode` is overwritten once zbus
    /// has sent the reply (`keep_for_wipe`), and the reply still carries it.
    #[test]
    fn the_pin_code_of_an_answer_is_wiped_after_the_reply() {
        use hypertk_dbus::testing::PrivateBus;

        let Some(bus) = PrivateBus::start("btwipe") else {
            return;
        };
        let event_loop = EventLoop::new().unwrap();
        // The test plays bluetoothd: it owns the name, accepts the agent's
        // registration and calls the agent.
        let daemon = bus.blocking_connection().unwrap();
        let calls = zbus::blocking::MessageIterator::from(&daemon);
        let answering = daemon.clone();
        std::thread::spawn(move || {
            for message in calls.flatten() {
                let header = message.header();
                if header.member().is_some_and(|member| {
                    matches!(member.as_str(), "RegisterAgent" | "RequestDefaultAgent")
                }) {
                    answering.reply(&header, &()).ok();
                }
            }
        });
        daemon.request_name(BLUEZ_BUS_NAME).unwrap();
        let system = event_loop.block_on(bus.connect()).unwrap().unwrap();
        let requests: Rc<RefCell<Vec<PairingRequest>>> = Rc::default();
        let sink = requests.clone();
        let agent = event_loop
            .block_on(PairingAgent::register(
                &system,
                AgentOptions::default(),
                move |request| sink.borrow_mut().push(request),
            ))
            .unwrap()
            .unwrap();
        let target = system.unique_name().unwrap();
        let calling = daemon.clone();
        let caller = std::thread::spawn(move || {
            let reply = calling
                .call_method(
                    Some(target.as_str()),
                    DEFAULT_AGENT_PATH,
                    Some("org.bluez.Agent1"),
                    "RequestPinCode",
                    &(ObjectPath::try_from("/org/bluez/hci0/dev_00_11_22_33_44_55").unwrap(),),
                )
                .unwrap();
            reply.body().deserialize::<String>().unwrap()
        });
        let inner = agent.inner.clone();
        let outcome = event_loop
            .block_on(futures_lite::future::or(
                async {
                    while requests.borrow().is_empty() {
                        sleep(Duration::from_millis(5)).await;
                    }
                    let request = requests.borrow_mut().remove(0);
                    assert!(request.reply_pin_code(Secret::copy_from("8642")).is_ok());
                    // The reply reaches the caller, then the sweep wipes.
                    while !caller.is_finished() || inner.wiped.get() == 0 {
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
        assert!(outcome, "the PIN code was not wiped in time");
        assert_eq!(caller.join().unwrap(), "8642");
        assert_eq!(inner.wiped.get(), 1);
        assert_eq!(inner.sweep(), 0);
    }
}
