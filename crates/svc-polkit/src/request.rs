//! HyperTK, no upstream counterpart: one authentication request and its
//! conversation with the helper (protocol in [`crate::helper`]).
//!
//! **The conversation.** [`AuthRequest::start`] spawns the helper (or
//! connects to the helper socket, see [`crate::agent`]; a socket that
//! cannot be connected to falls back to the program) for a `unix-user`
//! identity: `Command` with `env_clear`, the agent's `LANG`, `LANGUAGE` and
//! `LC_MESSAGES` (the variables polkit's helper reads from its caller for
//! PAM's messages) and the options' variables,
//! `hypertk_core::reset_mask_in_child`, stdin and stdout piped, stderr
//! `/dev/null`; the cookie line is written at once. Lines from stdout are
//! read on the loop (`EventLoop::add_fd`); the exit is watched with a pidfd
//! (`pidfd_open`, `waitid(P_PIDFD)`). Each line becomes an [`AuthEvent`]:
//!
//! - `PAM_PROMPT_ECHO_OFF` / `_ON` → [`AuthEvent::Prompt`] and the state
//!   [`AuthState::Prompting`]; [`AuthRequest::respond`] writes the answer
//!   line and moves to [`AuthState::Checking`].
//! - `PAM_ERROR_MSG` → [`AuthEvent::Error`]; `PAM_TEXT_INFO` →
//!   [`AuthEvent::Info`].
//! - `SUCCESS` → [`AuthEvent::Succeeded`], state `Succeeded`, the request
//!   ends (the `BeginAuthentication` reply is sent).
//! - `FAILURE`, or the helper exiting (or closing its output, or writing a
//!   line over 64 KiB) without `SUCCESS` → [`AuthEvent::Failed`] with the
//!   number of failed attempts so far; then a new helper for the same
//!   identity starts at once (the next prompt follows), as polkit's agents
//!   retry after a wrong password. The request stays pending until it
//!   succeeds or is cancelled. A helper that ends twice or more in a row
//!   without having asked anything (a crash, a helper that is not setuid,
//!   a PAM error: polkit's helper then writes only `FAILURE`) is not
//!   started again at once: the delay before the next start is 200 ms,
//!   doubling up to 3 s, so that a broken helper is not restarted in a
//!   tight loop. The output of an exiting helper is read to
//!   its end before the exit counts, so a `SUCCESS` written just before the
//!   exit is never lost.
//! - A helper that cannot be started → [`AuthEvent::Failed`] is not sent;
//!   the request ends with `org.freedesktop.PolicyKit1.Error.Failed` and
//!   [`AuthEvent::HelperError`].
//!
//! Starting another identity stops the running helper first (its `FAILURE`
//! is not counted). A stopped helper: stdin closed, SIGTERM through its
//! pidfd (only the helper this request started), reaped through the same
//! pidfd. After `SUCCESS` the helper is only reaped: it ends by itself.
//!
//! **Secrets.** Answers are [`Secret`]s written to the pipe from a buffer
//! that is zeroed afterwards; nothing of them is logged or kept.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{
    EventLoop, Interest, Registration, Subscription, Task, reset_mask_in_child, sleep, spawn_local,
};
use hypertk_dbus::{Bus, Reply, Secret};
use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, Signal, WaitId, WaitIdOptions, pidfd_open, pidfd_send_signal, waitid,
};

use crate::agent::inherited_helper_env;
use crate::error::Error;
use crate::helper::{HelperMessage, parse_line};
use crate::identity::Identity;

pub(crate) mod shared;

use self::shared::Callbacks;

/// A line longer than this ends the attempt as a failure (HyperTK's bound;
/// polkit's helper reads at most 4096 bytes of the cookie line, its output
/// lines are short).
const MAX_LINE: usize = 64 * 1024;
/// The reads of one readiness callback (a helper that never stops talking
/// cannot starve the loop; the fd stays readable and is polled again).
const READS_PER_CALLBACK: usize = 16;
/// The delay before a helper that crashed without a word is started again
/// the second time in a row; it doubles up to [`RETRY_LIMIT`].
const RETRY_DELAY: Duration = Duration::from_millis(200);
const RETRY_LIMIT: Duration = Duration::from_secs(3);

/// Where a request stands.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum AuthState {
    /// No helper runs (before the first start, between attempts).
    #[default]
    Idle,
    /// The helper waits for an answer to this prompt.
    Prompting {
        /// The prompt's text.
        text: String,
        /// Whether the input may be shown (false: mask it).
        echo: bool,
    },
    /// An answer was sent; waiting for the helper.
    Checking,
    /// Authenticated; the request is over.
    Succeeded,
    /// Cancelled (by the user or polkitd); the request is over.
    Canceled,
    /// The helper could not run; the request is over.
    Failed,
}

/// What happened in a request, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    /// A helper started for this identity.
    Started(Identity),
    /// The helper asks (`echo` false: mask the input).
    Prompt {
        /// The prompt's text.
        text: String,
        /// Whether the input may be shown (false: mask it).
        echo: bool,
    },
    /// `PAM_ERROR_MSG`.
    Error(String),
    /// `PAM_TEXT_INFO`.
    Info(String),
    /// A wrong answer: attempt number `attempts` failed; another starts.
    Failed {
        /// The number of the failed attempt.
        attempts: u32,
    },
    /// Authenticated.
    Succeeded,
    /// Cancelled (`by_daemon`: polkitd's `CancelAuthentication`).
    Canceled {
        /// Whether polkitd cancelled the authentication (false: the user did).
        by_daemon: bool,
    },
    /// The helper could not run (its error text).
    HelperError(String),
}

/// How a request ended, for the `BeginAuthentication` reply.
pub(crate) enum Outcome {
    Succeeded,
    Cancelled,
    Failed(String),
}

/// What a request needs from its agent.
pub(crate) struct Environment {
    pub helper: PathBuf,
    pub helper_socket: Option<PathBuf>,
    pub helper_env: Vec<(OsString, OsString)>,
    pub respond_to_authority: bool,
    pub bus: Bus,
}

/// The arguments of `BeginAuthentication`, decoded.
pub(crate) struct Begin {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: BTreeMap<String, String>,
    pub cookie: String,
    pub identities: Vec<Identity>,
}

/// One `BeginAuthentication`. Cheap to clone (all clones are the same
/// request); `!Send`. The request lives until it succeeds or is cancelled,
/// whatever the caller keeps.
#[derive(Clone)]
pub struct AuthRequest {
    inner: Rc<RequestInner>,
}

struct RequestInner {
    begin: Begin,
    default_identity: Option<Identity>,
    environment: Rc<Environment>,
    callbacks: Rc<Callbacks<AuthEvent>>,
    state: RefCell<State>,
}

struct State {
    auth: AuthState,
    identity: Option<Identity>,
    attempts: u32,
    /// Attempts in a row that ended without a prompt from the helper.
    silent: u32,
    session: Option<Session>,
    next_session: u64,
    finished: bool,
    reply: Option<Reply<Outcome>>,
    /// A delayed restart, or the call to the Authority before the success
    /// is announced; dropping them cancels them.
    retry: Option<Task<()>>,
    completing: Option<Task<()>>,
}

/// One helper run: the pipes (or the socket), the watch on its output and
/// the bytes of the line being read.
struct Session {
    id: u64,
    reader: OwnedFd,
    writer: OwnedFd,
    /// Signals the helper (not for a socket).
    pidfd: Option<Rc<OwnedFd>>,
    /// Dropped with the session: the loop stops watching the output.
    _watch: Registration,
    buffer: Vec<u8>,
    /// The helper asked something (a prompt line): the attempt reached the
    /// user. Other lines do not count: polkit's helper writes `FAILURE`
    /// alone when it cannot even start PAM.
    prompted: bool,
}

/// What `spawn` made.
struct Spawned {
    reader: OwnedFd,
    writer: OwnedFd,
    pidfd: Option<OwnedFd>,
}

impl AuthRequest {
    pub(crate) fn create(
        environment: Rc<Environment>,
        begin: Begin,
        reply: Reply<Outcome>,
    ) -> AuthRequest {
        let own_uid = rustix::process::getuid().as_raw();
        let named = |identity: &&Identity| identity.user_name().is_some();
        let default_identity = begin
            .identities
            .iter()
            .filter(named)
            .find(|identity| matches!(identity, Identity::UnixUser { uid, .. } if *uid == own_uid))
            .or_else(|| {
                begin
                    .identities
                    .iter()
                    .filter(named)
                    .find(|identity| matches!(identity, Identity::UnixUser { .. }))
            })
            .cloned();
        AuthRequest {
            inner: Rc::new(RequestInner {
                begin,
                default_identity,
                environment,
                callbacks: Callbacks::new(),
                state: RefCell::new(State {
                    auth: AuthState::Idle,
                    identity: None,
                    attempts: 0,
                    silent: 0,
                    session: None,
                    next_session: 1,
                    finished: false,
                    reply: Some(reply),
                    retry: None,
                    completing: None,
                }),
            }),
        }
    }

    /// The cookie `BeginAuthentication` carried (the agent finds requests
    /// by it; it is not a secret of the user's, but nothing shows it).
    pub(crate) fn cookie(&self) -> &str {
        &self.inner.begin.cookie
    }

    /// Starts the default identity unless the prompt already started one.
    pub(crate) fn start_default(&self) {
        let idle = {
            let state = self.inner.state.borrow();
            !state.finished && state.session.is_none() && state.identity.is_none()
        };
        if idle && let Some(identity) = self.inner.default_identity.clone() {
            // A failure ended the request and told its caller already.
            let _ = self.inner.start_session(identity);
        }
    }

    /// Cancelled by polkitd (`CancelAuthentication`, or its leaving the
    /// bus) or by the agent going away.
    pub(crate) fn cancel_by_daemon(&self) {
        self.inner.cancel(true);
    }

    /// `action_id`.
    pub fn action_id(&self) -> String {
        self.inner.begin.action_id.clone()
    }

    /// `message` (translated by polkitd into the agent's locale).
    pub fn message(&self) -> String {
        self.inner.begin.message.clone()
    }

    /// `icon_name` (may be empty).
    pub fn icon_name(&self) -> String {
        self.inner.begin.icon_name.clone()
    }

    /// `details` (e.g. `polkit.caller-pid`, `polkit.message`; `program` and
    /// `command_line` for pkexec).
    pub fn details(&self) -> BTreeMap<String, String> {
        self.inner.begin.details.clone()
    }

    /// `identities`, in polkitd's order.
    pub fn identities(&self) -> Vec<Identity> {
        self.inner.begin.identities.clone()
    }

    /// The identity started automatically: the `unix-user` of this
    /// process's real uid when listed (with a name), else the first
    /// `unix-user` with a name, else `None` (then the request waits for
    /// [`AuthRequest::start`] or a cancel).
    pub fn default_identity(&self) -> Option<Identity> {
        self.inner.default_identity.clone()
    }

    /// The identity of the running or last helper.
    pub fn identity(&self) -> Option<Identity> {
        self.inner.state.borrow().identity.clone()
    }

    /// Starts (or restarts) the conversation for `identity`. Errors:
    /// `UnsupportedIdentity` (not a `unix-user` with a name, or not one of
    /// [`AuthRequest::identities`]), `Finished`, `Helper` (the request also
    /// ends then, see the module docs).
    pub fn start(&self, identity: &Identity) -> Result<(), Error> {
        if self.inner.state.borrow().finished {
            return Err(Error::Finished);
        }
        if identity.user_name().is_none() {
            return Err(Error::UnsupportedIdentity(identity.label()));
        }
        if !self.inner.begin.identities.contains(identity) {
            return Err(Error::UnsupportedIdentity(format!(
                "{} is not offered for this action",
                identity.label()
            )));
        }
        self.inner.start_session(identity.clone())
    }

    /// Answers the current prompt. Errors: `Finished`; no prompt pending
    /// (`Helper` with `ErrorKind::InvalidInput`, the answer is dropped).
    pub fn respond(&self, answer: Secret) -> Result<(), Error> {
        let mut state = self.inner.state.borrow_mut();
        if state.finished {
            return Err(Error::Finished);
        }
        if !matches!(state.auth, AuthState::Prompting { .. }) {
            return Err(Error::from(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no prompt is pending",
            )));
        }
        let Some(session) = state.session.as_ref() else {
            return Err(Error::from(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no helper is running",
            )));
        };
        // The answer and its newline in a buffer that is zeroed after the
        // write; the `Secret` zeroes its own bytes when dropped.
        let mut line = Vec::with_capacity(answer.len() + 1);
        line.extend_from_slice(answer.expose().as_bytes());
        if line.last() != Some(&b'\n') {
            line.push(b'\n');
        }
        let written = write_all(&session.writer, &line);
        wipe(&mut line);
        drop(answer);
        written?;
        state.auth = AuthState::Checking;
        Ok(())
    }

    /// The user dismissed the dialog: the helper is stopped and
    /// `BeginAuthentication` gets `Cancelled`. Nothing when already over.
    pub fn cancel(&self) {
        self.inner.cancel(false);
    }

    /// The current state.
    pub fn state(&self) -> AuthState {
        self.inner.state.borrow().auth.clone()
    }

    /// Failed attempts so far.
    pub fn attempts(&self) -> u32 {
        self.inner.state.borrow().attempts
    }

    /// Succeeded, cancelled or failed for good.
    pub fn is_finished(&self) -> bool {
        matches!(
            self.state(),
            AuthState::Succeeded | AuthState::Canceled | AuthState::Failed
        )
    }

    /// Whether `other` is the same request.
    pub fn same(&self, other: &AuthRequest) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// Calls `callback` for every event, in order.
    pub fn subscribe(&self, callback: impl FnMut(&AuthEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

impl std::fmt::Debug for AuthRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthRequest")
            .field("action_id", &self.inner.begin.action_id)
            .finish_non_exhaustive()
    }
}

/// Overwrites `bytes` with zeros in a way the optimiser may not drop.
fn wipe(bytes: &mut Vec<u8>) {
    let capacity = bytes.capacity();
    bytes.resize(capacity, 0);
    bytes.fill(0);
    std::hint::black_box(&*bytes);
}

/// Writes all of `bytes` to a non-blocking descriptor; a full pipe is an
/// error (an answer is a few bytes, the pipe is empty).
fn write_all(fd: &OwnedFd, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match rustix::io::write(fd, bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// A helper that is gone before it read the cookie line (it crashed, it was
/// not setuid) is not a failure to start it: its exit is seen like any other
/// and counts as a failed attempt.
fn tolerate_gone(written: io::Result<()>) -> io::Result<()> {
    match written {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            log::debug!("the polkit helper was gone before it read the cookie");
            Ok(())
        }
        other => other,
    }
}

fn set_nonblocking(fd: &OwnedFd) -> io::Result<()> {
    fcntl_setfl(fd, OFlags::NONBLOCK)?;
    Ok(())
}

/// Starts the helper (or connects to polkit's helper socket) and sends it
/// the user name (socket only) and the cookie line.
fn spawn(environment: &Environment, user: &str, cookie: &str) -> io::Result<Spawned> {
    let socket = environment
        .helper_socket
        .as_ref()
        .filter(|path| path.exists());
    // As polkit's agent session: a socket that exists but cannot be
    // connected to (a stale file, a socket unit that does not listen) is
    // not the end; the setuid helper is tried instead.
    let connected = socket.and_then(|path| match UnixStream::connect(path) {
        Ok(stream) => Some(stream),
        Err(error) => {
            log::warn!(
                "cannot connect to the polkit helper socket {}, spawning the helper instead: {error}",
                path.display()
            );
            None
        }
    });
    if let Some(stream) = connected {
        let writer = OwnedFd::from(stream);
        let reader = rustix::io::fcntl_dupfd_cloexec(&writer, 0)?;
        set_nonblocking(&writer)?;
        // One descriptor of the connection is non-blocking: the flag is
        // shared by the duplicates.
        tolerate_gone(write_all(&writer, format!("{user}\n{cookie}\n").as_bytes()))?;
        return Ok(Spawned {
            reader,
            writer,
            pidfd: None,
        });
    }

    let mut command = Command::new(&environment.helper);
    command
        .arg(user)
        .env_clear()
        // What polkit's helper reads from its caller (it clears the rest),
        // then the options' variables, which win.
        .envs(inherited_helper_env(&|name| std::env::var_os(name)))
        .envs(environment.helper_env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    reset_mask_in_child(&mut command);
    let mut child = command.spawn()?;
    let pid = child.id();
    let stdin = child.stdin.take().map(OwnedFd::from);
    let stdout = child.stdout.take().map(OwnedFd::from);
    // The helper is reaped through its pidfd (`waitid`), not `Child::wait`;
    // dropping the handle neither waits nor kills.
    drop(child);
    let (Some(writer), Some(reader)) = (stdin, stdout) else {
        return Err(io::Error::other("the helper's pipes are missing"));
    };
    let prepared = (|| {
        let pidfd = pidfd_open(
            Pid::from_raw(pid as i32).ok_or_else(|| io::Error::other("invalid helper pid"))?,
            PidfdFlags::empty(),
        )?;
        set_nonblocking(&writer)?;
        set_nonblocking(&reader)?;
        tolerate_gone(write_all(&writer, format!("{cookie}\n").as_bytes()))?;
        Ok::<_, io::Error>(pidfd)
    })();
    match prepared {
        Ok(pidfd) => Ok(Spawned {
            reader,
            writer,
            pidfd: Some(pidfd),
        }),
        Err(error) => {
            // Never leave a helper behind that nobody watches.
            if let Some(pid) = Pid::from_raw(pid as i32) {
                let _ = rustix::process::kill_process(pid, Signal::TERM);
            }
            drop(writer);
            Err(error)
        }
    }
}

/// Stops a helper run: the pipes close, the loop stops watching, and the
/// helper is told to end with SIGTERM when `term` (only the one this
/// session started: the pidfd names it).
fn stop_session(session: Session, term: bool) {
    let Session { pidfd, .. } = session;
    // The rest of the session drops here: writer first (the helper sees
    // EOF), then the watch and the reader.
    if term && let Some(pidfd) = pidfd {
        match pidfd_send_signal(&pidfd, Signal::TERM) {
            Ok(()) | Err(Errno::SRCH) => {}
            Err(error) => log::debug!("signalling the polkit helper failed: {error}"),
        }
    }
}

/// Watches a helper's pidfd and reaps it when it exits; the watch lives
/// until then, whatever happens to the request.
fn watch_exit(pidfd: Rc<OwnedFd>, request: Weak<RequestInner>, session: u64) -> io::Result<()> {
    let event_loop =
        EventLoop::current().ok_or_else(|| io::Error::other("this thread has no event loop"))?;
    let cell: Rc<RefCell<Option<Registration>>> = Rc::default();
    let own = cell.clone();
    let fd = pidfd.clone();
    let registration = event_loop.add_fd(pidfd.as_fd(), Interest::READABLE, move |_| {
        match waitid(
            WaitId::PidFd(fd.as_fd()),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
        ) {
            // Not exited yet (a stop or continue is not reported here).
            Ok(None) => return,
            Ok(Some(_)) => {}
            // Already reaped elsewhere: gone all the same.
            Err(_) => {}
        }
        // The registration goes with the process.
        let registration = own.borrow_mut().take();
        drop(registration);
        if let Some(request) = request.upgrade() {
            request.on_exit(session);
        }
    })?;
    *cell.borrow_mut() = Some(registration);
    Ok(())
}

impl RequestInner {
    fn emit(&self, event: AuthEvent) {
        self.callbacks.emit(&event);
    }

    fn is_current(&self, id: u64) -> bool {
        self.state
            .borrow()
            .session
            .as_ref()
            .is_some_and(|session| session.id == id)
    }

    /// Starts a helper for `identity` (stopping the running one first).
    fn start_session(self: &Rc<Self>, identity: Identity) -> Result<(), Error> {
        let Some(user) = identity.user_name().map(str::to_owned) else {
            return Err(Error::UnsupportedIdentity(identity.label()));
        };
        let (previous, id) = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return Err(Error::Finished);
            }
            state.retry = None;
            let id = state.next_session;
            state.next_session += 1;
            (state.session.take(), id)
        };
        if let Some(previous) = previous {
            stop_session(previous, true);
        }
        match self.launch(&user, id) {
            Ok(session) => {
                {
                    let mut state = self.state.borrow_mut();
                    state.session = Some(session);
                    state.identity = Some(identity.clone());
                    state.auth = AuthState::Idle;
                }
                self.emit(AuthEvent::Started(identity));
                Ok(())
            }
            Err(error) => {
                let text = error.to_string();
                self.fail(text);
                Err(Error::from(error))
            }
        }
    }

    /// Spawns the helper and registers its output and exit with the loop.
    fn launch(self: &Rc<Self>, user: &str, id: u64) -> io::Result<Session> {
        let event_loop = EventLoop::current()
            .ok_or_else(|| io::Error::other("this thread has no event loop"))?;
        let spawned = spawn(&self.environment, user, &self.begin.cookie)?;
        let pidfd = spawned.pidfd.map(Rc::new);
        let watched = (|| {
            let weak = Rc::downgrade(self);
            let watch = event_loop.add_fd(spawned.reader.as_fd(), Interest::READABLE, {
                let weak = weak.clone();
                move |_| {
                    if let Some(request) = weak.upgrade() {
                        request.pump(id);
                    }
                }
            })?;
            if let Some(pidfd) = &pidfd {
                watch_exit(pidfd.clone(), weak, id)?;
            }
            Ok::<_, io::Error>(watch)
        })();
        match watched {
            Ok(watch) => Ok(Session {
                id,
                reader: spawned.reader,
                writer: spawned.writer,
                pidfd,
                _watch: watch,
                buffer: Vec::new(),
                prompted: false,
            }),
            Err(error) => {
                // A helper nobody watches would stay a zombie: end it now.
                if let Some(pidfd) = &pidfd {
                    let _ = pidfd_send_signal(pidfd, Signal::KILL);
                    let _ = waitid(WaitId::PidFd(pidfd.as_fd()), WaitIdOptions::EXITED);
                }
                Err(error)
            }
        }
    }

    /// Reads what the helper wrote and handles its lines, until the pipe is
    /// empty, closed, or the session is over.
    fn pump(self: &Rc<Self>, id: u64) {
        for _ in 0..READS_PER_CALLBACK {
            let mut chunk = [0u8; 4096];
            let (read, lines, overflow) = {
                let mut state = self.state.borrow_mut();
                let Some(session) = state.session.as_mut().filter(|s| s.id == id) else {
                    return;
                };
                let read = match rustix::io::read(&session.reader, &mut chunk) {
                    Ok(0) => Read::Eof,
                    Ok(count) => Read::Data(count),
                    Err(Errno::AGAIN) => Read::Empty,
                    Err(Errno::INTR) => continue,
                    Err(_) => Read::Eof,
                };
                if let Read::Data(count) = read {
                    session.buffer.extend_from_slice(&chunk[..count]);
                }
                let mut lines = Vec::new();
                while let Some(end) = session.buffer.iter().position(|&b| b == b'\n') {
                    let rest = session.buffer.split_off(end + 1);
                    session.buffer.pop();
                    lines.push(std::mem::replace(&mut session.buffer, rest));
                }
                let overflow = session.buffer.len() > MAX_LINE;
                (read, lines, overflow)
            };
            for line in lines {
                self.on_line(id, &line);
                if !self.is_current(id) {
                    return;
                }
            }
            if overflow {
                log::warn!("a polkit helper line exceeded {MAX_LINE} bytes; the attempt failed");
                self.attempt_failed(id);
                return;
            }
            match read {
                Read::Data(_) => {}
                Read::Empty => return,
                Read::Eof => {
                    self.attempt_failed(id);
                    return;
                }
            }
        }
    }

    fn on_line(self: &Rc<Self>, id: u64, line: &[u8]) {
        match parse_line(line) {
            HelperMessage::PromptEchoOff(text) => self.prompt(id, text, false),
            HelperMessage::PromptEchoOn(text) => self.prompt(id, text, true),
            HelperMessage::Error(text) => self.emit(AuthEvent::Error(text)),
            HelperMessage::Info(text) => self.emit(AuthEvent::Info(text)),
            HelperMessage::Success => self.succeed(id),
            HelperMessage::Failure => self.attempt_failed(id),
            HelperMessage::Unknown(_) => {
                log::warn!("a polkit helper line was not understood; ignored");
            }
        }
    }

    fn prompt(&self, id: u64, text: String, echo: bool) {
        {
            let mut state = self.state.borrow_mut();
            if let Some(session) = state.session.as_mut().filter(|s| s.id == id) {
                session.prompted = true;
            }
            state.auth = AuthState::Prompting {
                text: text.clone(),
                echo,
            };
        }
        self.emit(AuthEvent::Prompt { text, echo });
    }

    /// The helper exited (reaped by the pidfd watch): what it wrote is read
    /// first, then an attempt without `SUCCESS` failed.
    fn on_exit(self: &Rc<Self>, id: u64) {
        self.pump(id);
        if self.is_current(id) {
            self.attempt_failed(id);
        }
    }

    /// An attempt ended without success: `FAILURE`, an exit or EOF without
    /// `SUCCESS`, or a line that was too long. Another helper starts for the
    /// same identity (the user cancels to stop).
    fn attempt_failed(self: &Rc<Self>, id: u64) {
        let (session, attempts, identity, silent, generation) = {
            let mut state = self.state.borrow_mut();
            if state.finished || !state.session.as_ref().is_some_and(|s| s.id == id) {
                return;
            }
            let session = state.session.take();
            let prompted = session.as_ref().is_some_and(|s| s.prompted);
            state.silent = if prompted { 0 } else { state.silent + 1 };
            state.attempts += 1;
            state.auth = AuthState::Idle;
            (
                session,
                state.attempts,
                state.identity.clone(),
                state.silent,
                state.next_session,
            )
        };
        if let Some(session) = session {
            stop_session(session, true);
        }
        self.emit(AuthEvent::Failed { attempts });
        let Some(identity) = identity else { return };
        {
            let state = self.state.borrow();
            if state.finished || state.next_session != generation {
                // A callback of `Failed` cancelled the request or started a
                // helper (for another identity) itself.
                return;
            }
        }
        if silent < 2 {
            // Polkit's agents retry at once after a wrong answer; the first
            // attempt that ended without a prompt too.
            let _ = self.start_session(identity);
            return;
        }
        // A helper that keeps ending without a prompt (not setuid, no PAM
        // service) is not hammered: the delay doubles up to a limit.
        let delay = RETRY_DELAY
            .saturating_mul(1 << (silent - 2).min(8))
            .min(RETRY_LIMIT);
        let weak = Rc::downgrade(self);
        let task = spawn_local(async move {
            sleep(delay).await;
            if let Some(request) = weak.upgrade() {
                request.state.borrow_mut().retry = None;
                let _ = request.start_session(identity);
            }
        });
        self.state.borrow_mut().retry = Some(task);
    }

    /// `SUCCESS`: the helper has told the Authority itself (unless asked to
    /// here).
    fn succeed(self: &Rc<Self>, id: u64) {
        let (session, respond) = {
            let mut state = self.state.borrow_mut();
            if state.finished || !state.session.as_ref().is_some_and(|s| s.id == id) {
                return;
            }
            state.auth = AuthState::Checking;
            (state.session.take(), self.environment.respond_to_authority)
        };
        // The helper ends by itself after `SUCCESS`; its exit is reaped by
        // the pidfd watch.
        if let Some(session) = session {
            stop_session(session, false);
        }
        if !respond {
            self.complete();
            return;
        }
        let identity = self.state.borrow().identity.clone();
        let weak = Rc::downgrade(self);
        let environment = self.environment.clone();
        let cookie = self.begin.cookie.clone();
        let task = spawn_local(async move {
            if let Some(identity) = identity {
                let uid = rustix::process::getuid().as_raw();
                let result = environment
                    .bus
                    .call(
                        "org.freedesktop.PolicyKit1",
                        "/org/freedesktop/PolicyKit1/Authority",
                        "org.freedesktop.PolicyKit1.Authority",
                        "AuthenticationAgentResponse2",
                        &(uid, cookie.as_str(), identity.to_dbus()),
                    )
                    .await;
                if let Err(error) = result {
                    log::warn!("AuthenticationAgentResponse2 failed: {error}");
                }
            }
            if let Some(request) = weak.upgrade() {
                request.complete();
            }
        });
        self.state.borrow_mut().completing = Some(task);
    }

    /// The request succeeded: the event, the state and the reply.
    fn complete(&self) {
        let reply = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            state.auth = AuthState::Succeeded;
            state.reply.take()
        };
        self.emit(AuthEvent::Succeeded);
        if let Some(reply) = reply {
            reply.send(Outcome::Succeeded);
        }
        self.finish_tasks();
    }

    /// Cancelled by the user (`by_daemon` false) or polkitd.
    fn cancel(&self, by_daemon: bool) {
        let (session, reply) = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            state.auth = AuthState::Canceled;
            state.retry = None;
            (state.session.take(), state.reply.take())
        };
        if let Some(session) = session {
            stop_session(session, true);
        }
        self.emit(AuthEvent::Canceled { by_daemon });
        if let Some(reply) = reply {
            reply.send(Outcome::Cancelled);
        }
        self.finish_tasks();
    }

    /// The helper could not run: the request ends.
    fn fail(&self, text: String) {
        let (session, reply) = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            state.auth = AuthState::Failed;
            state.retry = None;
            (state.session.take(), state.reply.take())
        };
        if let Some(session) = session {
            stop_session(session, true);
        }
        self.emit(AuthEvent::HelperError(text.clone()));
        if let Some(reply) = reply {
            reply.send(Outcome::Failed(text));
        }
        self.finish_tasks();
    }

    /// Drops the tasks of a finished request (not from inside them: the
    /// running one is cancelled by being dropped after its last await).
    fn finish_tasks(&self) {
        let (retry, completing) = {
            let mut state = self.state.borrow_mut();
            (state.retry.take(), state.completing.take())
        };
        drop(retry);
        drop(completing);
    }
}

/// One read of the helper's output.
enum Read {
    Data(usize),
    Empty,
    Eof,
}
