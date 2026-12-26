//! HyperTK, no upstream counterpart: one PAM conversation on a worker
//! thread. Owner: svc-pam. Written from Linux-PAM's documentation (see the
//! crate docs); the QML shell's behaviour it serves is quickshell's
//! `PamContext` as `Modules/Lock/PamAuthenticator.qml` uses it (observed
//! behaviour, nothing translated).
//!
//! **The worker.** [`Conversation::start`] checks the request, creates an
//! event loop channel and spawns one thread (`hypertk-pam`), which runs, in
//! this order and stopping at the first failure:
//!
//! 1. `pam_start_confdir(service, user, &conv, config_directory, &handle)`
//!    when [`Request::config_directory`] is set, else `pam_start(service,
//!    user, &conv, &handle)`;
//! 2. `pam_set_item(PAM_TTY, tty)` and `pam_set_item(PAM_XDISPLAY,
//!    display)` for the items the request sets;
//! 3. `pam_authenticate(handle, flags)` with `PAM_SILENT` when
//!    [`Request::silent`] and `PAM_DISALLOW_NULL_AUTHTOK` when
//!    [`Request::disallow_empty_password`];
//! 4. on success, `pam_get_item(PAM_USER)`: a module may have changed the
//!    user; anything but the requested user ends with
//!    [`Outcome::WrongUser`] (a lock screen unlocks only for its own user);
//! 5. when [`Request::check_account`]: `pam_acct_mgmt(handle, flags)`
//!    (`PAM_SILENT` and `PAM_DISALLOW_NULL_AUTHTOK` as above);
//! 6. when [`Request::credentials`] is set: `pam_setcred(handle, flag |
//!    silent)`;
//! 7. always, once `pam_start` returned a handle: `pam_end(handle,
//!    last_status)`, also after a cancel, a panic caught in the
//!    conversation function, or a failure of an earlier step. `pam_end`'s
//!    own failure is logged at `warn` (code and `pam_strerror` text) and
//!    does not change the outcome.
//!
//! The thread inherits the loop's blocked SIGTERM, SIGINT and SIGCHLD;
//! nothing in HyperTK calls `waitpid(-1)`, so helpers a module runs
//! (`unix_chkpwd` of pam_unix) are reaped by the module itself.
//!
//! **The conversation function** (`extern "C"`, `catch_unwind` around its
//! body, a panic answers `PAM_CONV_ERR`): it refuses `num_msg` outside
//! `1..=PAM_MAX_NUM_MSG`, binary prompts and unknown styles
//! (`PAM_CONV_ERR`), reads the messages as `msg[i]` (Linux-PAM's array of
//! pointers), converts each text
//! from UTF-8 lossily (at most `PAM_MAX_MSG_SIZE` bytes) and handles them
//! one at a time, in order: an error or info message is sent to the main
//! thread and needs no answer; a prompt (echo off, echo on, Linux-PAM's
//! radio type as echo on) is sent and the worker blocks until the main
//! thread answers or cancels. Answers longer than `PAM_MAX_RESP_SIZE - 1`
//! bytes or containing a NUL byte are refused (the conversation answers
//! `PAM_CONV_ERR`, the outcome follows from the module's return code). The
//! replies are one `calloc`ed array of `pam_response` with each answer
//! `malloc`ed and NUL-terminated (libpam frees them); messages that need no
//! answer get a null `resp`. On a cancel, or when anything fails, every
//! reply built so far is wiped and freed and the function returns
//! `PAM_CONV_ERR` with `*resp` null.
//!
//! **Delivery.** Events reach subscribers on the loop's thread, in order,
//! never during [`Conversation::start`] (subscribe right after starting and
//! nothing is missed). A prompt's [`Event::Message`] comes with
//! [`State::Prompting`] already set. Once [`Event::Finished`] is delivered
//! the subscribers are dropped (no event follows), so a callback that holds
//! a clone of its conversation does not keep the two alive; subscribing to
//! a finished conversation keeps nothing.
//!
//! **Cancel.** [`Conversation::cancel`] (and dropping the last handle)
//! ends the conversation at once from the caller's point of view: the state
//! is [`State::Finished`]`(`[`Outcome::Cancelled`]`)` and
//! [`Event::Finished`] is delivered to the subscribers before `cancel`
//! returns (dropping delivers nothing). A pending prompt is answered with
//! `PAM_CONV_ERR`; the worker finishes the PAM calls in progress (a module's
//! failure delay cannot be interrupted) and calls `pam_end` without
//! blocking the main thread; whatever it reports afterwards is dropped.
//! Nothing that happens after a cancel can produce [`Outcome::Success`].
//!
//! **Several conversations** may run at the same time (one thread and one
//! PAM handle each); the shell runs one per lock attempt.

mod worker;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::CString;
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use hypertk_core::{EventLoop, Registration, Subscription};
use hypertk_dbus::Secret;

use crate::abi;
use crate::error::Error;
use crate::library::Library;

/// What a conversation is asked to do. `Debug` prints everything (it holds
/// no secret).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The PAM service (the name of the file in the configuration
    /// directory), not empty, no NUL.
    pub service: String,
    /// The user to authenticate, not empty, no NUL.
    pub user: String,
    /// The directory of the service files (`pam_start_confdir`); `None`
    /// uses libpam's own (`/etc/pam.d` and its vendor directory). Needs
    /// [`Library::supports_config_directory`], else [`Error::Invalid`].
    pub config_directory: Option<PathBuf>,
    /// `PAM_TTY`, when set.
    pub tty: Option<String>,
    /// `PAM_XDISPLAY`, when set.
    pub display: Option<String>,
    /// Run `pam_acct_mgmt` after a successful authentication (default
    /// false, as the QML lock: it only authenticates).
    pub check_account: bool,
    /// Run `pam_setcred` with this flag after authentication (and the
    /// account check); default `None`, as the QML lock.
    pub credentials: Option<Credentials>,
    /// Pass `PAM_SILENT` (modules print no messages); default false.
    pub silent: bool,
    /// Pass `PAM_DISALLOW_NULL_AUTHTOK` (an account without a password does
    /// not authenticate); default false.
    pub disallow_empty_password: bool,
}

impl Request {
    /// A request for `service` and `user` with every option off: only
    /// `pam_authenticate`, libpam's own configuration directory.
    pub fn new(service: impl Into<String>, user: impl Into<String>) -> Request {
        Request {
            service: service.into(),
            user: user.into(),
            config_directory: None,
            tty: None,
            display: None,
            check_account: false,
            credentials: None,
            silent: false,
            disallow_empty_password: false,
        }
    }
}

/// The `pam_setcred` flag of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Credentials {
    /// `PAM_ESTABLISH_CRED`.
    Establish,
    /// `PAM_REINITIALIZE_CRED` (what a screen locker that refreshes
    /// credentials on unlock passes).
    Reinitialize,
    /// `PAM_REFRESH_CRED`.
    Refresh,
}

/// The style of a PAM message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageStyle {
    /// `PAM_PROMPT_ECHO_OFF`: ask, mask the input (a password).
    PromptEchoOff,
    /// `PAM_PROMPT_ECHO_ON` (and Linux-PAM's `PAM_RADIO_TYPE`): ask, show
    /// the input.
    PromptEchoOn,
    /// `PAM_ERROR_MSG`: show as an error; no answer.
    Error,
    /// `PAM_TEXT_INFO`: show; no answer.
    Info,
}

/// One message of PAM, as the module sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Its style.
    pub style: MessageStyle,
    /// Its text (lossy UTF-8), e.g. `"Password: "`.
    pub text: String,
}

impl Message {
    /// Whether it waits for an answer (a prompt).
    pub fn needs_answer(&self) -> bool {
        matches!(
            self.style,
            MessageStyle::PromptEchoOff | MessageStyle::PromptEchoOn
        )
    }

    /// Whether it is an error message.
    pub fn is_error(&self) -> bool {
        self.style == MessageStyle::Error
    }

    /// Whether the input may be shown (`PromptEchoOn`).
    pub fn echo(&self) -> bool {
        self.style == MessageStyle::PromptEchoOn
    }
}

/// The PAM call a failure came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// `pam_start` or `pam_start_confdir` (also `pam_set_item`).
    Start,
    /// `pam_authenticate` (also `pam_get_item(PAM_USER)`).
    Authenticate,
    /// `pam_acct_mgmt`.
    Account,
    /// `pam_setcred`.
    Credentials,
}

/// A PAM failure that has no outcome of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Where it happened.
    pub stage: Stage,
    /// The PAM return code ([`crate::abi`]).
    pub code: i32,
    /// `pam_strerror`'s text for it (empty when `pam_start` gave no handle).
    pub message: String,
}

/// How a conversation ended. The QML lock maps `Success` to an unlock,
/// `Failed` to a wrong password, `MaxTries` to too many attempts and
/// everything else to a broken check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every step returned `PAM_SUCCESS` and the user is the requested one.
    Success,
    /// `pam_authenticate` returned `PAM_AUTH_ERR` (a wrong password).
    Failed,
    /// `pam_authenticate` returned `PAM_MAXTRIES`.
    MaxTries,
    /// `pam_acct_mgmt` returned `PAM_ACCT_EXPIRED`.
    AccountExpired,
    /// `pam_acct_mgmt` returned `PAM_NEW_AUTHTOK_REQD` (the password must be
    /// changed; a lock screen cannot).
    NewPasswordRequired,
    /// `pam_acct_mgmt` or `pam_authenticate` returned `PAM_PERM_DENIED`.
    PermissionDenied,
    /// Authentication succeeded for another user than the requested one
    /// (`pam_get_item(PAM_USER)`).
    WrongUser,
    /// A module returned `PAM_ABORT`.
    Aborted,
    /// The caller cancelled ([`Conversation::cancel`]).
    Cancelled,
    /// Any other failure (`PAM_USER_UNKNOWN`, `PAM_AUTHINFO_UNAVAIL`,
    /// `PAM_SYSTEM_ERR`, a service that does not exist, `PAM_CONV_ERR`
    /// from a refused answer, a failed `pam_setcred`, ...).
    Error(Failure),
}

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A message of PAM; a prompt (`needs_answer`) waits for
    /// [`Conversation::respond`].
    Message(Message),
    /// The conversation ended; the last event.
    Finished(Outcome),
}

/// Where a conversation stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// PAM runs (between prompts, while a module checks an answer).
    Running,
    /// This prompt waits for an answer.
    Prompting(Message),
    /// Over.
    Finished(Outcome),
}

/// One PAM conversation. Cheap to clone (all clones are the same
/// conversation); `!Send`. Dropping the last clone cancels it (no event is
/// delivered then).
#[derive(Clone)]
pub struct Conversation {
    inner: Rc<Inner>,
}

struct Inner {
    request: Request,
    state: RefCell<State>,
    callbacks: Rc<Callbacks>,
    /// Events waiting for delivery: an event raised while another one is
    /// being delivered (a subscriber that cancels) follows it, in order.
    queue: RefCell<VecDeque<Event>>,
    delivering: Cell<bool>,
    control: Arc<worker::Control>,
    /// The worker's channel; dropped once finished, which closes it.
    registration: RefCell<Option<Registration>>,
}

impl Inner {
    /// A report of the worker, on the loop's thread.
    fn on_report(&self, report: worker::Report) {
        if matches!(*self.state.borrow(), State::Finished(_)) {
            return;
        }
        match report {
            worker::Report::Message(message) => {
                if message.needs_answer() {
                    *self.state.borrow_mut() = State::Prompting(message.clone());
                }
                self.deliver(Event::Message(message));
            }
            worker::Report::Finished(outcome) => self.finish(outcome),
        }
    }

    /// Sets the final state, closes the channel and delivers the last event.
    fn finish(&self, outcome: Outcome) {
        *self.state.borrow_mut() = State::Finished(outcome.clone());
        let registration = self.registration.borrow_mut().take();
        self.deliver(Event::Finished(outcome));
        drop(registration);
    }

    fn deliver(&self, event: Event) {
        self.queue.borrow_mut().push_back(event);
        if self.delivering.replace(true) {
            return;
        }
        // Reset even when a subscriber panics.
        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _reset = Reset(&self.delivering);
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(event) = next else { break };
            self.callbacks.emit(&event);
        }
        // `Finished` was the last event: no callback runs again, so the
        // subscribers are let go. A callback that holds a clone of the
        // conversation (to answer its prompts) would otherwise keep it, and
        // itself, alive for ever.
        if matches!(*self.state.borrow(), State::Finished(_)) {
            self.callbacks.clear();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Dropping the last handle cancels without delivering anything.
        if !matches!(*self.state.borrow(), State::Finished(_)) {
            self.control.cancel();
        }
    }
}

type Callback = Rc<RefCell<dyn FnMut(&Event)>>;

/// The subscribers, in subscription order. Emitting walks a snapshot, so a
/// callback may subscribe, unsubscribe or drop the conversation.
struct Callbacks {
    list: RefCell<Vec<(u64, Callback)>>,
    next: Cell<u64>,
}

impl Callbacks {
    fn subscribe(self: &Rc<Self>, callback: impl FnMut(&Event) + 'static) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        let callback: Callback = Rc::new(RefCell::new(callback));
        self.list.borrow_mut().push((id, callback));
        let weak: Weak<Callbacks> = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(callbacks) = weak.upgrade() {
                let removed = {
                    let mut list = callbacks.list.borrow_mut();
                    list.iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    /// Drops every subscriber (outside the list's borrow: a callback's drop
    /// may unsubscribe or drop the conversation).
    fn clear(&self) {
        let list = std::mem::take(&mut *self.list.borrow_mut());
        drop(list);
    }

    fn emit(&self, event: &Event) {
        let snapshot: Vec<(u64, Callback)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let subscribed = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !subscribed {
                continue;
            }
            // Delivery is queued, so a callback is never re-entered by this
            // crate; a callback that runs the loop recursively could be.
            match callback.try_borrow_mut() {
                Ok(mut callback) => callback(event),
                Err(_) => log::warn!("a PAM event callback was re-entered; skipped"),
            }
        }
    }
}

/// A string for libpam: no NUL byte.
fn c_string(what: &str, bytes: &[u8]) -> Result<CString, Error> {
    CString::new(bytes).map_err(|_| Error::Invalid(format!("the {what} contains a NUL byte")))
}

impl fmt::Debug for Conversation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conversation")
            .field("service", &self.inner.request.service)
            .field("user", &self.inner.request.user)
            .finish_non_exhaustive()
    }
}

impl Conversation {
    /// Checks `request` ([`Error::Invalid`]: empty service or user, a NUL
    /// byte, a configuration directory without `pam_start_confdir`) and
    /// starts the worker on `library` ([`Error::Io`] when the thread or the
    /// channel cannot be created). Events are delivered on `event_loop`'s
    /// thread, which must be the calling thread.
    pub fn start(
        event_loop: &EventLoop,
        library: &Library,
        request: Request,
    ) -> Result<Conversation, Error> {
        if request.service.is_empty() {
            return Err(Error::Invalid(String::from("the service is empty")));
        }
        if request.user.is_empty() {
            return Err(Error::Invalid(String::from("the user is empty")));
        }
        let service = c_string("service", request.service.as_bytes())?;
        let user = c_string("user", request.user.as_bytes())?;
        let config_directory = request
            .config_directory
            .as_ref()
            .map(|directory| c_string("configuration directory", directory.as_os_str().as_bytes()))
            .transpose()?;
        let tty = request
            .tty
            .as_ref()
            .map(|tty| c_string("tty", tty.as_bytes()))
            .transpose()?;
        let display = request
            .display
            .as_ref()
            .map(|display| c_string("display", display.as_bytes()))
            .transpose()?;
        if config_directory.is_some() && !library.supports_config_directory() {
            return Err(Error::Invalid(format!(
                "a configuration directory needs pam_start_confdir, which {} lacks",
                library.path().display()
            )));
        }
        let job = worker::Job {
            symbols: library.symbols().clone(),
            service,
            user,
            config_directory,
            tty,
            display,
            check_account: request.check_account,
            credentials: request.credentials.map(|credentials| match credentials {
                Credentials::Establish => abi::PAM_ESTABLISH_CRED,
                Credentials::Reinitialize => abi::PAM_REINITIALIZE_CRED,
                Credentials::Refresh => abi::PAM_REFRESH_CRED,
            }),
            silent: if request.silent { abi::PAM_SILENT } else { 0 },
            disallow_empty: if request.disallow_empty_password {
                abi::PAM_DISALLOW_NULL_AUTHTOK
            } else {
                0
            },
        };

        let inner = Rc::new(Inner {
            request,
            state: RefCell::new(State::Running),
            callbacks: Rc::new(Callbacks {
                list: RefCell::new(Vec::new()),
                next: Cell::new(1),
            }),
            queue: RefCell::new(VecDeque::new()),
            delivering: Cell::new(false),
            control: Arc::new(worker::Control::new()),
            registration: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let (sender, registration) = event_loop.channel(move |report: worker::Report| {
            if let Some(inner) = weak.upgrade() {
                inner.on_report(report);
            }
        })?;
        *inner.registration.borrow_mut() = Some(registration);

        log::debug!(
            "starting a PAM conversation: service {:?}, user {:?}, directory {:?}",
            inner.request.service,
            inner.request.user,
            inner.request.config_directory
        );
        let control = inner.control.clone();
        std::thread::Builder::new()
            .name(String::from("hypertk-pam"))
            .spawn(move || worker::run(job, control, sender))?;
        Ok(Conversation { inner })
    }

    /// The request it was started with.
    pub fn request(&self) -> &Request {
        &self.inner.request
    }

    /// The current state.
    pub fn state(&self) -> State {
        self.inner.state.borrow().clone()
    }

    /// The prompt that waits for an answer, if any.
    pub fn pending_prompt(&self) -> Option<Message> {
        match self.state() {
            State::Prompting(message) => Some(message),
            _ => None,
        }
    }

    /// The outcome, once finished.
    pub fn outcome(&self) -> Option<Outcome> {
        match self.state() {
            State::Finished(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// Whether it is over.
    pub fn is_finished(&self) -> bool {
        matches!(self.state(), State::Finished(_))
    }

    /// Answers the pending prompt; the state goes back to
    /// [`State::Running`]. Errors (the answer is dropped and wiped either
    /// way): [`Error::Finished`], [`Error::NoPrompt`].
    pub fn respond(&self, answer: Secret) -> Result<(), Error> {
        let mut state = self.inner.state.borrow_mut();
        match *state {
            State::Finished(_) => Err(Error::Finished),
            State::Running => Err(Error::NoPrompt),
            State::Prompting(_) => {
                self.inner.control.answer(answer);
                *state = State::Running;
                Ok(())
            }
        }
    }

    /// Cancels: see the module docs. Nothing when it is over already.
    pub fn cancel(&self) {
        if self.is_finished() {
            return;
        }
        log::debug!("cancelling the PAM conversation");
        self.inner.control.cancel();
        self.inner.finish(Outcome::Cancelled);
    }

    /// Calls `callback` for every event, in order, on the loop's thread.
    pub fn subscribe(&self, callback: impl FnMut(&Event) + 'static) -> Subscription {
        if self.is_finished() && !self.inner.delivering.get() {
            // No event follows: the callback is not kept (see `deliver`).
            return Subscription::new(|| {});
        }
        self.inner.callbacks.subscribe(callback)
    }

    /// Whether `other` is the same conversation.
    pub fn same(&self, other: &Conversation) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}
