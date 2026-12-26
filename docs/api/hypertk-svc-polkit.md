# `hypertk-svc-polkit`: the binding contract (batch 4)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-polkit/src` (listed in section 4); their
doc comments, each module's documentation included, are part of this
contract. Where something cannot work as written, implement the closest
working form, keep every dependant compiling (hyper-shell-rust too), and
report it under `contract_issues`.

## 1. What it is

The session's polkit authentication agent. The QML shell runs `pkexec`
(`Core/js/uninstall.js`), which needs an agent in the session; HyperDE's
Rust shell is that agent: it serves
`org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus,
registers it with polkitd for the session, and turns each
`BeginAuthentication` into an [`AuthRequest`] the shell shows as a dialog.
The authentication itself is done by polkit's `polkit-agent-helper-1`
(setuid, PAM), driven over its stdin/stdout protocol; the shell never
sees PAM.

Dependencies (as the contract phase wrote them; the build agent of the crate owns its manifest from here on (one write of the complete file per change; only dependencies already in `[workspace.dependencies]`, a missing one is reported under `missing_crates`; the root manifest stays the architect's); keep the `[[test]] name = "agent"`, `harness = false` entry, whose file `tests/agent.rs` is a stub to replace): `hypertk-core`, `hypertk-dbus`, `zbus`,
`futures-lite`, `rustix` (pipes, `pidfd_open`, `waitid`, `kill`), `libc`
(`getpwuid_r`, `getgrgid_r`: both libcs have them; rustix has no user
database), `log`; dev: `hypertk-dbus` (feature `testing`), `async-io`.
`#![deny(unsafe_code)]` in `lib.rs`: the `getpwuid_r`/`getgrgid_r` calls
need `unsafe`; they live in `src/identity.rs` behind
`#[allow(unsafe_code)]` on that one private function each, with
`// SAFETY:` comments (buffers sized by `sysconf(_SC_GETPW_R_SIZE_MAX)`,
retried with a larger buffer on `ERANGE`). No dependency on the `hypertk`
crate.

Threading and pattern as batch 3 (`docs/api/hypertk-svc-system.md`
section 1): `!Send` objects on a `&Bus` and the thread's `EventLoop`;
`Served` + `Forwarder` + `SenderGate` (`hypertk-dbus`) for the served
interface; `Secret` for answers.

## 2. Ownership for the build phase

One agent, slug `svc-bluetooth-polkit`, owns this crate (and
`hypertk-svc-bluetooth`), every file but `lib.rs` (final), the manifest
included. Private submodules go into a module's own directory. Stubs start
with `#![allow(unused_variables, dead_code)]`; the owner removes it.

| files | contents |
|---|---|
| `src/error.rs` | `Error` (final) |
| `src/identity.rs` | `Identity`, `Subject`, the user/group name lookups |
| `src/helper.rs` | the helper protocol's pure parts: `HelperMessage`, `parse_line`, `unescape`, `escape` |
| `src/request.rs` | `AuthRequest`: the conversation, retries, cancellation |
| `src/agent.rs` | `PolkitAgent`: the served interface, registration, session id, locale |
| `tests/*.rs`, `tests/support/` | the tests of section 6, the fake Authority and logind, the fake helper |

## 3. Interfaces and their sources

| what | bus, name, path | written from |
|---|---|---|
| agent | served on the system bus: `org.freedesktop.PolicyKit1.AuthenticationAgent` at `PolkitAgentOptions::object_path` (default `/org/freedesktop/PolicyKit1/AuthenticationAgent`) | polkit 128 `data/org.freedesktop.PolicyKit1.AuthenticationAgent.xml` |
| authority | `org.freedesktop.PolicyKit1` at `/org/freedesktop/PolicyKit1/Authority`: `RegisterAuthenticationAgent(subject, locale, object_path)`, `UnregisterAuthenticationAgent(subject, object_path)`, `AuthenticationAgentResponse2(uid, cookie, identity)`; identity and subject structs; error names | `data/org.freedesktop.PolicyKit1.Authority.xml` |
| helper | `polkit-agent-helper-1 <user>`; cookie line on stdin; `PAM_*` and `SUCCESS`/`FAILURE` lines on stdout; escaping; the socket-activated variant | polkit 128 `src/polkitagent/polkitagenthelper-pam.c`, `polkitagenthelperprivate.c`, `polkitagentsession.c`, read for these protocol facts only; GLib's documented `g_strescape`/`g_strcompress` behaviour |
| session id | `org.freedesktop.login1`: `GetSessionByPID(u) → o`, the session's `Id` property | `org.freedesktop.login1(5)` (installed; elogind has the same interface) |

polkit is LGPL: no polkit code is translated; the stubs' module docs
restate the protocol facts.

## 4. Public items

Generated from the stubs; the stubs and their doc comments are
authoritative. `Secret` and `SenderGate` come from `hypertk-dbus`
(`docs/api/hypertk-svc-network.md` section 4 lists them).

```rust
// crates/svc-polkit/src/lib.rs
pub mod agent;
pub mod error;
pub mod helper;
pub mod identity;
pub mod request;
pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Secret};
pub use agent::{ DEFAULT_AGENT_PATH, DEFAULT_HELPER, DEFAULT_HELPER_SOCKET, PolkitAgent, PolkitAgentEvent, PolkitAgentOptions, };
pub use error::Error;
pub use helper::HelperMessage;
pub use identity::{Identity, Subject};
pub use request::{AuthEvent, AuthRequest, AuthState};

// crates/svc-polkit/src/error.rs
#[derive(Clone, Debug)]
pub enum Error {
    Dbus(hypertk_dbus::Error),
    NoSession,
    Unavailable,
    UnsupportedIdentity(String),
    Helper(Arc<std::io::Error>),
    Finished,
}

// crates/svc-polkit/src/identity.rs
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    UnixUser { uid: u32, name: Option<String> },
    UnixGroup { gid: u32, name: Option<String> },
    UnixNetgroup { name: String },
    Other { kind: String },
}
impl Identity {
    pub fn from_dbus(kind: &str, details: &BTreeMap<String, OwnedValue>) -> Identity;
    pub fn to_dbus(&self) -> (String, BTreeMap<String, OwnedValue>);
    pub fn user_name(&self) -> Option<&str>;
    pub fn label(&self) -> String;
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    UnixSession { session_id: String },
}
impl Subject {
    pub fn to_dbus(&self) -> (String, BTreeMap<String, OwnedValue>);
}

// crates/svc-polkit/src/helper.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperMessage {
    PromptEchoOff(String),
    PromptEchoOn(String),
    Error(String),
    Info(String),
    Success,
    Failure,
    Unknown(String),
}
pub fn parse_line(line: &[u8]) -> HelperMessage;
pub fn unescape(text: &[u8]) -> Vec<u8>;
pub fn escape(text: &[u8]) -> String;

// crates/svc-polkit/src/request.rs
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum AuthState {
    Idle,
    Prompting { text: String, echo: bool },
    Checking,
    Succeeded,
    Canceled,
    Failed,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    Started(Identity),
    Prompt { text: String, echo: bool },
    Error(String),
    Info(String),
    Failed { attempts: u32 },
    Succeeded,
    Canceled { by_daemon: bool },
    HelperError(String),
}
#[derive(Clone)]
pub struct AuthRequest { /* private */ }
impl AuthRequest {
    pub fn action_id(&self) -> String;
    pub fn message(&self) -> String;
    pub fn icon_name(&self) -> String;
    pub fn details(&self) -> BTreeMap<String, String>;
    pub fn identities(&self) -> Vec<Identity>;
    pub fn default_identity(&self) -> Option<Identity>;
    pub fn identity(&self) -> Option<Identity>;
    pub fn start(&self, identity: &Identity) -> Result<(), Error>;
    pub fn respond(&self, answer: Secret) -> Result<(), Error>;
    pub fn cancel(&self);
    pub fn state(&self) -> AuthState;
    pub fn attempts(&self) -> u32;
    pub fn is_finished(&self) -> bool;
    pub fn same(&self, other: &AuthRequest) -> bool;
    pub fn subscribe(&self, callback: impl FnMut(&AuthEvent) + 'static) -> Subscription;
}

// crates/svc-polkit/src/agent.rs
pub const DEFAULT_AGENT_PATH: &str = "/org/freedesktop/PolicyKit1/AuthenticationAgent";
pub const DEFAULT_HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";
pub const DEFAULT_HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";
pub const ERROR_CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
pub const ERROR_FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolkitAgentOptions {
    pub session_id: Option<String>,
    pub locale: Option<String>,
    pub object_path: String,
    pub helper: PathBuf,
    pub helper_socket: Option<PathBuf>,
    pub helper_env: Vec<(OsString, OsString)>,
    pub respond_to_authority: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolkitAgentEvent {
    Registered(String),
    Unregistered,
    RegistrationFailed(String),
}
pub struct PolkitAgent { /* private */ }
impl PolkitAgent {
    pub async fn register(system: &Bus, options: PolkitAgentOptions, prompt: impl FnMut(AuthRequest) + 'static) -> Result<PolkitAgent, Error>;
    pub fn session_id(&self) -> String;
    pub fn is_registered(&self) -> bool;
    pub fn pending(&self) -> Vec<AuthRequest>;
    pub fn subscribe(&self, callback: impl FnMut(&PolkitAgentEvent) + 'static) -> Subscription;
}
```

## 5. Semantics beyond the doc comments

- **Request lifecycle.** `BeginAuthentication` → `AuthRequest` → prompt
  callback → helper started for `default_identity()` (when there is one)
  → events → the method's reply when the request ends (success: empty
  reply; cancel: `org.freedesktop.PolicyKit1.Error.Cancelled`; helper
  cannot run: `org.freedesktop.PolicyKit1.Error.Failed`). Requests are
  independent (several cookies may be pending); `PolkitAgent::pending`
  lists them oldest first.
- **Helper process.** `std::process::Command` with `env_clear()` plus
  `LANG`, `LANGUAGE` and `LC_MESSAGES` from the agent's own environment
  (the only variables polkit's helper reads from its caller before it
  clears its own environment, `polkitagenthelper-pam.c`; PAM's prompts and
  messages are localized with them), then `helper_env` (which wins),
  `hypertk_core::reset_mask_in_child`, stdin and stdout
  pipes (non-blocking on our side), stderr `/dev/null`; argv `[helper,
  user_name]`. The cookie line is written right after the spawn. Stdout is
  read on the loop with `EventLoop::add_fd`, split into lines (a line
  longer than 64 KiB ends the attempt as a failure: HyperTK's bound); the
  exit is watched through `rustix::process::pidfd_open` and
  `waitid(P_PIDFD)` registered with `add_fd`. Stopping: close stdin,
  `kill(pid, SIGTERM)` (only this helper's pid), reap through the pidfd.
  With the helper socket (`helper_socket` set and the path existing):
  connect (`AF_UNIX`, `SOCK_STREAM`), write the user name line and the
  cookie line, then the same protocol on the socket; stopping closes it.
  A socket that exists but cannot be connected to (a stale file, a socket
  unit that does not listen) is logged at warning level and the helper
  program is spawned instead, as polkit's agent session does
  (`polkitagentsession.c`: "falling back to spawn suid helper instead").
- **Retries.** `FAILURE` (or an exit/EOF without `SUCCESS`, or a line over
  64 KiB) counts an attempt (`Failed { attempts }`) and starts a new helper
  for the same identity at once; there is no attempt limit (the user
  cancels). Restarting for another identity with `start` does not count.
  *Build phase:* a helper that ends twice or more in a row without having
  written a prompt (it crashes, is not setuid, or cannot start PAM: polkit's
  helper then writes `FAILURE` alone) is started again after
  200 ms, doubling up to 3 s, instead of at once (a broken helper is not
  restarted in a tight loop); the first retry is still immediate. The
  output of an exiting helper is read to its end first, so a `SUCCESS`
  written just before the exit is never lost.
- **Answers.** `respond` writes `answer` + `\n` from a buffer that is
  zeroed after the write (the `Secret` is dropped, zeroing its own);
  `PAM_PROMPT_ECHO_ON` answers are written the same way. A `respond` while
  no prompt is pending is refused (the answer is dropped, never queued).
- **`respond_to_authority`.** After `SUCCESS` and before the reply, the
  agent calls `AuthenticationAgentResponse2(getuid(), cookie, identity)`;
  its failure is logged and the request still succeeds (the helper may
  have answered already).
- **Session and locale** (`agent.rs` docs); the subject is
  `("unix-session", {"session-id": <s>})`.
- **Identities.** `unix-user` `uid` (`u`) → name by `getpwuid_r`;
  `unix-group` `gid` → `getgrgid_r`; unknown kinds kept as `Other`.
  `default_identity`: the `unix-user` whose uid is this process's real
  uid, else the first `unix-user` with a name.
- **Sender check.** `SenderGate::follow` on a `NameWatch` of
  `org.freedesktop.PolicyKit1`; both methods call `check` first.
- **Secrets.** Answers never reach a log, an event, `Debug` output or a
  file; `AuthEvent` carries prompts and PAM messages only (PAM messages are
  not secret).

## 6. Tests and where their expectations come from

No test runs the real `polkit-agent-helper-1`, `pkexec` or a PAM
conversation, or talks to the real polkitd or logind.

- **Fake Authority and logind** (`tests/support/fake_polkit.rs`): on a
  private bus standing in for the system bus, a zbus blocking connection
  owning `org.freedesktop.PolicyKit1` serves the Authority's three methods
  (signatures from `Authority.xml`), records their arguments and the
  caller, and can call `BeginAuthentication(action_id, message, icon,
  details, cookie, identities)` and `CancelAuthentication(cookie)` on the
  registered agent (its unique name, the registered path) and wait for the
  reply. A second connection owning `org.freedesktop.login1` serves
  `GetSessionByPID` returning `/org/freedesktop/login1/session/c7` and
  that object's `Id` "c7" (`org.freedesktop.login1(5)`).
- **Fake helper**: the integration test binary itself (`[[test]]` with
  `harness = false`; its `main` acts as the helper when the environment
  variable `HYPERTK_FAKE_POLKIT_HELPER` names a scenario, else it runs the
  tests); the agent is configured with `helper:
  std::env::current_exe()`, `helper_socket: None`, `helper_env:
  [("HYPERTK_FAKE_POLKIT_HELPER", scenario), ("HYPERTK_FAKE_POLKIT_LOG",
  <file under CARGO_TARGET_TMPDIR>)]`. The fake helper checks what the
  protocol facts require (exactly one argument; the first stdin line is
  the cookie, newline-terminated), writes its argv and the cookie to the
  log file (never a password: the scenario compares the answer itself
  and logs only "match"/"mismatch"), and plays the scenario's lines:
  `ok`: `PAM_TEXT_INFO Welcome\n`, `PAM_PROMPT_ECHO_OFF Password: \n`,
  reads a line, `SUCCESS` when it is `right-password`, else
  `PAM_ERROR_MSG Authentication failure\n` and `FAILURE`; `escape`: a
  prompt escaped as `g_strescape` documents (`Pass\tw\303\266rd:` →
  "Pass\twörd:"); `hang`: a prompt and then no output until stdin closes
  or SIGTERM; `crash`: exits 1 at once.
- Expectations (sources in brackets):
  - **Register** [`Authority.xml`; `login1(5)`]: with `session_id:
    Some("c2")` the fake records `RegisterAuthenticationAgent(("unix-session",
    {"session-id": <"c2">}), locale, "/org/freedesktop/PolicyKit1/AuthenticationAgent")`;
    without it and without `XDG_SESSION_ID` `GetSessionByPID(<own pid>)`
    is called and the subject has "c7"; with `XDG_SESSION_ID=c9` (and no
    option) logind is not asked and the subject has "c9" (the cases that
    depend on the environment run in a child process of the test binary
    whose whole environment the test chose: `env_clear`, `PATH` and the
    variables of the case; the test process's own environment is never
    changed, and a login session's `XDG_SESSION_ID` does not matter);
    `locale: Some("de_DE.UTF-8")` is passed as given; dropping the
    agent records `UnregisterAuthenticationAgent` with the same subject
    and path; the fake releasing the name and a new owner → a new
    registration, `Registered` again.
  - **Conversation** [helper protocol facts]: `BeginAuthentication("org.example.run",
    "Authentication is needed", "dialog-password", {"program":
    "/usr/bin/true"}, "cookie-1", [("unix-user", {"uid": <own uid>})])`
    → the prompt gets a request with those values, `default_identity()` =
    `UnixUser { uid, name }` with `name` = the output of `id -un` (the
    system's tool, run with `env_clear` and `PATH`); events in order
    `Started`, `Info("Welcome")`, `Prompt { text: "Password: ", echo:
    false }` (one trailing space kept, the newline stripped);
    `respond("wrong")` → `Error("Authentication failure")`, `Failed {
    attempts: 1 }`, `Started`, `Info`, `Prompt` again; `respond("right-password")`
    → `Succeeded`, and the fake's `BeginAuthentication` call returns an
    empty reply; the log shows argv `[helper, <id -un>]` twice and the
    cookie "cookie-1" twice, and no password.
  - `escape` scenario → `Prompt { text: "Pass\twörd:" }`; unit tests of
    `unescape`/`escape` [GLib's documented escapes]: `\b \f \n \r \t \v
    \\ \"`, three-digit octal (`\303\266` → "ö" bytes), one- and two-digit
    octal (`\0`, `\12`), unknown `\q` → `q`; `escape(unescape(x))`
    round-trips the escaped forms; `parse_line` of every message kind,
    `SUCCESS` and `FAILURE` as prefixes, unknown lines.
  - **Cancel**: `hang` scenario, `request.cancel()` → `Canceled {
    by_daemon: false }`, the helper's pid exits (reaped: the pidfd reports
    it), the fake's call returns `org.freedesktop.PolicyKit1.Error.Cancelled`;
    the fake's `CancelAuthentication("cookie-1")` → `Canceled { by_daemon:
    true }` and the same error; `CancelAuthentication("nope")` →
    `org.freedesktop.PolicyKit1.Error.Failed`.
  - **Helper failures**: `crash` → `Failed { attempts: 1 }` and a new
    attempt (crash again: the test cancels after two); a helper path that
    does not exist → `HelperError`, the call returns
    `org.freedesktop.PolicyKit1.Error.Failed`.
  - **Identities** [`Authority.xml`]: `[("unix-group", {"gid": <u 0>}),
    ("unix-user", {"uid": <u own uid>})]` → `default_identity` the user;
    `start(&UnixGroup ...)` → `UnsupportedIdentity`; an identity with a
    wrong value type → `Other`.
  - **`respond_to_authority: true`** → after `SUCCESS` the fake records
    `AuthenticationAgentResponse2(<own uid>, "cookie-1", ("unix-user",
    {"uid": <own uid>}))` before the reply.
  - **Sender check**: `BeginAuthentication` from an unrelated connection
    → `org.freedesktop.DBus.Error.AccessDenied`, no prompt.
  - **Several requests**: two cookies pending → `pending()` both, oldest
    first; finishing one leaves the other.

## 7. Build-phase notes (the `svc-bluetooth-polkit` agent)

Where the implementation is more specific than sections 1 to 6, or differs:

- **Stopping a helper** signals it through its pidfd
  (`pidfd_send_signal(SIGTERM)`), not `kill(pid)`: the signal can only reach
  the process the pidfd names, never a recycled pid. After `SUCCESS` the
  helper is not signalled, only reaped (it ends by itself). A helper
  that outlives its request is reaped by a watch of its own.
- **Backoff** after silent failures: section 5, "Retries".
- **`default_identity`** is the `unix-user` of the real uid *when it has a
  name*, else the first `unix-user` with a name.
- **`start`** refuses (`UnsupportedIdentity`) an identity that is not one of
  `identities()`, whatever its kind; a failed `start` spawn ends the request
  (`HelperError`, reply `Failed`) and returns `Error::Helper`.
- **A `BeginAuthentication` with the cookie of a pending request** is
  answered with `...Error.Failed` and creates no request.
- *Review:* **a cookie that cannot be one line** (empty, containing `\n`
  or NUL, or 4096 bytes and more: the helper reads one line of at most
  4096 bytes) is answered with `...Error.Failed` and starts no helper: its
  rest would reach the helper as the answer to the first prompt.
- *Review:* **finished requests are forgotten** by the agent when the next
  `BeginAuthentication` or `CancelAuthentication` arrives (they were kept
  until `pending()` was called).
- **polkitd leaving the bus or getting a new owner** cancels every pending
  request (`Canceled { by_daemon: true }`, reply `Cancelled`): polkitd
  forgets them with its process. Dropping the agent does the same.
- **`respond`** writes to a non-blocking pipe; a full pipe is
  `Error::Helper` (an answer is a few bytes, the pipe is empty).
- **Errors of the served methods** are built by hand (`AgentError`): the
  `DBusError` derive would name a wrapped `zbus::Error` `org.freedesktop.zbus.Error`
  and lose `AccessDenied`.
- **Tests.** `tests/agent.rs` (`harness = false`) is the fake helper and
  the 26 tests; arguments that do not start with `-` filter the tests by
  name, `--list` lists them. The four that depend on `XDG_SESSION_ID` and
  the locale variables (`session_and_locale_come_from_the_environment`,
  `the_session_comes_from_xdg_session_id`,
  `without_any_session_there_is_an_error`,
  `the_helper_gets_the_locale_variables_only`: the fake helper logs
  `LANG`, `LANGUAGE`, `LC_MESSAGES` and the names of every other variable
  it got, and only those three are there) start the binary again with that
  test's name and a cleared environment (`PATH`, the marker
  `HYPERTK_POLKIT_TEST_CHILD` and the case's variables) and assert that the
  child passed, so they check the same in a login session as outside one.
  Unit tests of `helper` (parsing, `unescape`, `escape`, round trips), of
  `identity` and of the environment lookups (`session_in`: option, then
  `XDG_SESSION_ID`, empty values count as unset; `locale_in`: `LC_ALL`,
  `LC_MESSAGES`, `LANG`, else `C`; `inherited_helper_env`) are in the
  library. `a_socket_that_does_not_connect_falls_back_to_the_helper` binds
  a socket path, drops the listener (a stale file) and expects the request
  to run through the helper program.

**Done** (the `svc-bluetooth-polkit` agent, for this crate): builds, tests
pass, clippy `-D warnings`, the glibc check, and `cargo check --offline
--workspace --all-targets` in HyperTK and hyper-shell-rust.
