# `hypertk-svc-pam`: the binding contract (batch 6)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-pam/src`; their doc comments are part of
this contract (the module docs of `conversation.rs` fix the order of the
PAM calls, the conversation function, delivery and cancel). Where something
cannot work as written, implement the closest working form, keep every
dependant compiling (also hyper-shell-rust), and report it under
`contract_issues`.

## 1. What it is

PAM conversations for the lock screen, as the QML shell's
`Modules/Lock/PamAuthenticator.qml` gets them from quickshell's
`PamContext` (observed behaviour; quickshell is LGPL, nothing is
translated): a conversation for a service and a user, PAM's messages handed
on as they come (prompts with echo off or on, errors, infos), an answer per
prompt, one result. quickshell runs PAM in a forked subprocess; HyperTK
runs it on a worker thread of its own (ARCHITECTURE.md sections 4 and 14).

libpam is the only foreign library HyperTK opens (ARCHITECTURE.md section
1): at run time with `dlopen`, under the BSD-3-Clause option of Linux-PAM.
The ABI (`src/abi.rs`, final) is restated from Linux-PAM's documentation;
no header is installed here and none is read. `NOTICE` and
`LICENSES/BSD-3-Clause-Linux-PAM.txt` carry it.

Dependencies (final; `crates/svc-pam/Cargo.toml` belongs to the contract
phase, a missing one is reported): `hypertk-core` (the event loop channel,
`Subscription`), `hypertk-dbus` (`Secret`), `libc` (`dlopen`, `dlsym`,
`dlerror`, `malloc`, `calloc`, `free`), `log`. No dev-dependency is needed.
`unsafe` only for the FFI (each block with `// SAFETY:`;
`#![deny(unsafe_op_in_unsafe_fn)]` is set).

## 2. Ownership for the build phase

One build agent, slug **`svc-pam`**: every file of `crates/svc-pam` except
`Cargo.toml`, `src/lib.rs`, `src/abi.rs` and `src/error.rs`, which are final
(a needed change is a contract issue). It owns `src/library.rs`,
`src/conversation.rs` (private submodules under `src/conversation/`), the
fake libpam `tests/fake_libpam/lib.rs`, the test support
`tests/support/mod.rs` and the tests `tests/*.rs`. Each stub starts with
`#![allow(unused_variables, dead_code)]`; the owner removes it.

## 3. The shell's use (P4, hyper-shell-rust)

- `Library::open_system()` once; when it fails the lock screen still locks
  and reports the check as broken (QML: `start()` false → `BROKEN`).
- The service: `pamService.js` unchanged in meaning: the service
  `hyper-shell` from `/etc/pam.d` when that file exists, else from
  `/usr/lib/pam.d`, else the shell's bundled directory (its data files);
  always with `Request::config_directory` set to the chosen directory
  (quickshell starts PAM with `pam_start_confdir`, so includes resolve in
  the same directory). The user is the session's user name.
- The QML lock only authenticates: `check_account` false, `credentials`
  `None`, no flags. The outcome maps as `PamAuthenticator.qml` does:
  `Success` → `SUCCESS`, `Failed` → `WRONG`, `MaxTries` → `MAX_TRIES`,
  everything else → `BROKEN`. `Event::Message` maps to
  `prompted(text, is_error, needs_answer)`.
- The lock's `AuthController` answers a prompt with the typed password
  (`Secret::new`), aborts with `cancel()`, and starts a new conversation
  per attempt.

## 4. Behaviour not in the doc comments

- **Strings.** `service`, `user`, `config_directory`, `tty` and `display`
  go to libpam as `CString`s; a NUL byte anywhere is `Error::Invalid`
  before the thread starts. `config_directory` may be any bytes (its
  `OsStr` bytes become the `CString`).
- **Logging** (`log` target = module path): `debug` for the start (service,
  user, directory) and the outcome; `warn` for `pam_end` failures and PAM
  failures (`Outcome::Error`: stage, code, `pam_strerror`). Never an answer,
  never its length, never a prompt's answer state. `Debug` of every public
  type prints no secret (there is none in them; `Secret`'s own `Debug` is
  redacted).
- **Wiping.** The worker receives the `Secret` through a channel, copies
  it into the `malloc`ed reply buffer and drops it (the `Secret` wipes
  itself); every intermediate buffer (`Vec<u8>`, `CString`) holding answer
  bytes is overwritten with zeros (`std::ptr::write_volatile` or
  `zeroize`-like code of its own; no new crate) before it is freed. Replies
  of a conversation call that fails are overwritten and freed by the
  conversation function itself.
- **Subscribers.** Once `Finished` has been delivered no event follows, so
  the conversation drops every subscriber callback right after the
  delivery loop (a callback that holds a clone of the conversation, the
  natural way to answer prompts, would otherwise keep the conversation and
  itself alive for ever). `subscribe` on a finished conversation keeps
  nothing and returns an inert `Subscription`; a callback subscribed from
  inside the delivery of `Finished` is dropped with the others.
- **Threads.** One `std::thread` per conversation, named `hypertk-pam`,
  detached; it ends after `pam_end` (also after a cancel). The main thread
  never blocks on it. The worker talks to the main thread only through the
  `hypertk_core::EventLoop::channel` created by `start`; when the
  conversation is gone (the channel's registration dropped), sends fail and
  the worker just finishes.
- **Signals.** The worker inherits the loop's mask (SIGTERM, SIGINT,
  SIGCHLD blocked); it does not change it. pam_unix runs `unix_chkpwd` and
  waits for that child itself; HyperTK never calls `waitpid(-1)`
  (`hypertk-svc-desktop`'s rule), so nothing steals its status.
- **Outcome mapping** (first failing step decides):

  | step | code | outcome |
  |---|---|---|
  | start | not `PAM_SUCCESS` | `Error(Failure { stage: Start, code, message: "" })` (no handle, no `pam_end`) |
  | `pam_set_item` | not `PAM_SUCCESS` | `Error(Failure { stage: Start, .. })` |
  | authenticate | `PAM_AUTH_ERR` | `Failed` |
  | authenticate | `PAM_MAXTRIES` | `MaxTries` |
  | authenticate, account | `PAM_PERM_DENIED` | `PermissionDenied` |
  | any | `PAM_ABORT` | `Aborted` |
  | authenticate | `PAM_SUCCESS` but `PAM_USER` differs | `WrongUser` |
  | account | `PAM_ACCT_EXPIRED` | `AccountExpired` |
  | account | `PAM_NEW_AUTHTOK_REQD` | `NewPasswordRequired` |
  | any | anything else | `Error(Failure { stage, code, message: pam_strerror })` |
  | (cancelled) | whatever | `Cancelled` |

  `Request::check_account` false skips `pam_acct_mgmt`; `credentials`
  `None` skips `pam_setcred`; `pam_end` gets the last return code.

## 5. The fake libpam and the tests

The fake is **a test-only build the tests produce** (HyperTK's root
manifest does not change in this phase, and a package has one library
target, so it cannot be a second cdylib target of `hypertk-svc-pam`). Its
source `crates/svc-pam/tests/fake_libpam/lib.rs` has no dependencies
(`std` only; `malloc`/`free` declared `extern "C"` by hand) and is
compiled by `tests/support/mod.rs` with the toolchain's `rustc`, found as
the file `rustc` next to `$CARGO` (cargo sets `CARGO` for test processes;
rustup's proxy honours the toolchain cargo exported), run with
`env_clear()` plus `PATH`, `RUSTUP_TOOLCHAIN` and `RUSTUP_HOME`/`CARGO_HOME`
when set (build phase: also `LIBRARY_PATH` when set, the linker's own search
path, so that a toolchain whose linking needs it builds the fake too):

```text
rustc --edition 2024 --crate-type cdylib --crate-name pam_fake -C panic=abort
      -C opt-level=1 -C target-feature=-crt-static
      --check-cfg 'cfg(fake_pam_no_confdir,fake_pam_no_setcred)' [--cfg <variant cfg>]
      -o $CARGO_TARGET_TMPDIR/fake-libpam/<variant>/libpam.so.0 tests/fake_libpam/lib.rs
```

with the environment variable `HYPERTK_FAKE_PAM_DIR=<default script
directory>` for `option_env!` (the scripts directory a plain `pam_start`
reads). Each variant is built once per test process (a `OnceLock`, and a
lock file `flock`ed around the build so that parallel test binaries do not
race). Variants:

| variant | cfg | difference |
|---|---|---|
| `full` | none | every symbol below |
| `no_confdir` | `fake_pam_no_confdir` | no `pam_start_confdir` (Linux-PAM before 1.4, OpenPAM) |
| `no_setcred` | `fake_pam_no_setcred` | no `pam_setcred` (`Library::open` fails naming it) |

Exported (`#[unsafe(no_mangle)] pub extern "C"`, the ABI of `src/abi.rs`,
restated in the fake's own file): `pam_start`, `pam_start_confdir`,
`pam_authenticate`, `pam_acct_mgmt`, `pam_setcred`, `pam_end`,
`pam_strerror`, `pam_get_item`, `pam_set_item`.

**Scripts.** `pam_start_confdir(service, user, conv, confdir, pamh)` reads
the script `<confdir>/<service>`; `pam_start` reads
`$HYPERTK_FAKE_PAM_DIR/<service>` (compiled in). A missing script makes
the start return `PAM_SYSTEM_ERR` with `*pamh` null (as Linux-PAM does on a
failed start). One directive per line, `#` starts a comment, strings are
double-quoted with `\"`, `\\` and `\n` escapes, codes are names of
`src/abi.rs` (`PAM_AUTH_ERR`) or numbers:

```text
start <CODE>                 pam_start's result (default PAM_SUCCESS; not success: no handle)
user "<name>"                the user pam_start must get (else pam_authenticate returns PAM_USER_UNKNOWN)
auth | acct | setcred        begins the section run by pam_authenticate / pam_acct_mgmt / pam_setcred
                             (a missing section returns PAM_SUCCESS without a conversation)
  info "<text>"              one conversation call with one PAM_TEXT_INFO message
  error "<text>"             one call with one PAM_ERROR_MSG
  prompt-off "<text>" expect "<answer>" [else <CODE>]
                             one call with one PAM_PROMPT_ECHO_OFF; a different answer returns
                             CODE (default PAM_AUTH_ERR) from the section at once
  prompt-on "<text>" expect "<answer>" [else <CODE>]
                             the same with PAM_PROMPT_ECHO_ON
  call <item> | <item> ...   one conversation call with several messages (items as above)
  set-user "<name>"          changes PAM_USER (what pam_get_item returns afterwards)
  sleep <ms>                 blocks (a module's failure delay)
  expect-flags <n>           the flags argument must be n, else PAM_SYSTEM_ERR
  return <CODE>              the section's result (default PAM_SUCCESS)
```

A conversation call that does not return `PAM_SUCCESS` ends the section
with that code. The fake checks every reply: the array and each `resp`
come from `malloc`/`calloc`, `resp_retcode` is 0, a prompt's `resp` is
non-null and NUL-terminated; it frees them with `free` (after overwriting
them). A violation returns `PAM_BUF_ERR` from the section and is logged.
Build phase additions: a message that needs no answer must get a null
`resp` (else a violation); replies on a failed call are a violation; in a
`call` with several prompts the first mismatching prompt's `else` code is
returned; a script that does not parse logs `violation script: <what>`
and makes the start return `PAM_SYSTEM_ERR`; `pam_set_item` of a
non-string item returns `PAM_BAD_ITEM`. The fake is rebuilt only when its
output is older than its source (checked under the lock).

**Transcript.** The fake appends to `<script>.log` (next to the script)
one line per call, flushed at once, so tests can wait for a line (bounded
poll of the file, 5 s): `start service=<s> user=<u> confdir=<yes|no>`,
`set_item <type> "<value>"`, `authenticate flags=<n>`, `acct_mgmt
flags=<n>`, `setcred flags=<n>`, `conv messages=<k> result=<code>`,
`answer <index> match|mismatch` (never the answer or its length),
`get_item <type>`, `end status=<n>`, `violation <what>`. `pam_strerror`
returns `"fake pam error <code>"` (static strings), which tests expect in
`Failure::message`.

**Tests** (`tests/conversation.rs` and friends; every script under
`CARGO_TARGET_TMPDIR`, one directory per test; each test has a 30 s
watchdog; events collected by running the loop until `Finished` with a
timeout). Expected values come from the scripts and Linux-PAM's
documented call order and codes, never from the code under test:

1. Success: `prompt-off "Password: " expect "right"` → `[Message(PromptEchoOff, "Password: "), Finished(Success)]`; transcript `start`, `authenticate flags=0`, `conv messages=1 result=0`, `answer 0 match`, `get_item 2`, `end status=0`.
2. Wrong password, then success: two conversations on the same script, answers `"wrong"` (`Failed`, `end status=7`) and `"right"` (`Success`).
3. Several prompts and messages: `call info "Welcome" | prompt-off "Password: " expect "a"` then `prompt-on "Code: " expect "123456"` → events in that order, `Message::echo()` true only for the second prompt, the state `Prompting` exactly while a prompt waits.
4. Info and error messages alone (no answer needed, `respond` → `NoPrompt`).
5. `else PAM_MAXTRIES` → `MaxTries`; `return PAM_ABORT` → `Aborted`; `return PAM_USER_UNKNOWN` → `Error(Authenticate, 10, "fake pam error 10")`.
6. Account: `check_account` with `acct` `return PAM_ACCT_EXPIRED` / `PAM_NEW_AUTHTOK_REQD` / `PAM_PERM_DENIED` / `PAM_AUTHINFO_UNAVAIL` → `AccountExpired` / `NewPasswordRequired` / `PermissionDenied` / `Error(Account, 9, ..)`; without `check_account` no `acct_mgmt` line; an `acct` section with an `info` delivers it.
7. Credentials: `Reinitialize` → `setcred flags=8`, `Establish` → 2, `Refresh` → 16; `return PAM_CRED_ERR` → `Error(Credentials, 17, ..)`; `silent` adds 0x8000 to every flags line, `disallow_empty_password` adds 1 to `authenticate` and `acct_mgmt`.
8. Start failure: `start PAM_SYSTEM_ERR` → `Error(Start, 4, "")`, no `end` line.
9. Cancel at a prompt: `Finished(Cancelled)` delivered before `cancel` returns, the state `Finished(Cancelled)`; then the transcript gets `conv messages=1 result=19` and `end`; no further event; `respond` → `Finished`.
10. Drop at a prompt: no event; the transcript gets `end`. Cancel during `sleep 300` in `auth`: `cancel` returns at once (under 50 ms), `end` follows after the sleep.
11. Refused answers: 512 bytes, or a NUL byte → `conv ... result=19`, outcome `Error(Authenticate, 19, ..)`.
12. `set-user "other"` in `auth` → `WrongUser`.
13. Configuration directory: `full` with a directory → `confdir=yes`; `no_confdir` with a directory → `Error::Invalid` from `start`, no thread; `no_confdir` without one → reads `$HYPERTK_FAKE_PAM_DIR`, `confdir=no`.
14. `no_setcred` → `Library::open` is `Error::Library` naming `pam_setcred`; a missing file → `Error::Library` with `dlerror`'s text; `supports_config_directory` false for `no_confdir`.
15. `tty`/`display` → `set_item 3 "..."` and `set_item 11 "..."` before `authenticate`.
16. Invalid requests: empty service, empty user, a NUL byte → `Error::Invalid`.
17. Two conversations at the same time on two scripts, answered in the opposite order, each with its own outcome.
18. Secrets (`tests/secrets.rs`, a test binary of its own: it installs a capturing `log::Log` at `trace` once per process, `std::sync::Once`, before its tests start conversations): a conversation answered with a marker string; no log record, no `Debug` of `Conversation`, `Event`, `State` or `Outcome`, and no transcript line contains the marker.
19. The system's libpam (skipped when `Library::open_system()` fails): the symbols resolve and `supports_config_directory()` is reported; no conversation is started (never a real account or a real `/etc/pam.d` service).
