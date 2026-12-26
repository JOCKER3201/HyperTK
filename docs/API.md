# HyperTK batch 1: the binding API contract

Version 0.0.1. This document fixes the public interfaces of every batch-1
crate so that the build agents can implement them in parallel without talking
to each other. It complements `docs/ARCHITECTURE.md` (the design) and is
binding: implement exactly the names, signatures, ownership and threading
written here and in the stubs. Where something cannot work as written,
implement the closest working form, keep every dependent crate compiling, and
report it under `contract_issues` in your result.

The stubs in `crates/*/src` are part of this contract: their doc comments
state the semantics of each item and are as binding as the prose below. The
listings in this document are generated from those stubs (bodies and private
fields removed). A stub body is `todo!("batch 1: <crate>")`; public data
types, constants and trivial constructors are already final. Private fields
of stub types are placeholders: replace them freely, keeping the type's auto
traits (`Send`/`Sync` as section 2 says).

Contents:

1. Crates, owners and dependencies
2. Conventions for every crate (threading, errors, logging, unsafe, files,
   building, tests)
3. `hypertk-core`
4. `hypertk-vk`
5. `hypertk-shaders`
6. `hypertk-scene`
7. `hypertk-render`
8. `hypertk-text`
9. `hypertk-present`
10. `hypertk-input`
11. `hypertk-wayland-client` and `hypertk-protocols`
12. `hypertk-gvariant`
13. `hypertk-gvdb`
14. `hypertk-dconf`
15. `hypertk` and `hypertk-demo`
16. `hypertk-xtask`
17. Upstream sources and where they go

## 1. Crates, owners and dependencies

Every crate has exactly one owning agent; everything outside your crates is
read-only for you (other agents' crates, the workspace `Cargo.toml`, this
document, `NOTICE`, `LICENSES/`). Only the architect edits the workspace
manifest; every third-party crate you may use is already in
`[workspace.dependencies]` and in the local cargo cache. A crate you need that
is missing: work around it and report it under `missing_crates`.

Status after the contract phase: `hypertk-wayland-client` works (a starting
point to be completed into the full port, section 11), `hypertk-protocols` is
complete, every other crate is a stub that compiles against its final
signatures.

| crate | layer | depends on (normal) | build / dev |
|---|---|---|---|
| `hypertk-core` | B | `async-task`, `rustix`, `libc`, `log` | dev: `async-io`, `futures-lite` |
| `hypertk-vk` | B | `ash` (loader opened at run time; pulls `libloading`, ISC), `rustix`, `libc`, `log` | |
| `hypertk-shaders` | B | none; feature `compiler`: `naga` | |
| `hypertk-text` | B | `hypertk-core`, `fontconfig-parser`, `harfrust`, `skrifa`, `unicode-bidi`, `unicode-linebreak`, `unicode-segmentation`, `rustix`, `log` | |
| `hypertk-scene` | B | `hypertk-core`, `hypertk-text`, `hypertk-shaders` | |
| `hypertk-render` | B | `hypertk-core`, `hypertk-vk`, `hypertk-scene`, `hypertk-text`, `hypertk-shaders`, `log` | build: `hypertk-shaders` (`compiler`); dev: `png` |
| `hypertk-present` | B | `hypertk-core`, `hypertk-vk`, `hypertk-wayland-client`, `hypertk-protocols`, `hyperwm-utils`, `rustix`, `libc`, `log` | |
| `hypertk-input` | B | `hypertk-core`, `hypertk-wayland-client`, `hypertk-protocols`, `hyperwm-utils`, `rustix`, `log` | |
| `hypertk-wayland-client` | A | `hyperwm-utils`, `hyperwm-wayland-server` (wire types only), `rustix`, `log` | |
| `hypertk-protocols` | A | `hypertk-wayland-client`, `hyperwm-utils`, `log` | build: `hyperwm-scanner`; dev: `hyperwm-wayland-server` |
| `hypertk-gvariant` | A | none | |
| `hypertk-gvdb` | A | `rustix` | |
| `hypertk-dconf` | A | `hypertk-gvariant`, `hypertk-gvdb`, `zbus`, `quick-xml`, `serde_json`, `rustix`, `log` | |
| `hypertk` | B | every layer-B crate above, `hypertk-dconf`, `hypertk-wayland-client`, `hypertk-protocols`, `hyperwm-utils`, `log` | |
| `hypertk-demo` | B | `hypertk`, `log` | build: `hypertk-shaders` (`compiler`) |
| `hypertk-xtask` | tool | `serde`, `serde_json` | |

Layer A crates (section 2 of ARCHITECTURE.md) never depend on a layer-B crate,
so HyperWM can take them as path dependencies. You may remove a listed
dependency you do not need; you may not add one that is not in
`[workspace.dependencies]`.

`zbus` is always the workspace dependency (version 5, default features off,
`async-io` and `blocking-api`). The main thread uses only zbus's async API on
the local executor of `hypertk-core`; `hypertk-dconf` uses the blocking API on
its own worker thread and in its service binary.

## 2. Conventions for every crate

### Threading and ownership

- One main thread owns the Wayland connection, the scene, the renderer, the
  windows and the services. Toolkit types are `!Send` (they hold `Rc`); the
  stubs fix the auto traits with their private fields, and an implementation
  must keep them: a type documented `!Send` stays `!Send`, a type documented
  `Send`/`Sync` stays so.
- `Send + Sync` by design: `hypertk_core::{Waker, Sender<T: Send>}`,
  `hypertk_vk::Context` (an `Arc`), `hypertk_vk::{Image, Buffer, Dmabuf}` and
  the semaphores (plain handles plus a `Context`), `hypertk_text::{FontDb,
  FontData}`, `hypertk_gvdb::GvdbFile`, `hypertk_dconf::Engine` (`Send`).
  `hypertk_dconf::Client` is `Send + !Sync`.
- Callbacks are `'static` closures. A callback may re-enter the object that
  called it (send requests, add or remove sources, drop the caller's handle):
  never hold a `RefCell` borrow across a callback; clone the callback out
  (`Rc<dyn Fn>`) before calling it.
- Worker threads talk to the main thread only through
  `hypertk_core::EventLoop::channel`/`waker` (eventfd) or, for layer-A crates,
  their own eventfd.

### Errors

`std::io::Error` for system and protocol failures, small enums per crate
otherwise (`hypertk_vk::Error`, `hypertk_render::Error`,
`hypertk_present::Error`, `hypertk::Error`, `hypertk_protocols::BindError`,
`hypertk_dconf::{SchemaError, SettingsError}`, `hypertk_gvariant::Error`,
`hypertk_shaders::compiler::Error`). Every error type implements `Display`
and `std::error::Error`. No `anyhow`, no `thiserror`. Panics are for bugs
(broken invariants of the caller or of generated code), never for input from
the compositor, files or the bus.

### Logging

The `log` crate's macros everywhere (`log::warn!`, ...), target = module path.
Only programs install a logger: `hypertk_core::log::init()` (filter from
`HYPERTK_LOG`, default `info`), tests `hypertk_core::log::init_for_tests()`
(layer-A crates, which cannot depend on core, simply do not install one).
Nothing prints to stdout; `WAYLAND_DEBUG` traces go to stderr as libwayland's.

### unsafe

- Crates without system or FFI access carry `#![forbid(unsafe_code)]`:
  `hypertk-shaders`, `hypertk-scene`, `hypertk-gvariant` and `hypertk-xtask`
  have it in their stubs; `hypertk-input`, `hypertk` and `hypertk-demo` add
  it unless they turn out to need `unsafe` (then say why in the crate docs).
- Elsewhere `unsafe` is allowed only where the system demands it: Vulkan
  calls (`ash`), ioctls and mmap (`rustix` where it has a safe wrapper; `libc`
  only for what rustix lacks, such as `signalfd`), adopting inherited fds.
  Every `unsafe` block has a `// SAFETY:` comment saying why it is sound, and
  every crate with `unsafe` sets `#![deny(unsafe_op_in_unsafe_fn)]`.
- `unsafe` public functions only where unavoidable (`hypertk_vk::testing::use_lavapipe`);
  everything else in the public API is safe.

### Portability

musl and glibc: std, `rustix` (preferred) and `libc` only; no glibc-only
functions, no `target_env` branches, no systemd-only paths, no `setlocale`, no
reliance on `dlclose` or thread-local destructors. `libc::ioctl`'s request
type differs between the two libcs: ioctls go through `rustix::ioctl`. Never
`std::env::temp_dir()` (TMPDIR is empty on the build machine). Never
`std::env::set_var`/`remove_var` outside a single-threaded test `main`
(section 2, tests).

### Files, names, headers

- Code, comments, strings, file names: English, idiomatic Rust, formatted
  with rustfmt's defaults: `cargo fmt -p <your crate>`, **never `cargo fmt
  --all`**, which also rewrites every local path dependency and the whole
  workspace it belongs to (HyperWM's, which another fleet is editing).
- A new file says "HyperTK, no upstream counterpart" in its first comment
  line. A ported file starts with its origin (ARCHITECTURE.md section 17):

  ```rust
  // Ported from Mesa 26.2.0-devel (MIT):
  //   src/vulkan/wsi/wsi_common_wayland.c
  // See LICENSES/MIT-mesa.txt.
  //
  // PORT: <one line per deviation>
  ```

  AOSP files name `android17-qpr2-release` and their path. The license
  texts every batch-1 upstream needs are already in `LICENSES/` and `NOTICE`;
  if yours is missing, report it instead of editing `NOTICE` (it is shared).
- Version 0.0.1 everywhere: manifests inherit it; programs print
  `<name> 0.0.1` for `--version` (use `hypertk_core::VERSION` or
  `env!("CARGO_PKG_VERSION")`).
- No traces of the build machine: no home paths, user or host names,
  machine-specific settings, absolute paths except system ones (`/etc`,
  `/usr/share`, `/dev/dri`, `/tmp`, `/sys`).
- Public items get doc comments (one line is enough); keep the stubs'.

### Building

Each agent builds in its own target directory with few jobs:

```text
CARGO_TARGET_DIR=<repo>/target/<agent slug> CARGO_BUILD_JOBS=4 \
  PATH=/usr/bin:$PATH cargo build --offline -p <crate>
CARGO_TARGET_DIR=... PATH=/usr/bin:$PATH cargo test --offline -p <crate>
```

plus the glibc check and clippy on rustup's musl toolchain (`cargo
+stable-x86_64-unknown-linux-musl check --offline --target
x86_64-unknown-linux-gnu --all-targets` and `clippy --all-targets -- -D
warnings`, with the machine-local linker workaround your task gives you; it
never goes into a repository file). Done means: your crates build, their
tests pass, clippy is clean with `-D warnings`, the glibc check passes, and
every crate that depends on yours still compiles (`cargo check --offline
--workspace`). Remove the stub's `#![allow(unused_variables, dead_code)]`.
No shell scripts, no make: generation in `build.rs`, tasks in `cargo xtask`.
Never run a command that spawns children under BSD `timeout` (it reaps them
and hangs); bound long runs inside the program or test.

### Tests

- Unit tests in `#[cfg(test)] mod tests` for private items; integration
  tests in `tests/`. Tests never touch the user's session: no
  `WAYLAND_DISPLAY`, `DISPLAY` or session bus of the user, no file under the
  real home directory or `~/.config`.
- Temporary files: under `env!("CARGO_TARGET_TMPDIR")`, which cargo sets only
  for integration tests and benches, so tests that need files are
  integration tests. Fixtures: under the crate (`env!("CARGO_MANIFEST_DIR")`
  + `/tests/fixtures/...`), committed.
- Runtime directories with sockets: a short path under `/tmp` (Unix socket
  paths are limited to 108 bytes), mode 0700, removed afterwards:
  `hypertk_core::testing::ShortTempDir` for layer-B crates; layer-A crates
  write the same few lines themselves (`/tmp/htk-<tag>-<pid>-<n>`).
- Child processes: `Command::env_clear()` plus only what they need
  (`PATH`, `XDG_RUNTIME_DIR`, `HOME` pointing into the test's directory,
  `DBUS_SESSION_BUS_ADDRESS` of the test's private bus, ...).
- Private D-Bus: `dbus-daemon --session --nofork --print-address
  --address=unix:path=<ShortTempDir>/bus` (found in `PATH`; the test prints
  "skipped" and passes when it is missing), killed afterwards.
- Wayland without a compositor: run HyperWM's server core
  (`hyperwm-wayland-server`) on a thread over a socketpair, as
  `crates/protocols/tests/client_roundtrip.rs` does. Tests against a real
  compositor use the rig (section 16): they are `#[ignore = "needs the rig:
  cargo xtask rig run -- cargo test -p <crate> -- --ignored"]` and connect
  with `Connection::connect(None)` inside the rig's environment.
- Vulkan: deterministic tests run on Mesa's lavapipe. GPU tests are
  integration tests with `harness = false` whose `main` first calls
  `unsafe { hypertk_vk::testing::use_lavapipe() }` (it sets
  `VK_DRIVER_FILES` to lavapipe's ICD and `VK_LOADER_LAYERS_DISABLE=~implicit~`
  while the process is still single-threaded; when lavapipe is missing it
  returns false and the test prints "skipped" and exits 0), then runs its
  cases one after another. Never run several GPU-heavy test processes on the
  real GPU at once.
- Hangs: a test that waits on another thread or process has a watchdog
  (abort after a bound) or uses timeouts in every wait.
- Expected values come from the upstream sources or specifications (Android
  constants, GLib's tools' output, libwayland's behaviour), never from
  running the code under test.

## 3. `hypertk-core`

The event loop of a thread and the shared geometry types.

- **Loop.** One `epoll` set (rustix). Sources: fds (`add_fd`, through a
  `F_DUPFD_CLOEXEC` duplicate), [`Source`]s with prepare/dispatch around every
  wait (the Wayland connection), timers ([`Timer`] on `timerfd`, monotonic;
  one timerfd per timer or one shared with a deadline heap: your choice), idle
  callbacks (run at the start of the next iteration; their presence makes the
  wait non-blocking), signals (one `signalfd`; `EventLoop::new` blocks
  SIGTERM, SIGINT, SIGCHLD in the calling thread; without handlers SIGTERM and
  SIGINT quit with 128 + signo), inotify watches, eventfd wakers and channels
  from other threads, and the executor's eventfd. Process-directed signals
  (SIGCHLD of an exiting child, `kill`) reach the signalfd only while no
  other thread has them unblocked, so `EventLoop::new` runs before any other
  thread starts. The standard library's `Command` passes the blocked mask on
  to children: every crate that spawns processes calls
  `hypertk_core::reset_mask_in_child(&mut command)` on each `Command`, or
  the child cannot be stopped with SIGTERM or SIGINT.
- **Iteration order** (`dispatch`): idle callbacks; every source's `prepare`
  and `interest` (epoll updated when the interest changes);
  `epoll_wait` (timeout: zero if any `prepare` returned true or idle work is
  queued, else the earliest timer, else the caller's timeout); callbacks of
  ready fds and expired timers; every source's `dispatch` (with
  `Readiness::EMPTY` when its fd was not ready); runnable tasks of the
  executor (until the queue is empty, re-queued tasks run in the next
  iteration).
- **Registration** handles remove their registration when dropped
  (`#[must_use]`); `detach` keeps it. Removing from inside the
  registration's own callback is allowed.
- **Executor.** `spawn_local` creates an `async_task` task whose schedule
  function pushes the `Runnable` onto a mutex-protected queue and writes the
  loop's eventfd, so wakers fire from any thread (zbus's reactor thread,
  `async-io`). Runnables run only on the loop's thread. `Task<T>` cancels on
  drop. `sleep` uses the loop's timers. `block_on` runs the loop until the
  future completes. Nested `run`/`dispatch`/`block_on` panic.
- **Plugging in fds of other crates:** the Wayland connection through
  `hypertk::WaylandSource` (section 15); `hypertk_dconf::Client::fd()` with
  `add_fd(fd, Interest::READABLE, move |_| { for change in client.dispatch() { ... } })`;
  `hypertk_vk::Syncobj::signal_eventfd` targets (an eventfd the present crate
  creates and registers with `add_fd`).
- **`geom`**: logical pixels, `f32`, y down; `Transform` is CSS
  `matrix(a, b, c, d, e, f)`; `Color` is sRGB-encoded with straight alpha
  (the renderer premultiplies); `Region` is a short list of rectangles that
  collapses into its bounding box past 16. Implement `geom` first: four other
  crates call it from their tests.
- **`log`**: the stderr logger described in section 2 (format
  `[  seconds.micros] LEVEL target: message`).
- **`xdg`**: XDG base directories from any environment lookup.
- **`testing`**: `ShortTempDir`.

```rust
// crates/core/src/lib.rs
pub mod channel;
pub mod event_loop;
pub mod executor;
pub mod geom;
pub mod log;
pub mod signal;
pub mod testing;
pub mod timer;
pub mod watch;
pub mod xdg;

pub use channel::{Sender, Waker};
pub use event_loop::{EventLoop, Interest, Readiness, Registration, Source};
pub use executor::{Sleep, Task, sleep, spawn_local, yield_now};
pub use signal::{Signal, SignalInfo};
pub use timer::Timer;
pub use watch::{WatchEvent, WatchMask};
pub use xdg::XdgDirs;

pub const VERSION: &str = "0.0.1";

// crates/core/src/event_loop.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Interest(pub u32);

impl Interest {
    pub const NONE: Interest = Interest(0);
    pub const READABLE: Interest = Interest(1);
    pub const WRITABLE: Interest = Interest(2);
    pub const fn contains(self, other: Interest) -> bool;
    pub const fn is_empty(self) -> bool;
}

impl BitOr for Interest {
    type Output = Interest;
    fn bitor(self, rhs: Interest) -> Interest;
}

impl BitAnd for Interest {
    type Output = Interest;
    fn bitand(self, rhs: Interest) -> Interest;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Readiness(pub u32);

impl Readiness {
    pub const EMPTY: Readiness = Readiness(0);
    pub const READABLE: Readiness = Readiness(1);
    pub const WRITABLE: Readiness = Readiness(2);
    pub const HANGUP: Readiness = Readiness(4);
    pub const ERROR: Readiness = Readiness(8);
    pub const fn contains(self, other: Readiness) -> bool;
    pub const fn is_empty(self) -> bool;
}

impl BitOr for Readiness {
    type Output = Readiness;
    fn bitor(self, rhs: Readiness) -> Readiness;
}

pub trait Source: 'static {
    fn prepare(&mut self) -> bool;
    fn interest(&self) -> Option<Interest>;
    fn dispatch(&mut self, readiness: Readiness);
}

#[must_use = "dropping a Registration removes it from the loop"]
pub struct Registration { /* private */ }

impl Registration {
    pub fn detach(self);
    pub fn is_active(&self) -> bool;
}

#[derive(Clone)]
pub struct EventLoop { /* private */ }

impl EventLoop {
    pub fn new() -> io::Result<EventLoop>;
    pub fn current() -> Option<EventLoop>;
    pub fn run(&self) -> io::Result<i32>;
    pub fn quit(&self, code: i32);
    pub fn is_running(&self) -> bool;
    pub fn dispatch(&self, timeout: Option<Duration>) -> io::Result<()>;
    pub fn block_on<F: Future>(&self, future: F) -> io::Result<F::Output>;
    pub fn add_fd(
        &self,
        fd: BorrowedFd<'_>,
        interest: Interest,
        callback: impl FnMut(Readiness) + 'static,
    ) -> io::Result<Registration>;
    pub fn add_source(
        &self,
        fd: BorrowedFd<'_>,
        interest: Interest,
        source: impl Source,
    ) -> io::Result<Registration>;
    pub fn set_interest(&self, registration: &Registration, interest: Interest) -> io::Result<()>;
    pub fn add_idle(&self, callback: impl FnOnce() + 'static) -> Registration;
    pub fn add_signal(
        &self,
        signal: Signal,
        callback: impl FnMut(&SignalInfo) + 'static,
    ) -> io::Result<Registration>;
    pub fn watch_path(
        &self,
        path: &Path,
        mask: WatchMask,
        callback: impl FnMut(&WatchEvent) + 'static,
    ) -> io::Result<Registration>;
    pub fn waker(&self, callback: impl FnMut() + 'static) -> io::Result<(Waker, Registration)>;
    pub fn channel<T: Send + 'static>(
        &self,
        callback: impl FnMut(T) + 'static,
    ) -> io::Result<(Sender<T>, Registration)>;
    pub fn spawn_local<F: Future + 'static>(&self, future: F) -> Task<F::Output>;
    pub fn now(&self) -> Instant;
}

// crates/core/src/executor.rs
#[must_use = "dropping a Task cancels it"]
pub struct Task<T> { /* private */ }

impl<T> Task<T> {
    pub fn detach(self);
    pub fn cancel(self) -> Option<T>;
    pub fn is_finished(&self) -> bool;
}

impl<T> Future for Task<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T>;
}

pub fn spawn_local<F: Future + 'static>(future: F) -> Task<F::Output>;

pub fn sleep(duration: Duration) -> Sleep;

pub struct Sleep { /* private */ }

impl Future for Sleep {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()>;
}

pub async fn yield_now();

// crates/core/src/channel.rs
#[derive(Clone)]
pub struct Waker { /* private */ }

impl Waker {
    pub fn wake(&self);
}

pub struct Sender<T> { /* private */ }

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self;
}

impl<T: Send> Sender<T> {
    pub fn send(&self, value: T) -> Result<(), T>;
}

// crates/core/src/timer.rs
pub struct Timer { /* private */ }

impl Timer {
    pub fn new(event_loop: &EventLoop, callback: impl FnMut() + 'static) -> io::Result<Timer>;
    pub fn start(&self, timeout: Duration);
    pub fn start_at(&self, deadline: Instant);
    pub fn start_repeating(&self, interval: Duration);
    pub fn stop(&self);
    pub fn is_active(&self) -> bool;
    pub fn deadline(&self) -> Option<Instant>;
}

// crates/core/src/signal.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Signal {
    Term,
    Int,
    Chld,
    Hup,
    Usr1,
    Usr2,
}

impl Signal {
    pub fn number(self) -> i32;
}

/// Makes the child of `command` start with no blocked signals (a
/// `pre_exec` hook); see the signal rule above.
pub fn reset_mask_in_child(command: &mut Command) -> &mut Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalInfo {
    pub signal: Signal,
    pub pid: i32,
    pub uid: u32,
    pub status: i32,
    pub code: i32,
}

// crates/core/src/watch.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct WatchMask(pub u32);

impl WatchMask {
    pub const ACCESS: WatchMask = WatchMask(0x0000_0001);
    pub const MODIFY: WatchMask = WatchMask(0x0000_0002);
    pub const ATTRIB: WatchMask = WatchMask(0x0000_0004);
    pub const CLOSE_WRITE: WatchMask = WatchMask(0x0000_0008);
    pub const MOVED_FROM: WatchMask = WatchMask(0x0000_0040);
    pub const MOVED_TO: WatchMask = WatchMask(0x0000_0080);
    pub const CREATE: WatchMask = WatchMask(0x0000_0100);
    pub const DELETE: WatchMask = WatchMask(0x0000_0200);
    pub const DELETE_SELF: WatchMask = WatchMask(0x0000_0400);
    pub const MOVE_SELF: WatchMask = WatchMask(0x0000_0800);
    pub const IGNORED: WatchMask = WatchMask(0x0000_8000);
    pub const CONTENT: WatchMask = WatchMask(0x0000_0188);
    pub const fn contains(self, other: WatchMask) -> bool;
    pub const fn intersects(self, other: WatchMask) -> bool;
}

impl BitOr for WatchMask {
    type Output = WatchMask;
    fn bitor(self, rhs: WatchMask) -> WatchMask;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEvent {
    pub path: PathBuf,
    pub mask: WatchMask,
    pub name: Option<OsString>,
    pub cookie: u32,
}

// crates/core/src/log.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub default: ::log::LevelFilter,
    pub targets: Vec<(String, ::log::LevelFilter)>,
}

impl Filter {
    pub fn parse(spec: &str) -> Filter;
    pub fn level_for(&self, target: &str) -> ::log::LevelFilter;
}

pub fn init() -> Result<(), ::log::SetLoggerError>;

pub fn init_with(spec: &str) -> Result<(), ::log::SetLoggerError>;

pub fn init_for_tests();

// crates/core/src/xdg.rs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XdgDirs {
    pub home: Option<PathBuf>,
    pub config_home: Option<PathBuf>,
    pub data_home: Option<PathBuf>,
    pub state_home: Option<PathBuf>,
    pub cache_home: Option<PathBuf>,
    pub runtime_dir: Option<PathBuf>,
    pub config_dirs: Vec<PathBuf>,
    pub data_dirs: Vec<PathBuf>,
}

impl XdgDirs {
    pub fn from_env() -> XdgDirs;
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> XdgDirs;
    pub fn config_search_path(&self) -> Vec<PathBuf>;
    pub fn data_search_path(&self) -> Vec<PathBuf>;
}

// crates/core/src/testing.rs
#[derive(Debug)]
pub struct ShortTempDir { /* private */ }

impl ShortTempDir {
    pub fn new(tag: &str) -> io::Result<ShortTempDir>;
    pub fn path(&self) -> &Path;
}

impl Drop for ShortTempDir {
    fn drop(&mut self);
}

// crates/core/src/geom.rs
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };
    pub const fn new(x: f32, y: f32) -> Point;
    pub fn length(self) -> f32;
}

impl Add for Point {
    type Output = Point;
    fn add(self, rhs: Point) -> Point;
}

impl Sub for Point {
    type Output = Point;
    fn sub(self, rhs: Point) -> Point;
}

impl Mul<f32> for Point {
    type Output = Point;
    fn mul(self, rhs: f32) -> Point;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

impl Size {
    pub const ZERO: Size = Size {
        width: 0.0,
        height: 0.0,
    pub const fn new(width: f32, height: f32) -> Size;
    pub fn is_empty(self) -> bool;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Rect;
    pub const fn from_size(size: Size) -> Rect;
    pub fn right(self) -> f32;
    pub fn bottom(self) -> f32;
    pub fn origin(self) -> Point;
    pub fn size(self) -> Size;
    pub fn center(self) -> Point;
    pub fn is_empty(self) -> bool;
    pub fn contains(self, point: Point) -> bool;
    pub fn intersection(self, other: Rect) -> Option<Rect>;
    pub fn intersects(self, other: Rect) -> bool;
    pub fn union(self, other: Rect) -> Rect;
    pub fn translate(self, dx: f32, dy: f32) -> Rect;
    pub fn inflate(self, dx: f32, dy: f32) -> Rect;
    pub fn inset(self, insets: Insets) -> Rect;
    pub fn scale(self, factor: f32) -> Rect;
    pub fn round_out(self) -> IRect;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl IRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> IRect;
    pub fn intersection(self, other: IRect) -> Option<IRect>;
    pub fn union(self, other: IRect) -> IRect;
    pub fn is_empty(self) -> bool;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Insets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Insets {
    pub const fn uniform(value: f32) -> Insets;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct CornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CornerRadii {
    pub const ZERO: CornerRadii = CornerRadii {
        top_left: 0.0,
        top_right: 0.0,
        bottom_right: 0.0,
        bottom_left: 0.0,
    pub const fn uniform(radius: f32) -> CornerRadii;
    pub fn is_zero(self) -> bool;
    pub fn clamped(self, size: Size) -> CornerRadii;
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Transform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Transform {
    fn default() -> Self;
}

impl Transform {
    pub const IDENTITY: Transform = Transform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    pub const fn translate(x: f32, y: f32) -> Transform;
    pub const fn scale(sx: f32, sy: f32) -> Transform;
    pub fn rotate(radians: f32) -> Transform;
    pub fn then(self, next: Transform) -> Transform;
    pub fn inverse(self) -> Option<Transform>;
    pub fn map_point(self, point: Point) -> Point;
    pub fn map_rect(self, rect: Rect) -> Rect;
    pub fn is_identity(self) -> bool;
    pub fn is_translation(self) -> bool;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    pub const BLACK: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    pub const WHITE: Color = Color {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Color;
    pub fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Color;
    pub fn parse(text: &str) -> Option<Color>;
    pub fn with_alpha(self, alpha: f32) -> Color;
    pub fn premultiplied(self) -> [f32; 4];
    pub fn mix(self, other: Color, t: f32) -> Color;
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Region { /* private */ }

impl Region {
    pub const fn new() -> Region;
    pub fn from_rect(rect: Rect) -> Region;
    pub fn add(&mut self, rect: Rect);
    pub fn add_region(&mut self, other: &Region);
    pub fn intersect(&mut self, clip: Rect);
    pub fn rects(&self) -> &[Rect];
    pub fn bounds(&self) -> Rect;
    pub fn is_empty(&self) -> bool;
    pub fn clear(&mut self);
    pub fn to_pixels(&self, factor: f32) -> Vec<IRect>;
}
```

Tests: timers (ordering, restart from the callback, repeating with
coalescing), idle, fd readiness, a `Source` whose `prepare` returns true,
channel and waker from another thread, signals (raise SIGUSR1 to self after
`add_signal`), inotify on a file under `CARGO_TARGET_TMPDIR`, the executor
with a future woken from an `async-io` timer (as zbus's are), `block_on`,
`Task` cancel on drop, geometry, the log filter, XDG lookups.

## 4. `hypertk-vk`

The Vulkan context and the GPU-side primitives present, render and (later)
video share. Vulkan 1.3 required; `ash` with the loader opened at run time.

- **Device choice** (`Context::new`): enumerate physical devices; with
  `drm_node`, take the one whose `VkPhysicalDeviceDrmPropertiesEXT` primary
  or render major/minor equals it (the compositor's `main_device` is usually
  the primary node of its GPU; compare both); without, prefer discrete, then
  integrated, then virtual, then CPU (`allow_software`). Fail with
  `NoSuitableDevice` naming what was missing.
- **Device features**: Vulkan 1.3 `dynamicRendering`, `synchronization2`,
  1.2 `timelineSemaphore`, descriptor indexing for a bindless sampled-image
  array (`descriptorBindingPartiallyBound`,
  `descriptorBindingSampledImageUpdateAfterBind`,
  `runtimeDescriptorArray`, `shaderSampledImageArrayNonUniformIndexing`),
  `bufferDeviceAddress` when present. One queue: the first family with
  graphics + compute.
- **Optional extensions**, recorded in `Extensions`: `VK_KHR_external_memory_fd`
  + `VK_EXT_external_memory_dma_buf` (dmabuf), `VK_EXT_image_drm_format_modifier`,
  `VK_EXT_queue_family_foreign`, `VK_KHR_external_semaphore_fd` (sync files),
  `VK_EXT_physical_device_drm`, `VK_EXT_external_memory_host`. Missing ones
  disable the dependent paths (present falls back to `wl_shm`).
- **Images**: optimal tiling (textures, offscreen layers), modifier images
  (`VkImageDrmFormatModifierListCreateInfoEXT` with the intersection present
  computes; exportable with `VkExportMemoryAllocateInfo` dma-buf, dedicated
  allocation), dmabuf import (explicit modifier, plane layouts, one memory
  per disjoint plane), host-visible linear images (the `wl_shm` path and
  readbacks). Every image gets one 2D colour view.
- **Sync**: timeline semaphores for CPU tracking; binary semaphores
  exportable/importable as sync files (`SYNC_FD`); fences; DRM syncobj
  timelines through the render node (`DrmDevice`, `Syncobj`, ioctls written
  from `include/uapi/drm/drm.h`, MIT) including
  `DRM_IOCTL_SYNCOBJ_EVENTFD` for loop-friendly waits; sync file merge and
  wait; dmabuf implicit-sync import/export (`linux/dma-buf.h`).
- **Pipeline cache**: loaded from and saved to the caller's path, validated
  by `deviceUUID` (the header of the cache data); saved atomically.
- **Formats**: the fourcc ↔ `VkFormat` table (UNORM formats only, see
  section 6 of ARCHITECTURE.md): ARGB8888/XRGB8888 → `B8G8R8A8_UNORM`,
  ABGR8888/XBGR8888 → `R8G8B8A8_UNORM`, ARGB2101010/XRGB2101010 →
  `A2R10G10B10_UNORM_PACK32`, ABGR2101010/XBGR2101010 →
  `A2B10G10R10_UNORM_PACK32`, ABGR16161616F/XBGR16161616F →
  `R16G16B16A16_SFLOAT` (Mesa's `wsi_common_wayland.c` table).

```rust
// crates/vk/src/lib.rs
pub mod command;
pub mod context;
pub mod drm;
pub mod error;
pub mod format;
pub mod image;
pub mod sync;
pub mod testing;

pub use ash;
pub use ash::vk;
pub use command::CommandPool;
pub use context::{Context, ContextOptions, DeviceInfo, Extensions, ModifierProperties, Queue};
pub use drm::{DrmDevice, DrmNode, Syncobj};
pub use error::{Error, Result};
pub use image::{Buffer, Dmabuf, DmabufPlane, Image, ImageDesc};
pub use sync::{BinarySemaphore, Fence, TimelineSemaphore};

// crates/vk/src/error.rs
#[derive(Debug)]
pub enum Error {
    Loader(String),
    Vulkan(vk::Result),
    NoSuitableDevice(String),
    Missing(String),
    Unsupported(String),
    Io(io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)>;
}

impl From<vk::Result> for Error {
    fn from(r: vk::Result) -> Error;
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error;
}

// crates/vk/src/context.rs
#[derive(Clone, Debug, Default)]
pub struct ContextOptions {
    pub application_name: String,
    pub drm_node: Option<DrmNode>,
    pub validation: bool,
    pub pipeline_cache_path: Option<PathBuf>,
    pub allow_software: bool,
    pub require_dmabuf: bool,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_id: vk::DriverId,
    pub api_version: u32,
    pub device_uuid: [u8; 16],
    pub device_type: vk::PhysicalDeviceType,
    pub primary_node: Option<DrmNode>,
    pub render_node: Option<DrmNode>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    pub dmabuf: bool,
    pub drm_format_modifier: bool,
    pub queue_family_foreign: bool,
    pub semaphore_sync_fd: bool,
    pub physical_device_drm: bool,
    pub external_memory_host: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierProperties {
    pub modifier: u64,
    pub plane_count: u32,
    pub features: vk::FormatFeatureFlags2,
}

pub struct Queue { /* private */ }

impl Queue {
    pub fn family(&self) -> u32;
    pub fn raw(&self) -> vk::Queue;
    pub fn submit(&self, submits: &[vk::SubmitInfo2<'_>], fence: vk::Fence) -> Result<()>;
    pub fn wait_idle(&self) -> Result<()>;
}

#[derive(Clone)]
pub struct Context { /* private */ }

impl Context {
    pub fn new(options: &ContextOptions) -> Result<Context>;
    pub fn entry(&self) -> &ash::Entry;
    pub fn instance(&self) -> &ash::Instance;
    pub fn physical_device(&self) -> vk::PhysicalDevice;
    pub fn device(&self) -> &ash::Device;
    pub fn info(&self) -> &DeviceInfo;
    pub fn extensions(&self) -> Extensions;
    pub fn graphics_queue(&self) -> &Queue;
    pub fn external_memory_fd(&self) -> Option<&ash::khr::external_memory_fd::Device>;
    pub fn external_semaphore_fd(&self) -> Option<&ash::khr::external_semaphore_fd::Device>;
    pub fn drm_format_modifier(&self) -> Option<&ash::ext::image_drm_format_modifier::Device>;
    pub fn memory_type_index(
        &self,
        type_bits: u32,
        properties: vk::MemoryPropertyFlags,
    ) -> Option<u32>;
    pub fn format_modifiers(
        &self,
        format: vk::Format,
        features: vk::FormatFeatureFlags2,
    ) -> Vec<ModifierProperties>;
    pub fn supports_dmabuf_image(
        &self,
        format: vk::Format,
        modifier: u64,
        usage: vk::ImageUsageFlags,
        extent: vk::Extent2D,
    ) -> bool;
    pub fn pipeline_cache(&self) -> vk::PipelineCache;
    pub fn save_pipeline_cache(&self) -> Result<()>;
    pub fn wait_idle(&self) -> Result<()>;
}

// crates/vk/src/drm.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DrmNode {
    pub major: u32,
    pub minor: u32,
}

impl DrmNode {
    pub fn from_dev_t(dev: u64) -> DrmNode;
    pub fn from_dev_t_bytes(bytes: &[u8]) -> Option<DrmNode>;
    pub fn dev_t(self) -> u64;
    pub fn from_path(path: &Path) -> io::Result<DrmNode>;
    pub fn is_render(self) -> bool;
    pub fn render_node_path(self) -> io::Result<PathBuf>;
}

pub struct DrmDevice { /* private */ }

impl DrmDevice {
    pub fn open(node: DrmNode) -> io::Result<DrmDevice>;
    pub fn open_path(path: &Path) -> io::Result<DrmDevice>;
    pub fn fd(&self) -> BorrowedFd<'_>;
    pub fn node(&self) -> DrmNode;
    pub fn supports_syncobj_timeline(&self) -> bool;
}

pub struct Syncobj { /* private */ }

impl Syncobj {
    pub fn create(device: &DrmDevice) -> io::Result<Syncobj>;
    pub fn import(device: &DrmDevice, fd: BorrowedFd<'_>) -> io::Result<Syncobj>;
    pub fn export(&self) -> io::Result<OwnedFd>;
    pub fn handle(&self) -> u32;
    pub fn import_sync_file(&self, point: u64, sync_file: BorrowedFd<'_>) -> io::Result<()>;
    pub fn export_sync_file(&self, point: u64) -> io::Result<OwnedFd>;
    pub fn signal(&self, point: u64) -> io::Result<()>;
    pub fn query(&self) -> io::Result<u64>;
    pub fn wait(
        &self,
        point: u64,
        timeout: Option<Duration>,
        wait_for_submit: bool,
    ) -> io::Result<bool>;
    pub fn signal_eventfd(
        &self,
        point: u64,
        eventfd: BorrowedFd<'_>,
        available: bool,
    ) -> io::Result<()>;
}

pub mod sync_file {
    pub fn merge(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<OwnedFd>;
    pub fn wait(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> io::Result<bool>;
}

pub mod dmabuf_sync {
    pub fn export_sync_file(dmabuf: BorrowedFd<'_>, write: bool) -> io::Result<OwnedFd>;
    pub fn import_sync_file(
        dmabuf: BorrowedFd<'_>,
        sync_file: BorrowedFd<'_>,
        write: bool,
    ) -> io::Result<()>;
}

// crates/vk/src/format.rs
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

pub const fn fourcc_code(a: u8, b: u8, c: u8, d: u8) -> u32;

pub mod fourcc {
    pub const ARGB8888: u32 = fourcc_code(b'A', b'R', b'2', b'4');
    pub const XRGB8888: u32 = fourcc_code(b'X', b'R', b'2', b'4');
    pub const ABGR8888: u32 = fourcc_code(b'A', b'B', b'2', b'4');
    pub const XBGR8888: u32 = fourcc_code(b'X', b'B', b'2', b'4');
    pub const ARGB2101010: u32 = fourcc_code(b'A', b'R', b'3', b'0');
    pub const XRGB2101010: u32 = fourcc_code(b'X', b'R', b'3', b'0');
    pub const ABGR2101010: u32 = fourcc_code(b'A', b'B', b'3', b'0');
    pub const XBGR2101010: u32 = fourcc_code(b'X', b'B', b'3', b'0');
    pub const ABGR16161616F: u32 = fourcc_code(b'A', b'B', b'4', b'H');
    pub const XBGR16161616F: u32 = fourcc_code(b'X', b'B', b'4', b'H');
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatInfo {
    pub fourcc: u32,
    pub vk_format: vk::Format,
    pub has_alpha: bool,
    pub opaque: u32,
    pub bytes_per_pixel: u32,
}

pub fn format_info(fourcc: u32) -> Option<FormatInfo>;

pub fn formats() -> &'static [FormatInfo];

pub fn shm_format(fourcc: u32) -> u32;

// crates/vk/src/image.rs
#[derive(Debug)]
pub struct DmabufPlane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

#[derive(Debug)]
pub struct Dmabuf {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<DmabufPlane>,
}

impl Dmabuf {
    pub fn try_clone(&self) -> io::Result<Dmabuf>;
}

#[derive(Clone, Debug)]
pub struct ImageDesc {
    pub width: u32,
    pub height: u32,
    pub format: vk::Format,
    pub usage: vk::ImageUsageFlags,
    pub modifiers: Vec<u64>,
    pub exportable: bool,
    pub host_visible: bool,
    pub mip_levels: u32,
}

pub struct Image {
    pub raw: vk::Image,
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub modifier: Option<u64>,
    pub mip_levels: u32,
    /* private fields */
}

impl Image {
    pub fn new(ctx: &Context, desc: &ImageDesc) -> Result<Image>;
    pub fn import_dmabuf(
        ctx: &Context,
        dmabuf: &Dmabuf,
        usage: vk::ImageUsageFlags,
    ) -> Result<Image>;
    pub fn export_dmabuf(&self) -> Result<Dmabuf>;
    pub fn mapped(&self) -> Option<(&[u8], usize)>;
    pub fn context(&self) -> &Context;
}

pub struct Buffer {
    pub raw: vk::Buffer,
    pub size: u64,
    /* private fields */
}

impl Buffer {
    pub fn new(
        ctx: &Context,
        size: u64,
        usage: vk::BufferUsageFlags,
        host_visible: bool,
    ) -> Result<Buffer>;
    pub fn write(&self, offset: u64, data: &[u8]);
    pub fn read(&self, offset: u64, out: &mut [u8]);
    pub fn device_address(&self) -> vk::DeviceAddress;
}

// crates/vk/src/sync.rs
pub struct TimelineSemaphore {
    pub raw: vk::Semaphore,
    /* private fields */
}

impl TimelineSemaphore {
    pub fn new(ctx: &Context, initial: u64) -> Result<TimelineSemaphore>;
    pub fn value(&self) -> Result<u64>;
    pub fn wait(&self, value: u64, timeout: Option<Duration>) -> Result<bool>;
    pub fn signal(&self, value: u64) -> Result<()>;
}

pub struct BinarySemaphore {
    pub raw: vk::Semaphore,
    /* private fields */
}

impl BinarySemaphore {
    pub fn new(ctx: &Context, exportable: bool) -> Result<BinarySemaphore>;
    pub fn export_sync_file(&self) -> Result<OwnedFd>;
    pub fn import_sync_file(&self, fd: OwnedFd) -> Result<()>;
}

pub struct Fence {
    pub raw: vk::Fence,
    /* private fields */
}

impl Fence {
    pub fn new(ctx: &Context, signaled: bool) -> Result<Fence>;
    pub fn wait(&self, timeout: Option<Duration>) -> Result<bool>;
    pub fn is_signaled(&self) -> Result<bool>;
    pub fn reset(&self) -> Result<()>;
}

// crates/vk/src/command.rs
pub struct CommandPool {
    pub raw: vk::CommandPool,
    /* private fields */
}

impl CommandPool {
    pub fn new(ctx: &Context, queue_family: u32) -> Result<CommandPool>;
    pub fn allocate(&self) -> Result<vk::CommandBuffer>;
    pub fn free(&self, buffers: &[vk::CommandBuffer]);
}

pub fn one_shot<R>(ctx: &Context, record: impl FnOnce(vk::CommandBuffer) -> R) -> Result<R>;

// crates/vk/src/testing.rs
pub fn lavapipe_icd() -> Option<PathBuf>;

pub unsafe fn use_lavapipe() -> bool;
```

Tests (lavapipe, `harness = false`): context creation, memory types, a
render-target image cleared and read back through a host-visible buffer,
timeline semaphore wait/signal, binary semaphore sync-file export after a
submit (when lavapipe supports `SYNC_FD`; skip otherwise), format table
round trips. Syncobj tests run only when a render node exists
(`/dev/dri/renderD*`) and open it read-write; they create, signal, query,
wait and test `signal_eventfd` (no GPU work needed).

Public additions as built (nothing above changed):
`context::default_pipeline_cache_path() -> Option<PathBuf>` (re-exported;
`$XDG_CACHE_HOME/hypertk/pipeline-cache.bin`, else under `$HOME/.cache`),
`BinarySemaphore::try_export_sync_file() -> Result<Option<OwnedFd>>`
(`None`: the driver exported an already signalled payload as fd -1, which
the spec allows; `export_sync_file` then fails with `Error::Unsupported`),
and `format::fourcc_for_vk_format(vk::Format) -> Option<u32>`.

## 5. `hypertk-shaders`

Build-time GLSL 450 → SPIR-V with `naga`, plus reflection into static tables
the renderer reads at run time.

- **Two halves.** Runtime tables (`ShaderModule`, `UniformBlock`,
  `UniformMember`, `TextureBinding`, `UniformWriter`) need no dependency.
  The compiler lives behind the `compiler` feature; build scripts depend on
  `hypertk-shaders = { workspace = true, features = ["compiler"] }` in
  `[build-dependencies]` and on the plain crate in `[dependencies]`.
- **naga 30.0.1 facts** (verified): its GLSL frontend only builds with the
  `wgsl-in` feature also on (an upstream cfg bug; the workspace dependency
  enables `glsl-in`, `wgsl-in`, `spv-out`). It does not support combined
  image samplers. So before parsing, every line
  `layout(binding = N) uniform sampler2D X;` is rewritten into
  `layout(binding = N) uniform texture2D X_texture;`,
  `layout(binding = N) uniform sampler X_sampler;` and
  `#define X sampler2D(X_texture, X_sampler)` (this form was verified to
  compile). hyper-shell's `frame.frag` and `wallpaper.frag` (no samplers)
  compile unchanged; `silhouette.frag` (`binding = 1 ... sampler2D source`)
  compiles after the rewrite. The shader files themselves never change.
- **Bindings after the rewrite.** The image and the sampler keep binding N
  (both in set 0), so one `VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER` at
  binding N serves both (Vulkan allows an `OpTypeImage` and an
  `OpTypeSampler` variable to share the binding of a combined image sampler
  descriptor). naga's validator rejects two globals on one binding unless
  `ValidationFlags::BINDINGS` is off: validate with
  `ValidationFlags::all() - ValidationFlags::BINDINGS`. The table records
  `texture_binding` and `sampler_binding` separately; if a driver or naga's
  SPIR-V writer forces separate bindings, put the sampler at `N + 32`,
  record it, and report it under `contract_issues`: the renderer creates
  combined descriptors when the two are equal and separate
  `SAMPLED_IMAGE` + `SAMPLER` descriptors otherwise.
- **SPIR-V**: `spv::Options` for Vulkan 1.3 (SPIR-V 1.3 is enough), no
  debug info in release builds, entry point `main`.
- **Reflection**: every uniform block (std140 member offsets from naga's
  layouter, array strides, the block size rounded up to 16) and every
  texture. Qt's `ShaderEffect` contract: block at binding 0 begins with
  `mat4 qt_Matrix` (offset 0) and `float qt_Opacity` (offset 64).
- **Generated file** (`Builder::write`): for each shader
  `pub static <NAME>: ::hypertk_shaders::ShaderModule = ShaderModule { ... };`
  with the SPIR-V as a `u32` array literal and the reflection as nested
  static slices; the file starts with
  `// Generated by hypertk-shaders 0.0.1 from <files>. Do not edit.`. It is
  included with `include!(concat!(env!("OUT_DIR"), "/<file>"))`.

```rust
// crates/shaders/src/lib.rs
#[cfg(feature = "compiler")]
pub mod compiler;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UniformType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Int,
    IVec2,
    IVec3,
    IVec4,
    Uint,
    UVec2,
    UVec3,
    UVec4,
    Bool,
    Mat2,
    Mat3,
    Mat4,
    Struct,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UniformMember {
    pub name: &'static str,
    pub offset: u32,
    pub size: u32,
    pub ty: UniformType,
    pub array_len: u32,
    pub array_stride: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UniformBlock {
    pub name: &'static str,
    pub set: u32,
    pub binding: u32,
    pub size: u32,
    pub members: &'static [UniformMember],
}

impl UniformBlock {
    pub fn member(&self, name: &str) -> Option<&UniformMember>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TextureBinding {
    pub name: &'static str,
    pub set: u32,
    pub texture_binding: u32,
    pub sampler_binding: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShaderModule {
    pub name: &'static str,
    pub stage: Stage,
    pub entry_point: &'static str,
    pub spirv: &'static [u32],
    pub uniform_blocks: &'static [UniformBlock],
    pub textures: &'static [TextureBinding],
}

impl ShaderModule {
    pub fn block(&self, binding: u32) -> Option<&UniformBlock>;
    pub fn texture(&self, name: &str) -> Option<&TextureBinding>;
}

pub struct UniformWriter<'a> { /* private */ }

impl<'a> UniformWriter<'a> {
    pub fn new(block: &'a UniformBlock, data: &'a mut [u8]) -> UniformWriter<'a>;
    pub fn set_f32(&mut self, name: &str, value: f32) -> bool;
    pub fn set_vec2(&mut self, name: &str, value: [f32; 2]) -> bool;
    pub fn set_vec3(&mut self, name: &str, value: [f32; 3]) -> bool;
    pub fn set_vec4(&mut self, name: &str, value: [f32; 4]) -> bool;
    pub fn set_i32(&mut self, name: &str, value: i32) -> bool;
    pub fn set_u32(&mut self, name: &str, value: u32) -> bool;
    pub fn set_bool(&mut self, name: &str, value: bool) -> bool;
    pub fn set_mat4(&mut self, name: &str, value: [[f32; 4]; 4]) -> bool;
    pub fn block(&self) -> &UniformBlock;
    pub fn data(&self) -> &[u8];
}

// crates/shaders/src/compiler.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub file: String,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub ty: UniformType,
    pub array_len: u32,
    pub array_stride: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub name: String,
    pub set: u32,
    pub binding: u32,
    pub size: u32,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Texture {
    pub name: String,
    pub set: u32,
    pub texture_binding: u32,
    pub sampler_binding: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledShader {
    pub stage: Stage,
    pub entry_point: String,
    pub spirv: Vec<u32>,
    pub uniform_blocks: Vec<Block>,
    pub textures: Vec<Texture>,
}

pub fn stage_for_path(path: &Path) -> Option<Stage>;

pub fn adapt_combined_samplers(source: &str) -> String;

pub fn compile(
    source: &str,
    stage: Stage,
    file_name: &str,
    defines: &[(&str, &str)],
) -> Result<CompiledShader, Error>;

pub fn generate_item(static_name: &str, file_name: &str, shader: &CompiledShader) -> String;

pub fn static_name(path: &Path) -> String;

#[derive(Clone, Debug, Default)]
pub struct Builder { /* private */ }

impl Builder {
    pub fn new() -> Builder;
    pub fn shader(mut self, path: impl AsRef<Path>) -> Builder;
    pub fn shader_with(
        mut self,
        path: impl AsRef<Path>,
        stage: Stage,
        static_name: &str,
    ) -> Builder;
    pub fn define(mut self, name: &str, value: &str) -> Builder;
    pub fn write(self, out_dir: &Path, file_name: &str) -> Result<PathBuf, Error>;
}
```

Tests: the rewrite (exact output for a sampler line, untouched text
otherwise), compilation and reflection of the three hyper-shell shaders
copied verbatim into `crates/shaders/tests/fixtures/` (`frame.frag` and
`wallpaper.frag` from hyper-shell's `Shaders/`, `silhouette.frag` from
`Modules/Notifications/`; their licenses are already in `LICENSES/` and
`NOTICE`), with the offsets of `qt_Matrix`, `qt_Opacity` and a few named
members checked against std140 by hand; `UniformWriter`; a generated file
that compiles (an integration test crate under `tests/` that includes a
`Builder` output written to `CARGO_TARGET_TMPDIR`, or a doc test).

## 6. `hypertk-scene`

The retained render tree of ARCHITECTURE.md section 7, without GPU code.

- **Arena.** `Scene` stores nodes in a vector with a free list; `NodeId` is
  index + generation, so a stale id fails `contains` and panics in `kind`.
  The root is a `Group`. Children are kept in paint order (back to front).
- **Node kinds**: `Group`, `Rect`, `Image`, `Text`, `Shader`, `Clip`,
  `Layer`, `Transform`, `Opacity` (`OpacityNode` is the cheap alpha of Qt
  Quick's item opacity; `LayerNode` is the offscreen pass with effects).
- **Bounds.** Leaf bounds: `Rect` its rect (grown by half a pixel for
  antialiasing), `Image` its rect, `Text` the union of its runs' ink boxes
  (advance × ascent+descent per run; decorations included), `Shader` its
  rect. Containers: the union of the children mapped through the container
  (`Transform`), intersected with the clip (`Clip`), grown by effect reach
  (`Layer`: blur radius, shadow offset + blur + spread).
- **Damage.** Every mutation (`append`, `insert_before`, `reparent`,
  `remove`, `set_kind`, `update`, `set_visible`) damages the affected
  subtree's world bounds before and after the change. Cache bounds and
  invalidate up the ancestor chain; `take_damage` returns the accumulated
  `Region` in root coordinates and clears it.
- **Walk.** Paint order, depth first; `enter` before children, `leave`
  after; invisible subtrees and subtrees outside the walk area are skipped.
  `WalkState` carries the accumulated transform, opacity (the product of
  `Opacity` nodes; inside a `Layer` it restarts at 1), the clip stack
  (outermost first; each with its world-space bounding box intersected with
  the outer ones, usable as a scissor) and the node's clipped world bounds.

```rust
// crates/scene/src/lib.rs
pub use hypertk_core::geom::{Color, CornerRadii, IRect, Point, Rect, Region, Size, Transform};
pub use nodes::{
    Border, ClipNode, Effect, Fill, FillMode, GradientStop, ImageNode, LayerNode, LinearGradient,
    NodeKind, OpacityNode, RadialGradient, RectNode, ShaderNode, TextNode, TextureId,
    TransformNode,
};
pub use scene::{NodeId, Scene, Visitor, WalkControl, WalkState, WorldClip};

// crates/scene/src/nodes.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TextureId(pub u64);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GradientStop {
    pub offset: f32,
    pub color: Color,
}

#[derive(Clone, PartialEq, Debug)]
pub struct LinearGradient {
    pub start: Point,
    pub end: Point,
    pub stops: Vec<GradientStop>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RadialGradient {
    pub center: Point,
    pub radius: f32,
    pub stops: Vec<GradientStop>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Fill {
    Solid(Color),
    Linear(LinearGradient),
    Radial(RadialGradient),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RectNode {
    pub rect: Rect,
    pub fill: Fill,
    pub radii: CornerRadii,
    pub border: Option<Border>,
    pub antialiasing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FillMode {
    #[default]
    Stretch,
    PreserveAspectFit,
    PreserveAspectCrop,
    Tile,
    TileVertically,
    TileHorizontally,
    Pad,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ImageNode {
    pub rect: Rect,
    pub texture: TextureId,
    pub texture_size: (u32, u32),
    pub source_rect: Option<Rect>,
    pub fill_mode: FillMode,
    pub smooth: bool,
    pub mipmap: bool,
    pub tint: Color,
}

#[derive(Clone, PartialEq, Debug)]
pub struct TextNode {
    pub origin: Point,
    pub runs: Rc<[GlyphRun]>,
    pub color: Color,
    pub decorations: Vec<Rect>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ShaderNode {
    pub rect: Rect,
    pub shader: &'static ShaderModule,
    pub uniforms: Vec<u8>,
    pub textures: Vec<(u32, TextureId)>,
    pub blending: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ClipNode {
    pub rect: Rect,
    pub radii: CornerRadii,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    Blur {
        radius: f32,
    },
    DropShadow {
        offset: Point,
        blur: f32,
        spread: f32,
        color: Color,
    },
    RectangularShadow {
        rect: Rect,
        radii: CornerRadii,
        offset: Point,
        blur: f32,
        spread: f32,
        color: Color,
    },
    Colorize {
        color: Color,
    },
    Mask {
        texture: TextureId,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub struct LayerNode {
    pub opacity: f32,
    pub effects: Vec<Effect>,
    pub bounds: Option<Rect>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TransformNode {
    pub transform: Transform,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OpacityNode {
    pub opacity: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum NodeKind {
    Group,
    Rect(RectNode),
    Image(ImageNode),
    Text(TextNode),
    Shader(ShaderNode),
    Clip(ClipNode),
    Layer(LayerNode),
    Transform(TransformNode),
    Opacity(OpacityNode),
}

// crates/scene/src/scene.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId { /* private */ }

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WorldClip {
    pub rect: Rect,
    pub radii: CornerRadii,
    pub transform: Transform,
    pub bounds: Rect,
}

#[derive(Clone, PartialEq, Debug)]
pub struct WalkState {
    pub transform: Transform,
    pub opacity: f32,
    pub clips: Vec<WorldClip>,
    pub bounds: Rect,
    pub depth: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WalkControl {
    Continue,
    SkipChildren,
    Stop,
}

pub trait Visitor {
    fn enter(&mut self, id: NodeId, kind: &NodeKind, state: &WalkState) -> WalkControl;
    fn leave(&mut self, id: NodeId, kind: &NodeKind, state: &WalkState);
}

pub struct Scene { /* private */ }

impl Default for Scene {
    fn default() -> Self;
}

impl Scene {
    pub fn new() -> Scene;
    pub fn root(&self) -> NodeId;
    pub fn append(&mut self, parent: NodeId, kind: NodeKind) -> NodeId;
    pub fn insert_before(&mut self, sibling: NodeId, kind: NodeKind) -> NodeId;
    pub fn reparent(&mut self, id: NodeId, parent: NodeId, before: Option<NodeId>);
    pub fn remove(&mut self, id: NodeId);
    pub fn contains(&self, id: NodeId) -> bool;
    pub fn kind(&self, id: NodeId) -> &NodeKind;
    pub fn set_kind(&mut self, id: NodeId, kind: NodeKind);
    pub fn update(&mut self, id: NodeId, f: impl FnOnce(&mut NodeKind));
    pub fn set_visible(&mut self, id: NodeId, visible: bool);
    pub fn is_visible(&self, id: NodeId) -> bool;
    pub fn parent(&self, id: NodeId) -> Option<NodeId>;
    pub fn children(&self, id: NodeId) -> &[NodeId];
    pub fn local_bounds(&self, id: NodeId) -> Rect;
    pub fn world_transform(&self, id: NodeId) -> Transform;
    pub fn world_bounds(&self, id: NodeId) -> Rect;
    pub fn damage(&mut self, rect: Rect);
    pub fn damage_node(&mut self, id: NodeId);
    pub fn has_damage(&self) -> bool;
    pub fn take_damage(&mut self) -> Region;
    pub fn walk(&self, area: Option<Rect>, visitor: &mut impl Visitor);
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}
```

Tests: insertion order and reparenting, stale ids, bounds of every kind
through transforms and clips, damage of each mutation (exact regions), the
walk order and states, skipping by area.

## 7. `hypertk-render`

Renders a `Scene` into a `hypertk_vk::Image` with dynamic rendering.

- **What it needs**: from `hypertk-vk` the context, images, command pools
  and semaphores; from `hypertk-text` `GlyphKey` and `Rasterizer` to fill its
  atlases (it owns one `Rasterizer`); from `hypertk-shaders` its own shaders
  compiled in its `build.rs` and the tables of shader nodes.
- **Colour** (ARCHITECTURE.md section 6): targets are `UNORM`, colours stay
  sRGB-encoded, the shaders output premultiplied colour, blending is
  `ONE, ONE_MINUS_SRC_ALPHA` (gradients interpolate premultiplied).
  No linearisation anywhere in the interface path.
- **Frame**: `render` begins a command buffer, transitions the target from
  `old_layout` (acquiring from the foreign queue family when `foreign`),
  restricts drawing to the damage (scissor = bounding box of the damage in
  buffer pixels, `Region::to_pixels(scale)`; a per-rectangle loop when the
  region has several distant rectangles, after splitting them into
  rectangles that do not overlap, since a `Region`'s rectangles may overlap
  and a pixel drawn twice blends translucent content twice), clears the
  damaged area when
  `clear` is set, walks the scene with the damage as the area, batches
  consecutive nodes of the same pipeline into instanced draws, renders
  `Layer`s into pooled offscreen images first (effects: dual Kawase blur at
  the layer's scale, analytic rectangular shadows, drop shadows from the
  layer's blurred alpha, colorise, mask), ends with the transition to
  `final_layout` (releasing to the foreign family when `foreign`), and
  submits with `wait`/`signal` plus an internal timeline semaphore for
  frame-in-flight tracking.
- **Pipelines**: SDF rounded rectangle (fill, gradient, border, per-corner
  radii, antialiasing of one buffer pixel), image (fill modes resolved on the
  CPU into quads and texture coordinates; tiling by `REPEAT` samplers), glyph
  (R8 atlas, colour from the node; RGBA atlas for colour glyphs), layer
  composite, blur down/up, shadow, and one pipeline per shader-node module
  (created on first use from `ShaderModule::spirv` with HyperTK's vertex
  shader: a quad emitting `qt_TexCoord0` and `gl_Position = qt_Matrix *
  vertex`). Clips: rectangular ones by scissor, rounded ones by an SDF in
  every fragment shader (push constant with the innermost rounded clip in
  buffer pixels; deeper rounded nesting renders the clip as a layer mask).
- **Shader nodes**: one uniform buffer slice per node with the node's
  `uniforms`, `qt_Matrix` (node rect → clip space, including the target's
  scale and the world transform) and `qt_Opacity` (walk opacity) written at
  their reflected offsets; textures bound per `TextureBinding` (combined
  descriptor when the bindings are equal, else separate). A shader node
  under a rounded or rotated clip is drawn into an offscreen pass over its
  visible bounds, composited with the clip's SDF (batch-4 integration: the
  QML shell's `ClippingRectangle` clips a `ShaderEffect`, e.g. the recents
  desk tile's wallpaper, to its rounded corners).
- **Textures**: `create_texture` uploads through a staging buffer;
  `Texture` drop is deferred until the frames using it completed; a bindless
  array of `max_textures` sampled images indexed by `TextureId` (as built:
  one descriptor set per texture from pools of `max_textures` sets, because
  naga's GLSL frontend has no arrays of textures; draws are batched per
  texture). A frame that fails before its submission leaves the queued
  uploads and the tracked layouts as they were.
- **Text**: glyphs are positioned at `round(x × scale × 4) / 4` buffer
  pixels (four subpixel bins); the integer part positions the quad. Atlas
  pages are `atlas_size²`, R8 and RGBA8, packed with a skyline packer,
  evicted least-recently-used per page when full.

```rust
// crates/render/src/lib.rs
#[derive(Debug)]
pub enum Error {
    Vulkan(hypertk_vk::Error),
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {}

impl From<hypertk_vk::Error> for Error {
    fn from(e: hypertk_vk::Error) -> Error;
}

impl From<vk::Result> for Error {
    fn from(r: vk::Result) -> Error;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TextureFormat {
    Rgba8Premultiplied,
    Bgra8Premultiplied,
    Alpha8,
}

pub struct Texture { /* private */ }

impl Texture {
    pub fn id(&self) -> TextureId;
    pub fn size(&self) -> (u32, u32);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SemaphoreWait {
    pub semaphore: vk::Semaphore,
    pub value: u64,
    pub stages: vk::PipelineStageFlags2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SemaphoreSignal {
    pub semaphore: vk::Semaphore,
    pub value: u64,
    pub stages: vk::PipelineStageFlags2,
}

pub struct RenderTarget<'a> {
    pub image: &'a Image,
    pub old_layout: vk::ImageLayout,
    pub final_layout: vk::ImageLayout,
    pub foreign: bool,
    pub scale: f32,
    pub damage: &'a Region,
    pub clear: Option<Color>,
    pub wait: &'a [SemaphoreWait],
    pub signal: &'a [SemaphoreSignal],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RendererOptions {
    pub max_textures: u32,
    pub atlas_size: u32,
    pub frames_in_flight: u32,
}

impl Default for RendererOptions {
    fn default() -> Self;
}

pub struct Renderer { /* private */ }

impl Renderer {
    pub fn new(ctx: &Context, options: RendererOptions) -> Result<Renderer, Error>;
    pub fn create_texture(
        &mut self,
        width: u32,
        height: u32,
        format: TextureFormat,
        pixels: &[u8],
        mipmaps: bool,
    ) -> Result<Texture, Error>;
    pub fn update_texture(
        &mut self,
        texture: &Texture,
        area: IRect,
        pixels: &[u8],
    ) -> Result<(), Error>;
    pub fn import_texture(&mut self, image: Image) -> Result<Texture, Error>;
    pub fn render(
        &mut self,
        scene: &Scene,
        target: &RenderTarget<'_>,
        fonts: &FontDb,
    ) -> Result<(), Error>;
    pub fn render_to_pixels(
        &mut self,
        scene: &Scene,
        width: u32,
        height: u32,
        scale: f32,
        clear: Color,
        fonts: &FontDb,
    ) -> Result<Vec<u8>, Error>;
    pub fn trim(&mut self);
}
```

Render tests (lavapipe, `harness = false`, `render_to_pixels`): a solid
rectangle, rounded corners and a border, a linear and a radial gradient,
opacity, a rectangular clip and a rounded clip, a transform with rotation,
an image in each fill mode, a blur and a shadow layer, a text run (with a
font from the system database; skipped when it has none), and hyper-shell's
`silhouette.frag` as a shader node: compared with reference PNGs in
`crates/render/tests/reference/` within a per-channel tolerance of 2 (4 for
blur). The references are reviewed by eye once, then committed; regenerate
only with `HYPERTK_UPDATE_REFERENCES=1`.

## 8. `hypertk-text`

Fonts, shaping, rasterisation and layout, pure Rust.

- **FontDb**: fontconfig's configuration files (parsed with
  `fontconfig-parser`: `<dir>`, `<include>`, `<alias>`; `prefix="xdg"` and `~`
  resolved from the environment; `<match target="pattern">` rules read and
  applied by our own code, see below), recursive scans of the directories; faces
  read with `skrifa`/`read-fonts` (names, OS/2 weight/width/slant, `fvar`
  axes, COLR/CBDT presence); files mapped read-only on first use. Matching:
  CSS font matching (width, then style, then weight), variable faces cover
  their axis ranges, generic families through the aliases (default aliases
  when the configuration has none: `sans-serif` → Noto Sans, DejaVu Sans;
  `monospace` → Noto Sans Mono, DejaVu Sans Mono; `serif` → Noto Serif,
  DejaVu Serif; `emoji` → Noto Color Emoji). Fallback: the first face of the
  query's families, then of `sans-serif`, then any face, that has the
  character's glyph (`cmap`), cached per (character class, query).
- **fontconfig `<match>` rules** (batch-3 fix, `crate::fc_match`, written
  from `fonts-conf(5)` and `fonts.dtd`): `fontconfig-parser` rejects whole
  files for constructs it does not know, among them the standard
  `conf.d/48-guessfamily.conf` (`<const xsi:nil="true"/>` with the `xsi`
  prefix undeclared), `48-spacing.conf` (the `monospace` constant of
  `genericfamily`) and `49-sansserif.conf` (`qual="first"`). Every
  `<match>` is therefore cut out of a file before `fontconfig-parser`
  reads the rest (a `<description>` marker keeps its place, so rules stay
  in configuration order with the includes) and read by a small XML
  reader of our own. Pattern rules (the default target) are applied to
  every query's family list before resolution: tests with `qual`
  `any`/`all`/`first`/`not_first` (an absent property matches `all`
  only), every `compare`, `ignore-blanks`; edits with every `mode`
  relative to the matched value as the documented table says (`binding`
  ignored: families rank by order); values `string`, `int`, `double`,
  `bool`, `const` (the documented constants) and `xsi:nil` (an empty
  value that equals nothing). Strings compare case-insensitively. Rules
  with other constructs (expressions, `<name>`, a test on the font) and
  `target="font"`/`"scan"` rules are skipped (a debug log). `FontQuery`
  has no spacing, so rules testing `spacing` (48-spacing's) never fire
  for a query; the generic family of a `Family` enters the pattern by its
  fontconfig name (`sans-serif`, `monospace`, ...).
- **Shaper**: `harfrust` with the font's variations (normalised through
  `fvar`) and features; units scaled to pixels by `size / units_per_em`; y
  down. `GlyphRun.glyphs` in visual order, clusters as byte offsets.
- **Rasterizer**: outlines from `skrifa` at the size and variation, hinting
  off; our own coverage rasteriser (exact area coverage per pixel, nonzero
  winding, 8-bit); `GlyphKey::new` bins the pen x to quarter pixels and the
  outline is shifted by the bin; COLR v0 layers composited in premultiplied
  RGBA (v1 gradients where `skrifa` provides them); CBDT/sbix bitmaps decoded
  with the workspace's `png` crate (add it to this crate's
  `[dependencies]` when you implement CBDT), scaled to the size.
- **Layout**: `unicode-bidi` paragraphs and runs, itemisation by font
  fallback and span style, shaping per item, line breaking with
  `unicode-linebreak` opportunities (and grapheme boundaries from
  `unicode-segmentation` for `Anywhere`), wrap modes, `max_lines`, eliding
  with U+2026 (end, start, middle: as Qt does), alignment (`Start`/`End`
  follow the paragraph direction), line height (proportional to Qt's line
  height, `ceil(ascent + descent)` with both truncated to 1/64 px as Qt's
  26.6 fixed point holds them, the baseline `ascent` below the line's top
  (observed with Qt 6, batch-4 integration); or fixed), letter and word
  spacing. A line's width is Qt's natural line width
  (`QTextLine::naturalTextWidth`, observed with Qt 6.12 through Quickshell
  in the rig, fleet-3 integration): its advances plus the overhang of its
  last glyph, `ceil(ink right) − round(advance)` in pixels when positive
  (unhinted outline bounds at the font's variation); it counts for
  `TextLayout.size`, for the alignment and for line breaking (a wrapped
  line fits with its overhang). The rule matched all 544 probed texts of
  Adwaita Sans and 542 of 544 of Google Sans Flex (TrueType); FreeType's
  CFF hinter moves outlines horizontally, so CFF faces may differ from Qt
  by 1 px.
  `TextLayout.runs` are
  positioned (`GlyphRun::origin` = baseline start relative to the layout's
  top-left); underline and strikeout rectangles from the font metrics.
- **Markup**: the notification subset, never failing (section API below).

```rust
// crates/text/src/lib.rs
pub mod font_db;
pub mod layout;
pub mod markup;
pub mod raster;
pub mod shape;

pub use font_db::{
    Axis, FaceId, FaceInfo, Family, FontData, FontDb, FontQuery, Style, Tag, Weight, Width,
};
pub use layout::{
    Align, Elide, LineHeight, ParagraphStyle, TextLayout, TextLine, TextStyle, Wrap, layout,
};
pub use markup::{InlineImage, RichText, Span, parse_markup};
pub use raster::{GlyphFormat, GlyphImage, GlyphKey, PathCommand, Rasterizer, fill_path};
pub use shape::{
    Direction, Feature, Font, FontMetrics, Glyph, GlyphRun, RunStyle, Shaper, Variation,
};

// crates/text/src/font_db.rs
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Tag(pub [u8; 4]);

impl Tag {
    pub const fn new(bytes: &[u8; 4]) -> Tag;
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FaceId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Weight(pub u16);

impl Weight {
    pub const THIN: Weight = Weight(100);
    pub const LIGHT: Weight = Weight(300);
    pub const NORMAL: Weight = Weight(400);
    pub const MEDIUM: Weight = Weight(500);
    pub const SEMIBOLD: Weight = Weight(600);
    pub const BOLD: Weight = Weight(700);
    pub const BLACK: Weight = Weight(900);
}

impl Default for Weight {
    fn default() -> Self;
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Width(pub u16);

impl Width {
    pub const NORMAL: Width = Width(100);
}

impl Default for Width {
    fn default() -> Self;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Style {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    Name(String),
    SansSerif,
    Serif,
    Monospace,
    Emoji,
    SystemUi,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Axis {
    pub tag: Tag,
    pub min: f32,
    pub default: f32,
    pub max: f32,
}

#[derive(Clone, Debug)]
pub struct FaceInfo {
    pub id: FaceId,
    pub path: Option<PathBuf>,
    pub index: u32,
    pub families: Vec<String>,
    pub postscript_name: String,
    pub weight: Weight,
    pub width: Width,
    pub style: Style,
    pub monospace: bool,
    pub axes: Vec<Axis>,
    pub color: bool,
}

#[derive(Clone)]
pub struct FontData { /* private */ }

impl FontData {
    pub fn bytes(&self) -> &[u8];
    pub fn index(&self) -> u32;
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FontQuery {
    pub families: Vec<Family>,
    pub weight: Weight,
    pub width: Width,
    pub style: Style,
}

impl Default for FontQuery {
    fn default() -> Self;
}

pub struct FontDb { /* private */ }

impl Default for FontDb {
    fn default() -> Self;
}

impl FontDb {
    pub fn new() -> FontDb;
    pub fn load_system_fonts(&mut self) -> io::Result<()>;
    pub fn load_fontconfig(&mut self, config_file: &Path) -> io::Result<()>;
    pub fn add_dir(&mut self, dir: &Path) -> io::Result<usize>;
    pub fn add_file(&mut self, path: &Path) -> io::Result<Vec<FaceId>>;
    pub fn add_data(&mut self, data: Arc<[u8]>) -> io::Result<Vec<FaceId>>;
    pub fn set_alias(&mut self, generic: Family, families: Vec<String>);
    pub fn faces(&self) -> Vec<&FaceInfo>;
    pub fn face(&self, id: FaceId) -> Option<&FaceInfo>;
    pub fn data(&self, id: FaceId) -> Option<FontData>;
    pub fn query(&self, query: &FontQuery) -> Option<FaceId>;
    pub fn fallback(&self, ch: char, query: &FontQuery) -> Option<FaceId>;
}

// crates/text/src/shape.rs
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Variation {
    pub tag: Tag,
    pub value: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Feature {
    pub tag: Tag,
    pub value: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Direction {
    #[default]
    Ltr,
    Rtl,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Font {
    pub face: FaceId,
    pub size: f32,
    pub variations: Vec<Variation>,
    pub features: Vec<Feature>,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strikeout_offset: f32,
    pub strikeout_thickness: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Glyph {
    pub id: u32,
    pub cluster: u32,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RunStyle {
    pub underline: bool,
    pub strikeout: bool,
    pub link: Option<usize>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct GlyphRun {
    pub font: Font,
    pub glyphs: Vec<Glyph>,
    pub origin: Point,
    pub advance: f32,
    pub metrics: FontMetrics,
    pub text_range: Range<usize>,
    pub direction: Direction,
    pub style: RunStyle,
}

pub struct Shaper { /* private */ }

impl Default for Shaper {
    fn default() -> Self;
}

impl Shaper {
    pub fn new() -> Shaper;
    pub fn shape(
        &mut self,
        db: &FontDb,
        font: &Font,
        text: &str,
        direction: Direction,
        script: Option<Tag>,
        language: Option<&str>,
    ) -> GlyphRun;
    pub fn metrics(&mut self, db: &FontDb, font: &Font) -> FontMetrics;
}

// crates/text/src/raster.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlyphKey {
    pub face: FaceId,
    pub glyph: u32,
    pub size_64: u32,
    pub variations: u64,
    pub subpixel: u8,
}

impl GlyphKey {
    pub fn new(font: &Font, glyph: u32, x: f32) -> (GlyphKey, i32);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GlyphFormat {
    Alpha8,
    Rgba8Premultiplied,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GlyphImage {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub format: GlyphFormat,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PathCommand {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CubicTo(Point, Point, Point),
    Close,
}

pub struct Rasterizer { /* private */ }

impl Default for Rasterizer {
    fn default() -> Self;
}

impl Rasterizer {
    pub fn new() -> Rasterizer;
    pub fn outline(
        &mut self,
        db: &FontDb,
        key: &GlyphKey,
        variations: &[Variation],
    ) -> Option<Vec<PathCommand>>;
    pub fn rasterize(
        &mut self,
        db: &FontDb,
        key: &GlyphKey,
        variations: &[Variation],
    ) -> Option<GlyphImage>;
}

pub fn fill_path(path: &[PathCommand], offset: Point, width: u32, height: u32) -> Vec<u8>;

// crates/text/src/markup.rs
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Span {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub link: Option<usize>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InlineImage {
    pub position: usize,
    pub source: String,
    pub alt: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RichText {
    pub text: String,
    pub spans: Vec<Span>,
    pub links: Vec<String>,
    pub images: Vec<InlineImage>,
}

impl RichText {
    pub fn plain(text: &str) -> RichText;
}

pub fn parse_markup(markup: &str) -> RichText;

// crates/text/src/layout.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Wrap {
    #[default]
    NoWrap,
    Word,
    Anywhere,
    WordOrAnywhere,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Elide {
    #[default]
    None,
    Start,
    Middle,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Align {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    Proportional(f32),
    Fixed(f32),
}

impl Default for LineHeight {
    fn default() -> Self;
}

#[derive(Clone, PartialEq, Debug)]
pub struct TextStyle {
    pub families: Vec<Family>,
    pub size: f32,
    pub weight: Weight,
    pub width: Width,
    pub style: Style,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub variations: Vec<Variation>,
    pub features: Vec<Feature>,
    pub underline: bool,
    pub strikeout: bool,
}

impl Default for TextStyle {
    fn default() -> Self;
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct ParagraphStyle {
    pub max_width: Option<f32>,
    pub wrap: Wrap,
    pub elide: Elide,
    pub max_lines: Option<u32>,
    pub align: Align,
    pub line_height: LineHeight,
    pub direction: Option<Direction>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct TextLine {
    pub text_range: Range<usize>,
    pub runs: Range<usize>,
    pub rect: Rect,
    pub baseline: f32,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct TextLayout {
    pub runs: Vec<GlyphRun>,
    pub lines: Vec<TextLine>,
    pub size: Size,
    pub truncated: bool,
    pub decorations: Vec<Rect>,
    pub links: Vec<(Rect, usize)>,
}

impl TextLayout {
    pub fn hit_test(&self, point: Point) -> usize;
    pub fn cursor_rect(&self, offset: usize) -> Rect;
    pub fn link_at(&self, point: Point) -> Option<usize>;
}

pub fn layout(
    db: &FontDb,
    shaper: &mut Shaper,
    text: &RichText,
    style: &TextStyle,
    paragraph: &ParagraphStyle,
) -> TextLayout;
```

Tests: a `fonts.conf` fixture pointing at a fixture directory (fonts:
generate none; use system fonts found through `/etc/fonts/fonts.conf` and
skip the font-dependent cases when there are none, or commit a small
OFL/Apache-licensed test font only after reporting it), matching rules on
synthetic `FaceInfo` sets, shaping of Latin and Arabic text (ligature and
RTL order checked by glyph count/order, not ids), rasteriser coverage of
hand-made paths (a square, a triangle, a circle approximation: exact sums),
layout (wrap, elide in three modes, max lines, alignment, bidi), markup
(every tag, entities, malformed input). The Material Symbols ligature case
reads the font file's path from `HYPERTK_TEST_MATERIAL_SYMBOLS` (it prints
"skipped" and passes without it).

## 9. `hypertk-present`

Vulkan images on a `wl_surface` without `VK_KHR_wayland_surface`: the logic
of Mesa's `wsi_common_wayland.c` and `wsi_common_drm.c` (MIT) ported onto
`hypertk-wayland-client`.

- **Globals** (`PresentContext::new`): `wl_compositor` v6 (required),
  `zwp_linux_dmabuf_v1` v4+ (v5 when offered), `wp_linux_drm_syncobj_manager_v1`,
  `wp_presentation`, `wp_viewporter`, `wp_fractional_scale_manager_v1`,
  `wp_fifo_manager_v1`, `wp_commit_timing_manager_v1`, `wp_color_manager_v1`,
  `wp_single_pixel_buffer_manager_v1`, `wl_shm`. The default feedback
  (`get_default_feedback`) is read to its `done` with round trips: the
  format table (an fd mapped read-only: 16-byte entries of fourcc, padding,
  modifier), `main_device`, tranches (target device, formats as indices,
  scanout flag).
- **Choosing a format** (`PresentSurface`): the first of
  `SurfaceOptions::formats` (alpha formats first) for which the compositor's
  feedback lists modifiers that the Vulkan device can render to
  (`Context::format_modifiers` with `COLOR_ATTACHMENT`, and
  `supports_dmabuf_image` with the size); the image is created with the whole
  intersection as its modifier list (the driver picks). The per-surface
  feedback (`get_surface_feedback`) replaces the default one when it arrives
  (scanout tranches first), and buffers are reallocated on the next acquire
  when the chosen modifier is no longer listed. Without dmabuf or without a
  shared format: `wl_shm` (`SyncMode::Shm`): host-visible linear images,
  copied into a memfd pool after a fence wait (`wl_shm` formats ARGB8888 /
  XRGB8888).
- **Ring**: `buffer_count` buffers per surface, each an exported dmabuf
  wrapped once in a `wl_buffer` (`zwp_linux_buffer_params_v1.create_immed`)
  with its binary `render_done` semaphore and, for explicit sync, its own
  syncobj timeline. Buffer age: frames since the buffer was last presented
  (0 after allocation). A `Frame` dropped without `present` (a failed
  render) gives its buffer back; a `Frame` acquired before the ring was
  reallocated is not presented (`present` drops it).
- **Explicit sync** (when the manager exists and the semaphore can export a
  sync file): per surface one `wp_linux_drm_syncobj_surface_v1`, per image
  one timeline (`Syncobj`, imported once with `import_timeline`; review fix:
  one timeline shared by the images is wrong, because a signalled point
  implies every earlier one, so the next image's acquire point would mark
  the previous image released); on the image's `k`-th present: the
  `render_done` sync file goes to timeline point `2k+1` (`set_acquire_point`),
  `set_release_point` at `2k+2`; the buffer is free again when that point
  signals, which `Syncobj::signal_eventfd` turns into a readable eventfd
  registered with the loop (`set_release_handler` fires). **Implicit sync**
  otherwise: the sync file is imported into the dmabuf as a write fence
  (`dmabuf_sync::import_sync_file`); the buffer is free on `wl_buffer.release`;
  before reuse its read fences are exported (`export_sync_file`) and imported
  into a binary semaphore handed out as `Frame::acquire_wait`. When neither
  ioctl exists: `SyncMode::FenceWait` (wait for the render's fence, then
  commit).
- **Frames**: `request_frame` asks for `wl_surface.frame` with the next
  commit; the callback calls the frame handler with `FrameTiming` (the
  target time is the last presentation time + refresh from
  `wp_presentation_feedback`, else the callback time + 16.67 ms). With
  `wp_fifo_v1` a `set_barrier`/`wait_barrier` pair per commit; with
  `wp_commit_timing_v1` the target time is set as the commit's timestamp.
- **Damage**: `present` sends `damage_buffer` for the given rectangles (all
  of the buffer when the list is empty).
- **Scale**: `wp_fractional_scale_v1.preferred_scale` (120ths) when bound,
  else `wl_surface.preferred_buffer_scale` × 120. Buffers are
  `Scale::apply(logical)`; with the viewporter, `set_destination(logical)`
  maps them back; without it only integer scales via
  `wl_surface.set_buffer_scale`.
- **Colour**: with `wp_color_manager_v1` and a description, a parametric
  image description (`create_parametric_creator`: transfer function,
  primaries, `set_luminances(min, max, reference)`), set on a
  `wp_color_management_surface_v1` with the perceptual intent.

```rust
// crates/present/src/lib.rs
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Vulkan(hypertk_vk::Error),
    Bind(BindError),
    NoFormat,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error;
}

impl From<hypertk_vk::Error> for Error {
    fn from(e: hypertk_vk::Error) -> Error;
}

impl From<BindError> for Error {
    fn from(e: BindError) -> Error;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Capabilities {
    pub dmabuf: bool,
    pub explicit_sync: bool,
    pub presentation_time: bool,
    pub viewporter: bool,
    pub fractional_scale: bool,
    pub fifo: bool,
    pub commit_timing: bool,
    pub color_management: bool,
    pub single_pixel_buffer: bool,
    pub shm: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DmabufFormat {
    pub fourcc: u32,
    pub modifier: u64,
    pub scanout: bool,
}

pub struct PresentContext { /* private */ }

impl PresentContext {
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        event_loop: &EventLoop,
    ) -> Result<PresentContext, Error>;
    pub fn capabilities(&self) -> Capabilities;
    pub fn main_device(&self) -> Option<DrmNode>;
    pub fn dmabuf_formats(&self) -> Vec<DmabufFormat>;
    pub fn vulkan_options(&self) -> ContextOptions;
    pub fn compositor(&self) -> &Sp<wayland::CcWlCompositor>;
    pub fn create_surface(&self) -> Sp<wayland::CcWlSurface>;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SyncMode {
    Explicit,
    Implicit,
    FenceWait,
    Shm,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TransferFunction {
    Srgb,
    Pq,
    Hlg,
    Linear,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ImageDescription {
    pub transfer: TransferFunction,
    pub bt2020: bool,
    pub min_luminance: f32,
    pub max_luminance: f32,
    pub reference_luminance: f32,
}

impl Default for ImageDescription {
    fn default() -> Self;
}

#[derive(Clone, PartialEq, Debug)]
pub struct SurfaceOptions {
    pub formats: Vec<u32>,
    pub buffer_count: u32,
    pub force_shm: bool,
    pub image_description: Option<ImageDescription>,
}

impl Default for SurfaceOptions {
    fn default() -> Self;
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Scale(pub u32);

impl Scale {
    pub const ONE: Scale = Scale(120);
    pub fn factor(self) -> f64;
    pub fn apply(self, logical: u32) -> u32;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Presented {
    pub time: Duration,
    pub refresh: Option<Duration>,
    pub sequence: u64,
    pub flags: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameTiming {
    pub callback_time: Duration,
    pub last_presented: Option<Presented>,
    pub target_time: Duration,
}

pub struct Frame {
    pub image: Rc<Image>,
    pub age: u32,
    pub old_layout: vk::ImageLayout,
    pub final_layout: vk::ImageLayout,
    pub foreign: bool,
    pub render_done: vk::Semaphore,
    pub acquire_wait: Option<vk::Semaphore>,
    pub scale: f64,
    pub size: (u32, u32),
    /* private fields */
}

pub struct PresentSurface { /* private */ }

impl PresentSurface {
    pub fn new(
        ctx: &PresentContext,
        vulkan: &Context,
        surface: Sp<wayland::CcWlSurface>,
        options: SurfaceOptions,
    ) -> Result<PresentSurface, Error>;
    pub fn surface(&self) -> &Sp<wayland::CcWlSurface>;
    pub fn sync_mode(&self) -> SyncMode;
    pub fn set_logical_size(&mut self, width: u32, height: u32);
    pub fn logical_size(&self) -> (u32, u32);
    pub fn scale(&self) -> Scale;
    pub fn buffer_size(&self) -> (u32, u32);
    pub fn set_scale_handler(&self, handler: impl Fn(Scale) + 'static);
    pub fn set_frame_handler(&self, handler: impl Fn(FrameTiming) + 'static);
    pub fn set_release_handler(&self, handler: impl Fn() + 'static);
    pub fn request_frame(&mut self);
    pub fn acquire(&mut self) -> Result<Option<Frame>, Error>;
    pub fn present(&mut self, frame: Frame, damage: &[IRect]) -> Result<(), Error>;
    pub fn set_image_description(
        &mut self,
        description: Option<ImageDescription>,
    ) -> Result<(), Error>;
    pub fn release_buffers(&mut self);
}
```

Tests: format-table parsing and modifier intersection on synthetic data;
the shm path end to end against HyperWM's server core (the test server binds
`wl_compositor`, `wl_shm`, reads the committed pixels back, as
HyperWM's `client_server_roundtrip` does) with a lavapipe context; the
dmabuf and explicit-sync paths in a rig test (`#[ignore]`, Hyprland nested in
labwc).

As built: the dmabuf and explicit-sync paths run against the same
in-process test compositor on the real GPU (`tests/dmabuf.rs`,
`harness = false`), only when `HYPERTK_TEST_REAL_GPU=1` (it prints
"skipped" and passes otherwise; never several GPU tests at once). The rig
test against Hyprland is not written yet. `hypertk-vk`'s `tests/real_gpu.rs`
uses the same variable.

Batch 2 (additive, by `hypertk`'s group C): `pub fn destroy(self)` on
`PresentSurface` destroys the buffers, the viewport, the fractional scale,
FIFO, commit timer, surface feedback, colour and explicit-sync objects
(for windows that destroy their `wl_surface` next); a ring buffer that is
dropped (reallocation, `release_buffers`) sends `wl_buffer.destroy` and
destroys its timeline object.

## 10. `hypertk-input`

The seat, device classes, Android-style dispatch and detectors (10.1,
batch 1), keyboard text and the clipboard (10.2, batch 2).

### 10.1 Batch 1: the seat, dispatch and detectors

- **Seat**: the first `wl_seat` (v9); `wl_pointer` (v9: `axis_value120`,
  `axis_source`, `axis_relative_direction`, frames), `wl_keyboard` (keymap
  fd: kept as an `OwnedFd` + size for HyperWM's xkb later, not parsed;
  `repeat_info`; modifiers), `wl_touch` (frames, cancel, shape and
  orientation), `zwp_tablet_manager_v2` tools (pen, eraser, brush, pencil,
  airbrush as Stylus/Eraser; pressure normalised from 0..65535, tilt,
  rotation, distance; proximity in/out as hover enter/exit; tip down/up as
  down/up; buttons), `zwp_pointer_gestures_v1` (v3: swipe, pinch, hold).
  Events of one protocol frame are collected and delivered after the frame.
- **Device classes**: touch → `TouchScreen`; tablet tool → `Stylus` /
  `Eraser`; pointer → `TouchPad` once `axis_source` was `finger` or
  `continuous` in the current axis sequence, `Mouse` otherwise (wheel,
  wheel_tilt, or motion without axis information). A pointer button press
  with no button held is `Down`, its release with no other button held is
  `Up`; motion with buttons held is `Move`, without is `HoverMove`.
- **Coordinates and times**: surface-local logical pixels (`wl_fixed` to
  `f32`); times are the compositor's millisecond timestamps as `Duration`
  (tablet and touch the same clock).
- **Key repeat**: on press of a key (until HyperWM's xkb tells which keys
  repeat, every key except modifiers' evdev codes 29, 42, 54, 56, 97, 100,
  125, 126 repeats), a `hypertk_core::Timer` delivers `KeyState::Repeated`
  after `delay`, then every `1/rate`; release, focus loss or another press
  stops it.
- **Cursors**: `wp_cursor_shape_manager_v1` devices for the pointer and for
  each tablet tool; `set_cursor` uses the last enter serial (pointer) or
  proximity-in serial (tool). Without the protocol nothing happens (Xcursor
  themes are batch 2).
- **Dispatch** (`dispatch::Dispatcher`): a translation of
  `ViewGroup.dispatchTouchEvent` over `InputTree`: on `Down` previous
  targets are cancelled and cleared; ancestors are asked `intercept` from the
  root down unless a descendant called `request_disallow_intercept`; if none
  intercepts, the children under the point are tried topmost first, depth
  first (`accepts` + `handle`); the first that handles `Down` becomes the
  target of that pointer id (with its ancestor chain for later
  interception); `PointerDown` may add targets for new pointers; once an
  ancestor intercepts a later event, the old target gets `Cancel` and the
  ancestor receives the rest. `observe` runs first for every event. Hover
  events track the topmost accepting node with enter/exit pairs. Capture
  sends all events of the current pointers to one node.
- **Detectors** are state machines over `MotionEvent`s with explicit time
  (`on_time`, `next_deadline`); the owner arms a `Timer` at the deadline.
  Values follow `ViewConfiguration` (TOUCH_SLOP 8 dp, DOUBLE_TAP_SLOP 100 dp,
  MINIMUM_FLING_VELOCITY 50 dp/s, MAXIMUM_FLING_VELOCITY 8000 dp/s,
  TAP_TIMEOUT 100 ms, DEFAULT_LONG_PRESS_TIMEOUT 400 ms, DOUBLE_TAP_TIMEOUT
  300 ms, DOUBLE_TAP_MIN_TIME 40 ms; check them against
  `aosp-frameworks-base/core/java/android/view/ViewConfiguration.java`).
- **VelocityTracker**: Android's `frameworks/native/libs/input/VelocityTracker.cpp`
  is not in the local AOSP trees, so `velocity.rs` is written from the
  algorithm (LSQ2: weighted least squares of degree 2 over the samples of the
  last 100 ms, at most 20, as the Java documentation and the published
  algorithm describe; impulse: the kinetic-energy estimate), marked "HyperTK,
  no upstream counterpart (Android's VelocityTracker algorithms)".

```rust
// crates/input/src/lib.rs
pub mod config;
pub mod detectors;
pub mod dispatch;
pub mod velocity;

pub use config::ViewConfiguration;
pub use events::{
    Button, Buttons, DeviceClass, DeviceSet, GestureEvent, InputEvent, KeyEvent, KeyState,
    Modifiers, MotionAction, MotionEvent, PointerCoords, Scroll, ScrollSource,
};
pub use seat::{CursorShape, RepeatInfo, Seat, SeatCapabilities};

// crates/input/src/events.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DeviceClass {
    TouchScreen,
    Stylus,
    Eraser,
    Mouse,
    TouchPad,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct DeviceSet(pub u8);

impl DeviceSet {
    pub const NONE: DeviceSet = DeviceSet(0);
    pub const ALL: DeviceSet = DeviceSet(0x1f);
    pub const TOUCH: DeviceSet = DeviceSet(0x07);
    pub const POINTER: DeviceSet = DeviceSet(0x18);
    pub const fn of(class: DeviceClass) -> DeviceSet;
    pub const fn contains(self, class: DeviceClass) -> bool;
}

impl BitOr for DeviceSet {
    type Output = DeviceSet;
    fn bitor(self, rhs: DeviceSet) -> DeviceSet;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Button {
    Primary,
    Secondary,
    Tertiary,
    Back,
    Forward,
    StylusPrimary,
    StylusSecondary,
    Other(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Buttons(pub u32);

impl Buttons {
    pub fn contains(self, button: Button) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Modifiers {
    pub depressed: u32,
    pub latched: u32,
    pub locked: u32,
    pub group: u32,
}

impl Modifiers {
    pub fn shift(self) -> bool;
    pub fn ctrl(self) -> bool;
    pub fn alt(self) -> bool;
    pub fn logo(self) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MotionAction {
    Down,
    PointerDown,
    Move,
    PointerUp,
    Up,
    Cancel,
    HoverEnter,
    HoverMove,
    HoverExit,
    Scroll,
    ButtonPress,
    ButtonRelease,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PointerCoords {
    pub id: i32,
    pub position: Point,
    pub pressure: f32,
    pub size: f32,
    pub tilt: (f32, f32),
    pub rotation: f32,
    pub distance: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScrollSource {
    Wheel,
    Finger,
    Continuous,
    WheelTilt,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scroll {
    pub source: ScrollSource,
    pub delta: Point,
    pub value120: (i32, i32),
    pub stop: bool,
    pub inverted: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct MotionEvent {
    pub action: MotionAction,
    pub action_index: usize,
    pub device: DeviceClass,
    pub time: Duration,
    pub down_time: Duration,
    pub pointers: Vec<PointerCoords>,
    pub buttons: Buttons,
    pub action_button: Option<Button>,
    pub modifiers: Modifiers,
    pub surface: Proxy,
    pub scroll: Option<Scroll>,
    pub serial: u32,
}

impl MotionEvent {
    pub fn position(&self) -> Point;
    pub fn find_pointer(&self, id: i32) -> Option<usize>;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum KeyState {
    Released,
    Pressed,
    Repeated,
}

#[derive(Clone, PartialEq, Debug)]
pub struct KeyEvent {
    pub time: Duration,
    pub keycode: u32,
    pub state: KeyState,
    pub modifiers: Modifiers,
    pub text: Option<String>,
    pub surface: Proxy,
    pub serial: u32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GestureEvent {
    SwipeBegin {
        fingers: u32,
    },
    SwipeUpdate {
        delta: Point,
    },
    SwipeEnd {
        cancelled: bool,
    },
    PinchBegin {
        fingers: u32,
    },
    PinchUpdate {
        delta: Point,
        scale: f32,
        rotation: f32,
    },
    PinchEnd {
        cancelled: bool,
    },
    HoldBegin {
        fingers: u32,
    },
    HoldEnd {
        cancelled: bool,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub enum InputEvent {
    Motion(MotionEvent),
    Key(KeyEvent),
    Modifiers(Modifiers),
    KeyboardEnter {
        surface: Proxy,
        keys: Vec<u32>,
        serial: u32,
    },
    KeyboardLeave {
        surface: Proxy,
    },
    Gesture {
        surface: Proxy,
        time: Duration,
        gesture: GestureEvent,
    },
}

// crates/input/src/seat.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u32)]
pub enum CursorShape {
    Default = 1,
    ContextMenu = 2,
    Help = 3,
    Pointer = 4,
    Progress = 5,
    Wait = 6,
    Cell = 7,
    Crosshair = 8,
    Text = 9,
    VerticalText = 10,
    Alias = 11,
    Copy = 12,
    Move = 13,
    NoDrop = 14,
    NotAllowed = 15,
    Grab = 16,
    Grabbing = 17,
    EResize = 18,
    NResize = 19,
    NeResize = 20,
    NwResize = 21,
    SResize = 22,
    SeResize = 23,
    SwResize = 24,
    WResize = 25,
    EwResize = 26,
    NsResize = 27,
    NeswResize = 28,
    NwseResize = 29,
    ColResize = 30,
    RowResize = 31,
    AllScroll = 32,
    ZoomIn = 33,
    ZoomOut = 34,
    DndAsk = 35,
    AllResize = 36,
}

impl CursorShape {
    pub fn name(self) -> &'static str;
    pub fn from_name(name: &str) -> Option<CursorShape>;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct SeatCapabilities {
    pub pointer: bool,
    pub keyboard: bool,
    pub touch: bool,
    pub tablet: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RepeatInfo {
    pub rate: u32,
    pub delay: Duration,
}

pub struct Seat { /* private */ }

impl Seat {
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        event_loop: &EventLoop,
    ) -> io::Result<Seat>;
    pub fn set_handler(&self, handler: impl FnMut(InputEvent) + 'static);
    pub fn name(&self) -> Option<String>;
    pub fn capabilities(&self) -> SeatCapabilities;
    pub fn repeat_info(&self) -> RepeatInfo;
    pub fn set_cursor(&self, shape: CursorShape);
    pub fn hide_cursor(&self);
    pub fn last_serial(&self) -> u32;
}

// crates/input/src/config.rs
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ViewConfiguration {
    pub touch_slop: f32,
    pub pointer_slop: f32,
    pub paging_touch_slop: f32,
    pub double_tap_slop: f32,
    pub double_tap_touch_slop: f32,
    pub minimum_fling_velocity: f32,
    pub maximum_fling_velocity: f32,
    pub tap_timeout: Duration,
    pub long_press_timeout: Duration,
    pub double_tap_timeout: Duration,
    pub double_tap_min_time: Duration,
}

impl ViewConfiguration {
    pub fn new(px_per_dp: f32) -> ViewConfiguration;
}

// crates/input/src/velocity.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Strategy {
    #[default]
    Lsq2,
    Impulse,
}

#[derive(Clone, Debug)]
pub struct VelocityTracker { /* private */ }

impl VelocityTracker {
    pub fn new(strategy: Strategy) -> VelocityTracker;
    pub fn add_movement(&mut self, event: &MotionEvent);
    pub fn add_point(&mut self, id: i32, time: Duration, x: f32, y: f32);
    pub fn velocity(&self, id: i32, max: f32) -> (f32, f32);
    pub fn clear(&mut self);
}

// crates/input/src/dispatch.rs
pub trait InputTree {
    type Node: Copy + Eq + Hash + std::fmt::Debug;
    fn root(&self) -> Self::Node;
    fn children(&self, node: Self::Node) -> Vec<Self::Node>;
    fn accepts(&self, node: Self::Node, point: Point) -> bool;
    fn intercept(&mut self, node: Self::Node, event: &MotionEvent) -> bool;
    fn handle(&mut self, node: Self::Node, event: &MotionEvent) -> bool;
    fn observe(&mut self, event: &MotionEvent);
}

#[derive(Debug)]
pub struct Dispatcher<N> { /* private */ }

impl<N: Copy + Eq + Hash + std::fmt::Debug> Default for Dispatcher<N> {
    fn default() -> Self;
}

impl<N: Copy + Eq + Hash + std::fmt::Debug> Dispatcher<N> {
    pub fn new() -> Dispatcher<N>;
    pub fn dispatch<T: InputTree<Node = N>>(&mut self, tree: &mut T, event: &MotionEvent) -> bool;
    pub fn request_disallow_intercept(&mut self, node: N, disallow: bool);
    pub fn capture(&mut self, node: N);
    pub fn cancel<T: InputTree<Node = N>>(&mut self, tree: &mut T, template: &MotionEvent);
    pub fn targets(&self, id: i32) -> Vec<N>;
}

// crates/input/src/detectors.rs
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gesture {
    Pressed {
        position: Point,
        device: DeviceClass,
        button: Button,
    },
    Tap {
        position: Point,
        device: DeviceClass,
        button: Button,
        count: u32,
    },
    LongPress {
        position: Point,
        device: DeviceClass,
    },
    Released {
        position: Point,
        cancelled: bool,
    },
    DragStarted {
        start: Point,
        position: Point,
    },
    DragMoved {
        position: Point,
        delta: Point,
        total: Point,
    },
    DragEnded {
        position: Point,
        velocity: Point,
        cancelled: bool,
    },
    PinchStarted {
        center: Point,
    },
    PinchMoved {
        center: Point,
        scale: f32,
        rotation: f32,
    },
    PinchEnded {
        cancelled: bool,
    },
    Hover {
        position: Point,
        hovered: bool,
        device: DeviceClass,
    },
    Wheel {
        pixels: Point,
        value120: (i32, i32),
        device: DeviceClass,
    },
}

pub trait Detector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}

#[derive(Clone, Debug)]
pub struct TapDetector {
    pub config: ViewConfiguration,
    pub devices: DeviceSet,
    pub buttons: Vec<Button>,
    pub double_tap: bool,
    pub long_press: bool,
}

impl TapDetector {
    pub fn new(config: ViewConfiguration) -> TapDetector;
}

impl Detector for TapDetector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum DragAxis {
    #[default]
    Both,
    X,
    Y,
}

#[derive(Clone, Debug)]
pub struct DragDetector {
    pub config: ViewConfiguration,
    pub devices: DeviceSet,
    pub axis: DragAxis,
    pub threshold: Option<f32>,
}

impl DragDetector {
    pub fn new(config: ViewConfiguration) -> DragDetector;
}

impl Detector for DragDetector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}

#[derive(Clone, Debug)]
pub struct PinchDetector {
    pub config: ViewConfiguration,
    pub devices: DeviceSet,
}

impl PinchDetector {
    pub fn new(config: ViewConfiguration) -> PinchDetector;
}

impl Detector for PinchDetector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}

#[derive(Clone, Debug, Default)]
pub struct HoverDetector {
    pub devices: DeviceSet,
}

impl Detector for HoverDetector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}

#[derive(Clone, Debug, Default)]
pub struct WheelDetector {
    pub devices: DeviceSet,
}

impl Detector for WheelDetector {
    fn on_motion(&mut self, event: &MotionEvent, out: &mut Vec<Gesture>) -> bool;
    fn on_time(&mut self, now: Duration, out: &mut Vec<Gesture>);
    fn next_deadline(&self) -> Option<Duration>;
    fn reset(&mut self);
}
```

Tests: dispatch with a synthetic tree (target choice, interception after
slop with `Cancel` to the child, disallow intercept, multi-touch targets,
hover enter/exit, observers), every detector with synthetic events and
times (tap, double tap timing, long press via `on_time`, drag threshold per
device and axis, fling velocity, pinch scale and rotation, wheel versus
touchpad), velocity on synthetic tracks (constant velocity exactly,
acceleration within tolerance), the seat's event assembly against HyperWM's
server core (a test server sending pointer, touch and keyboard events, axis
sources, frames) and in a rig test (`#[ignore]`).

### 10.2 Batch 2: keyboard text and the clipboard

Owner in batch 2: group D (`tk-text`) of `docs/api/hypertk.md`, which may
change `crates/input` additively (batch 1's tests stay green; its public
items keep their signatures). Binding stubs: `src/keys.rs`,
`src/clipboard.rs`, the new fields of `KeyEvent` (`keysym`, `composing`;
`text` is now filled) and the new `Seat` methods (`wl_seat`,
`keyboard_layout`, `compose_locale`). Dependency: `hyperwm-xkb` (HyperWM's
libxkbcommon 1.13.2 port; its functions keep libxkbcommon's names).

- **Keymap**: on `wl_keyboard.keymap` with format `xkb_v1` the fd is read
  with `rustix::io::pread` from offset 0 for the given size (no mmap: the
  crate keeps `#![forbid(unsafe_code)]`), a trailing NUL dropped, and
  compiled with `xkb_keymap_new_from_buffer(ctx,
  XKB_KEYMAP_FORMAT_TEXT_V1, XKB_KEYMAP_COMPILE_NO_FLAGS)` on a context
  created once per seat with `XKB_CONTEXT_NO_DEFAULT_INCLUDES |
  XKB_CONTEXT_NO_ENVIRONMENT_NAMES` (a compositor's keymap is
  self-contained); a new `xkb_state_new` replaces the state. A keymap that
  does not compile is logged (`warn`) and leaves the seat without a keymap
  (events then carry `Keysym::NONE` and no text, as in batch 1). The fd
  stays available through `Seat::keymap` (batch 1).
- **Modifiers**: `wl_keyboard.modifiers` →
  `xkb_state_update_mask(depressed, latched, locked, 0, 0, group)` before
  the `InputEvent::Modifiers` is queued; `KeyEvent::modifiers` stays the
  compositor's masks.
- **Keys**: for a press or a repeat, `keysym =
  xkb_state_key_get_one_sym(state, keycode + 8)`; with a compose state,
  the press is fed (`xkb_compose_state_feed`): `COMPOSING` → `composing`
  true, no text; `COMPOSED` → the compose state's UTF-8 as `text` (unless a
  control character), then `xkb_compose_state_reset`; `CANCELLED` →
  `composing` true, no text, reset; `NOTHING` or `IGNORED` (modifier keys)
  → `text` = `xkb_state_key_get_utf8_string(state, keycode + 8)` unless
  empty or a control character (U+0000–U+001F, U+007F). Repeats carry the
  press's keysym, text and `composing` and are not fed to compose. Releases carry the
  keysym, no text, `composing` false.
- **Repeat**: a pressed key repeats when the keymap says so
  (`xkb_keymap_key_repeats(keymap, keycode + 8)`); without a keymap batch
  1's rule (every key except the modifier evdev codes).
- **Compose**: loaded lazily at the first key press after a keymap was
  compiled: `xkb_compose_table_new_from_locale(ctx2, locale,
  XKB_COMPOSE_COMPILE_NO_FLAGS)` with `ctx2` a context with default flags
  (libxkbcommon's lookup: `XCOMPOSEFILE`, `$XDG_CONFIG_HOME/XCompose`,
  `$HOME/.XCompose`, then the locale's system Compose file) and `locale`
  the first non-empty of `LC_ALL`, `LC_CTYPE`, `LANG` read in `Seat::new`,
  else `"C"` (no `setlocale`); then `xkb_compose_state_new`. A failure is
  logged at `info` and disables composing for the seat's life.
- **Layout name**: `keyboard_layout` is `xkb_keymap_layout_get_name` of
  the effective layout (`xkb_state_serialize_layout(...,
  XKB_STATE_LAYOUT_EFFECTIVE)`).
- **Clipboard**: `src/clipboard.rs`'s module documentation (offers,
  receiving through pipes on the loop, owning selections, text mime
  types, `MAX_TRANSFER`). `wl_data_device_manager` is in `wayland.xml`;
  the primary selection is `primary_selection_unstable_v1` (section 11.2).
  Data-device drag and drop is not part of batch 2.

Implemented form (group D's result, additive to the stubs):

- `Seat::compose_locale` is `None` until the compose table was loaded
  (lazily, at the first key press after a keymap compiled) and after a
  failure. Compositor-side repeats (`wl_keyboard` v10 `repeated`) carry the
  last press's keysym, text and `composing` when it was the same key.
  libxkbcommon's messages go to the `log` crate (target
  `hypertk_input::keys`).
- New public items in `keys.rs`: `Keysym::from_char`
  (`xkb_utf32_to_keysym`); `Keymap` (a compiled keymap: `from_names(layout,
  variant, options)` with the system's XKB data and no `XKB_DEFAULT_*`,
  `from_text`, `to_text`, `to_memfd`, `layout_name`, `modifier_mask`,
  `keycode`, `key_for`, `key_repeats`) and `KeyStroke { keycode, modifiers
  }`, for keymap-producing programs (`hypertk-keyboard`) and tests.
  `Transfer::is_active` and `Transfer: Default`; the crate root also
  re-exports `MAX_TRANSFER` and `TEXT_MIME_TYPES`.
- Clipboard: `set_selection` without the protocol (or without a seat)
  still owns the selection locally and returns false; `receive_text` with
  no text type answers `None` on the next loop iteration; the receive pipe
  is created without `O_NONBLOCK` and only its read end is made
  non-blocking (the write end belongs to the other client). Offers that
  never become a selection (drag-and-drop) are destroyed at the device's
  next `selection` or `leave`.

Tests: `docs/api/hypertk.md` section 6. Every test that compiles a real
keymap is an integration test with `harness = false` whose `main` sets
`XCOMPOSEFILE` (a fixture; an empty file gives an empty table), `HOME` and
`XDG_CONFIG_HOME` (directories under `CARGO_TARGET_TMPDIR`) before any
thread starts, so no test reads the user's home directory; the keymap for
it comes from `xkb_keymap_new_from_names` (`us`) on a context with the
system's XKB data, "skipped" when `/usr/share/X11/xkb` is missing.

## 11. `hypertk-wayland-client` and `hypertk-protocols`

### 11.1 `hypertk-wayland-client`

The runtime of HyperWM's API.md section 9 (`Connection`, `Proxy`,
`EventQueue`, `ProxyBase<W>`, ...), named `hypertk-wayland-client` (HyperWM
depends on it as `hyperwm-wayland-client = { package =
"hypertk-wayland-client", ... }`). It is the client half of libwayland
(MIT) in Rust on HyperWM's wire types (`hyperwm_wayland_server::wire`:
`Interface`, `Message`, `ArgSpec`, `ArgKind`, `RawArgument`, `Fixed`,
`DisplayError`; the server crate's connection module is private, so the
client has its own buffers).

**State after the contract phase: working.** It started from HyperWM's
`client_runtime.rs` (BSD-3-Clause, notice kept, `LICENSES/BSD-3-Clause-HyperWM.txt`)
and already has: `$WAYLAND_SOCKET`/`$WAYLAND_DISPLAY` connection, buffered
output with fd passing (dups, `MAX_FDS_OUT` 28, flush on 4096 bytes),
non-blocking reads, the object map with client and server id ranges and id
reuse after `delete_id`, zombies (destroyed proxies stay mapped until
`delete_id` so their events are decoded and their fds closed), default and
custom queues with the display queue dispatched first, blocking `dispatch`
with optional timeout, `roundtrip` through a wrapper of the display,
`prepare_read`/`read_events`/`cancel_read`, protocol errors with libwayland's
errno mapping, proxy wrappers, `WAYLAND_DEBUG=1|client` traces, and the
scanner surface (`proxy::{ProxyWrapper, ProxyBase, HandlerSlot}`,
`Args::object`/`new_id` returning `Option<Proxy>`). The integration test
`crates/protocols/tests/client_roundtrip.rs` runs the generated bindings
against HyperWM's server core.

**The Wayland client agent** turns it into the line-by-line port of
`src/wayland-client.c` (and the client parts of `src/connection.c`) of
libwayland 1.26.0, in HyperWM's porting idioms (`docs/PORTING.md` of
HyperWM; one Rust file per upstream file, `// PORT:` markers), keeping this
public API: libwayland's ring buffers and `wl_closure` flow, object lookup at
dispatch time as upstream, `wl_display_set_max_buffer_size` semantics, the
multi-reader bookkeeping (single thread, so no condition variable),
`wl_proxy_set_tag`-style tags if needed, and libwayland's own tests where
they apply (`tests/display-test.c`, `queue-test.c`, `proxy-test.c`,
`connection-test.c`: client parts, against HyperWM's server core). Public
additions are allowed when libwayland has the function; removals and changes
are contract issues.

Semantics fixed here:

- `Connection` is `!Send` and cheap to clone; dropping the last clone closes
  the fd. `disconnect` shuts the socket down at once.
- Errors: every call fails with the connection's first fatal error once one
  happened (`EPROTO` after a protocol error, `EPIPE` after a hang-up, the
  errno of a failed write). `flush` returns `WouldBlock` (not fatal) when the
  socket is full.
- `Proxy` equality and hashing are by identity (`Rc::ptr_eq`): the proxy an
  event names is the same handle a generated wrapper holds.
- `Proxy::destroy` on the display proxy is ignored; on a wrapper it only
  marks the wrapper.
- `ProxyBase::new` on a wrapper installs no dispatcher.

```rust
// crates/wayland-client/src/lib.rs
pub mod proxy;

pub use hyperwm_utils::memory::{Sp, Wp};
pub use hyperwm_wayland_server::wire::{
    ArgKind, ArgSpec, DisplayError, Fixed, Interface, Message, RawArgument,
};
pub use wayland_client::{
    Args, Argument, Connection, EventQueue, ProtocolError, Proxy, SERVER_ID_START,
};

pub mod core_interfaces {
    pub use hyperwm_wayland_server::protocol::{
        WL_CALLBACK_INTERFACE, WL_DISPLAY_INTERFACE, WL_REGISTRY_INTERFACE,
    };
}

// crates/wayland-client/src/wayland_client.rs
pub const SERVER_ID_START: u32 = 0xff00_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolError {
    pub code: u32,
    pub interface: Option<&'static Interface>,
    pub id: u32,
    pub message: String,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

#[derive(Clone)]
pub struct Connection(/* private */);

impl Connection {
    pub fn connect(name: Option<&str>) -> io::Result<Connection>;
    pub fn connect_to_fd(fd: OwnedFd) -> io::Result<Connection>;
    pub fn display(&self) -> Proxy;
    pub fn get_fd(&self) -> BorrowedFd<'_>;
    pub fn flush(&self) -> io::Result<usize>;
    pub fn dispatch(&self) -> io::Result<usize>;
    pub fn dispatch_timeout(&self, timeout: Option<Duration>) -> io::Result<usize>;
    pub fn dispatch_pending(&self) -> io::Result<usize>;
    pub fn dispatch_pending_single(&self) -> io::Result<usize>;
    pub fn roundtrip(&self) -> io::Result<usize>;
    pub fn prepare_read(&self) -> io::Result<()>;
    pub fn read_events(&self) -> io::Result<()>;
    pub fn cancel_read(&self);
    pub fn get_error(&self) -> Option<io::Error>;
    pub fn protocol_error(&self) -> Option<ProtocolError>;
    pub fn create_queue(&self, name: Option<&str>) -> EventQueue;
    pub fn default_queue(&self) -> EventQueue;
    pub fn set_max_buffer_size(&self, size: usize);
    pub fn pending_output(&self) -> usize;
    pub fn disconnect(&self);
    pub fn knows_id(&self, id: u32) -> bool;
}

// Dropping the last handle of a connection does what wl_display_disconnect
// does to its state: every proxy loses its queue and dispatcher (and reads
// as destroyed), queued events are dropped and their fds closed.

/// `wl_log_set_handler_client`: where wl_log messages go (`None`: the
/// default, the `log` crate). `Proxy::set_tag`/`tag` are
/// `wl_proxy_set_tag`/`wl_proxy_get_tag` with `Option<&'static str>`.
pub type LogHandler = Arc<dyn Fn(&str) + Send + Sync>;
pub fn log_set_handler_client(handler: Option<LogHandler>);

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

#[derive(Clone)]
pub struct EventQueue(/* private */);

impl EventQueue {
    pub fn name(&self) -> Option<String>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn dispatch_pending(&self) -> io::Result<usize>;
    pub fn dispatch_pending_single(&self) -> io::Result<usize>;
    pub fn dispatch(&self) -> io::Result<usize>;
    pub fn dispatch_timeout(&self, timeout: Option<Duration>) -> io::Result<usize>;
    pub fn roundtrip(&self) -> io::Result<usize>;
    pub fn prepare_read(&self) -> io::Result<()>;
    pub fn connection(&self) -> Option<Connection>;
}

impl PartialEq for EventQueue {
    fn eq(&self, other: &Self) -> bool;
}

impl Eq for EventQueue {}

impl fmt::Debug for EventQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

#[derive(Clone)]
pub struct Proxy(/* private */);

impl Proxy {
    pub fn id(&self) -> u32;
    pub fn version(&self) -> u32;
    pub fn interface(&self) -> &'static Interface;
    pub fn class(&self) -> &'static str;
    pub fn connection(&self) -> Option<Connection>;
    pub fn is_wrapper(&self) -> bool;
    pub fn is_destroyed(&self) -> bool;
    pub fn marshal(
        &self,
        opcode: u16,
        args: Vec<RawArgument>,
        new_interface: Option<&'static Interface>,
        version: u32,
    ) -> Option<Proxy>;
    pub fn marshal_destroy(&self, opcode: u16, args: Vec<RawArgument>);
    pub fn set_dispatcher(&self, f: impl Fn(u16, Args) + 'static);
    pub fn destroy(&self);
    pub fn set_queue(&self, queue: Option<&EventQueue>);
    pub fn queue(&self) -> EventQueue;
    pub fn create_wrapper(&self) -> Proxy;
}

impl PartialEq for Proxy {
    fn eq(&self, other: &Self) -> bool;
}

impl Eq for Proxy {}

impl Hash for Proxy {
    fn hash<H: Hasher>(&self, state: &mut H);
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

pub enum Argument {
    Int(i32),
    Uint(u32),
    Fixed(Fixed),
    Str(Option<String>),
    Object(Option<Proxy>),
    NewId(Option<Proxy>),
    Array(Vec<u8>),
    Fd(OwnedFd),
}

pub struct Args(/* private */);

impl Args {
    pub fn new(args: Vec<Argument>) -> Args;
    pub fn remaining(&self) -> usize;
    pub fn int(&mut self) -> i32;
    pub fn uint(&mut self) -> u32;
    pub fn fixed(&mut self) -> Fixed;
    pub fn string(&mut self) -> Option<String>;
    pub fn object(&mut self) -> Option<Proxy>;
    pub fn new_id(&mut self) -> Option<Proxy>;
    pub fn array(&mut self) -> Vec<u8>;
    pub fn fd(&mut self) -> OwnedFd;
}

// crates/wayland-client/src/proxy.rs
pub type HandlerSlot<F> = Mut<Option<Rc<F>>>;

pub trait ProxyWrapper: Object + Sized + 'static {
    const INTERFACE: &'static Interface;
    fn base(&self) -> &ProxyBase<Self>;
    fn dispatch(&self, opcode: u16, args: Args);
}

pub struct ProxyBase<W: ProxyWrapper> { /* private */ }

impl<W: ProxyWrapper> ProxyBase<W> {
    pub fn new(this: &Wp<W>, proxy: Proxy) -> Self;
    pub fn send(&self, opcode: u16, args: Vec<RawArgument>);
    pub fn send_destructor(&self, opcode: u16, args: Vec<RawArgument>);
    pub fn send_new(
        &self,
        opcode: u16,
        args: Vec<RawArgument>,
        new_interface: Option<&'static Interface>,
        version: Option<u32>,
    ) -> Option<Proxy>;
    pub fn destroy_proxy(&self);
    pub fn is_destroyed(&self) -> bool;
    pub fn proxy(&self) -> Option<Proxy>;
    pub fn version(&self) -> u32;
    pub fn set_data<T: 'static>(&self, data: T);
    pub fn data<T: Clone + 'static>(&self) -> Option<T>;
}
```

### 11.2 `hypertk-protocols`

Complete. `build.rs` runs `hyperwm-scanner` once (`Side::Client`,
`runtime_path("::hypertk_wayland_client")`, `inner_allow(false)`) over the
vendored XMLs in `crates/protocols/protocols/` (copyright blocks intact),
writing `<OUT_DIR>/<module>.rs`; `src/lib.rs` includes each as a module with
`#[allow(clippy::too_many_arguments, clippy::type_complexity,
clippy::module_inception, dead_code, missing_docs)]`. Generated types are
always written with their module (`wayland::CcWlSurface`,
`wlr_layer_shell_unstable_v1::CcZwlrLayerSurfaceV1`); the generated code
uses `::hyperwm_utils::memory::{Sp, Object, make_shared_cyclic}`, so users
hold wrappers as `Sp<...>` (re-exported as `hypertk_wayland_client::Sp`).

| module | file | source |
|---|---|---|
| `wayland` | `wayland.xml` | libwayland 1.26.0 `protocol/` |
| `xdg_shell` | `xdg-shell.xml` | wayland-protocols `stable/xdg-shell/` |
| `viewporter` | `viewporter.xml` | wayland-protocols `stable/viewporter/` |
| `fractional_scale_v1` | `fractional-scale-v1.xml` | wayland-protocols `staging/fractional-scale/` |
| `linux_dmabuf_v1` | `linux-dmabuf-v1.xml` | wayland-protocols `stable/linux-dmabuf/` |
| `linux_drm_syncobj_v1` | `linux-drm-syncobj-v1.xml` | wayland-protocols `staging/linux-drm-syncobj/` |
| `presentation_time` | `presentation-time.xml` | wayland-protocols `stable/presentation-time/` |
| `fifo_v1` | `fifo-v1.xml` | wayland-protocols `staging/fifo/` |
| `commit_timing_v1` | `commit-timing-v1.xml` | wayland-protocols `staging/commit-timing/` |
| `tablet_v2` | `tablet-v2.xml` | wayland-protocols `stable/tablet/` (interfaces keep their `zwp_` names) |
| `cursor_shape_v1` | `cursor-shape-v1.xml` | wayland-protocols `staging/cursor-shape/` |
| `pointer_gestures_unstable_v1` | `pointer-gestures-unstable-v1.xml` | wayland-protocols `unstable/pointer-gestures/` |
| `color_management_v1` | `color-management-v1.xml` | wayland-protocols `staging/color-management/` |
| `single_pixel_buffer_v1` | `single-pixel-buffer-v1.xml` | wayland-protocols `staging/single-pixel-buffer/` |
| `xdg_output_unstable_v1` | `xdg-output-unstable-v1.xml` | wayland-protocols `unstable/xdg-output/` |
| `wlr_layer_shell_unstable_v1` | `wlr-layer-shell-unstable-v1.xml` | wlr-protocols, as vendored by Hyprland 0.57.2 (layer shell v5) |
| `wlr_virtual_pointer_unstable_v1` | `wlr-virtual-pointer-unstable-v1.xml` | wlr-protocols, as vendored by Hyprland 0.57.2 (MIT; the rig's pointer helper, `hypertk-demo`'s `hypertk-pointer`) |
| `ext_session_lock_v1` | `ext-session-lock-v1.xml` | wayland-protocols `staging/ext-session-lock/` (batch 2: `LockWindow`) |
| `xdg_activation_v1` | `xdg-activation-v1.xml` | wayland-protocols `staging/xdg-activation/` (batch 2: activation tokens) |
| `primary_selection_unstable_v1` | `primary-selection-unstable-v1.xml` | wayland-protocols `unstable/primary-selection/` (batch 2: the primary selection) |
| `text_input_unstable_v3` | `text-input-unstable-v3.xml` | wayland-protocols `unstable/text-input/` (HPND-sell-variant; input methods in text fields, batch 6) |
| `virtual_keyboard_unstable_v1` | `virtual-keyboard-unstable-v1.xml` | as vendored by Hyprland 0.57.2 (MIT; a rig keyboard helper) |

Batch 2 (the toolkit architect) added the last five rows; they are
generated in the same run, appended to `PROTOCOLS` in `build.rs` after the
batch-1 files (dependency order: each refers only to `wayland.xml`), and
`client_roundtrip` stays green.

wayland-protocols is at 1.47 (+24 commits). Later batches add the remaining
XMLs of ARCHITECTURE.md section 5 to `PROTOCOLS` in `build.rs` and to
`src/lib.rs`; the order in `build.rs` is dependency order.

`globals::GlobalList` (hand-written) creates the registry on the default
queue, round-trips once, keeps the announced globals up to date while the
default queue is dispatched, and binds with version negotiation: the highest
version within the asked range that both the compositor offers and the
generated interface table knows.

```rust
// binding and wrapping
let globals = GlobalList::new(&conn)?;
let compositor = wayland::CcWlCompositor::new(globals.bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)?);
let surface = wayland::CcWlSurface::new(compositor.send_create_surface().expect("alive"));
surface.set_preferred_buffer_scale(|_, factor| { /* ... */ });
```

```rust
// crates/protocols/src/globals.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalInfo {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    Missing(&'static str),
    Version {
        interface: &'static str,
        offered: u32,
        minimum: u32,
    },
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for BindError {}

pub struct GlobalList { /* private */ }

impl GlobalList {
    pub fn new(conn: &Connection) -> io::Result<GlobalList>;
    pub fn registry(&self) -> &Sp<wayland::CcWlRegistry>;
    pub fn list(&self) -> Vec<GlobalInfo>;
    pub fn find(&self, interface: &str) -> Option<GlobalInfo>;
    pub fn find_all(&self, interface: &str) -> Vec<GlobalInfo>;
    pub fn bind(
        &self,
        interface: &'static Interface,
        versions: RangeInclusive<u32>,
    ) -> Result<Proxy, BindError>;
    pub fn bind_global(
        &self,
        info: &GlobalInfo,
        interface: &'static Interface,
        versions: RangeInclusive<u32>,
    ) -> Result<Proxy, BindError>;
    pub fn set_on_added(&self, f: impl Fn(&GlobalInfo) + 'static);
    pub fn set_on_removed(&self, f: impl Fn(&GlobalInfo) + 'static);
}
```

## 12. `hypertk-gvariant`

GVariant written from the specification (GLib is LGPL: ideas only).

- **Types**: the full type grammar (`b y n q i u x t h d s o g v`, `m`, `a`,
  tuples, dict entries `{kv}` with a basic key, and the indefinite `* ? r`
  for matching). `VariantType::new` validates.
- **Serialised form**: alignment and fixed sizes per the specification;
  framing offsets sized by the container's total size (1, 2, 4 or 8 bytes);
  maybe of fixed-size element (content or empty) and of variable-size element
  (content + a zero byte); variant (content, zero byte, type string); arrays
  and tuples with offset tables; both byte orders. `to_bytes` writes the
  normal form; `from_bytes` reads any input without panicking and returns the
  type's default for malformed parts as the specification's "trusted vs
  untrusted" rules say (wrong-sized fixed values, out-of-range offsets,
  non-terminated strings, invalid UTF-8, bad object paths or signatures).
- **Text form**: `print` as `g_variant_print` (strings in single quotes with
  escapes, `true`/`false`, integers with type keywords when `annotate` and
  ambiguous: `uint32 7`, `int64 3`, `byte 0x11`, doubles always with a dot,
  `@as []` for typed empty containers, `<...>` for variants, `just`/`nothing`
  for maybes where needed, `b'...'` bytestrings for `ay` when printable,
  dictionaries `{'a': <1>}`); `parse` accepts what `print` writes and GLib's
  common forms (numbers inferred as `i` then `d` without a type, `true`,
  `nothing`, `[]` with a type hint or annotation, nested containers).

```rust
// crates/gvariant/src/lib.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ByteOrder {
    Little,
    Big,
}

impl ByteOrder {
    pub const NATIVE: ByteOrder = if cfg!(target_endian = "little") {
        ByteOrder::Little
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Error {
    pub message: String,
    pub position: std::ops::Range<usize>,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct VariantType(/* private */);

impl VariantType {
    pub fn new(text: &str) -> Result<VariantType, Error>;
    pub fn as_str(&self) -> &str;
    pub fn is_definite(&self) -> bool;
    pub fn is_basic(&self) -> bool;
    pub fn element(&self) -> Option<VariantType>;
    pub fn items(&self) -> Option<Vec<VariantType>>;
    pub fn fixed_size(&self) -> Option<usize>;
    pub fn alignment(&self) -> usize;
    pub fn matches(&self, other: &VariantType) -> bool;
}

impl fmt::Display for VariantType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

#[derive(Clone, PartialEq, Debug)]
pub enum Variant {
    Boolean(bool),
    Byte(u8),
    Int16(i16),
    Uint16(u16),
    Int32(i32),
    Uint32(u32),
    Int64(i64),
    Uint64(u64),
    Handle(i32),
    Double(f64),
    String(String),
    ObjectPath(String),
    Signature(String),
    Variant(Box<Variant>),
    Maybe(VariantType, Option<Box<Variant>>),
    Array(VariantType, Vec<Variant>),
    Tuple(Vec<Variant>),
    DictEntry(Box<Variant>, Box<Variant>),
}

impl Variant {
    pub fn variant_type(&self) -> VariantType;
    pub fn from_bytes(ty: &VariantType, data: &[u8], order: ByteOrder) -> Variant;
    pub fn to_bytes(&self, order: ByteOrder) -> Vec<u8>;
    pub fn is_normal_form(ty: &VariantType, data: &[u8], order: ByteOrder) -> bool;
    pub fn default_for(ty: &VariantType) -> Variant;
    pub fn parse(text: &str, ty: Option<&VariantType>) -> Result<Variant, Error>;
    pub fn print(&self, annotate: bool) -> String;
    pub fn string_array<S: AsRef<str>>(items: &[S]) -> Variant;
    pub fn as_bool(&self) -> Option<bool>;
    pub fn as_i64(&self) -> Option<i64>;
    pub fn as_u64(&self) -> Option<u64>;
    pub fn as_f64(&self) -> Option<f64>;
    pub fn as_str(&self) -> Option<&str>;
    pub fn as_strv(&self) -> Option<Vec<&str>>;
    pub fn as_variant(&self) -> Option<&Variant>;
    pub fn lookup(&self, key: &str) -> Option<&Variant>;
    pub fn get<T: FromVariant>(&self) -> Option<T>;
}

impl fmt::Display for Variant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

pub trait ToVariant {
    fn static_type() -> VariantType
    where
        Self: Sized;
    fn to_variant(&self) -> Variant;
}

pub trait FromVariant: Sized {
    fn from_variant(variant: &Variant) -> Option<Self>;
}

// impl ToVariant + FromVariant for each of: bool, u8, i16, u16, i32, u32, i64, u64, f64, String

impl ToVariant for &str {
    fn static_type() -> VariantType;
    fn to_variant(&self) -> Variant;
}

impl<T: ToVariant> ToVariant for Vec<T> {
    fn static_type() -> VariantType;
    fn to_variant(&self) -> Variant;
}

impl<T: FromVariant> FromVariant for Vec<T> {
    fn from_variant(variant: &Variant) -> Option<Self>;
}

impl<T: ToVariant> ToVariant for Option<T> {
    fn static_type() -> VariantType;
    fn to_variant(&self) -> Variant;
}

impl<T: FromVariant> FromVariant for Option<T> {
    fn from_variant(variant: &Variant) -> Option<Self>;
}

impl<V: ToVariant> ToVariant for BTreeMap<String, V> {
    fn static_type() -> VariantType;
    fn to_variant(&self) -> Variant;
}

impl<V: FromVariant> FromVariant for BTreeMap<String, V> {
    fn from_variant(variant: &Variant) -> Option<Self>;
}

impl ToVariant for Variant {
    fn static_type() -> VariantType;
    fn to_variant(&self) -> Variant;
}

impl FromVariant for Variant {
    fn from_variant(variant: &Variant) -> Option<Self>;
}
```

Tests: every basic type and container round trip in both byte orders,
the specification's worked examples (byte-exact), malformed inputs (no
panic, defaults), text form round trips, and, when `gsettings`/`dconf`
from GLib are installed, byte-exact comparison with values GLib writes is
done in `hypertk-dconf`'s compatibility tests.

## 13. `hypertk-gvdb`

The GVDB file format, written from its description.

- **Header** (24 bytes): signature `GVariant` (bytes `47 56 61 72 69 61 6e
  74`), version 0, options 0, root pointer (start, end). The structure
  (header fields, hash tables, items, lists) is little endian in every
  file. The two signature words are native integers of the writing machine:
  when they appear byte-swapped (`raVGtnai`), the file is "byteswapped" and
  its *values* are in the other byte order (GLib's `dconf` and `gsettings`
  read files this way; a fully swapped structure is refused by them).
  `byteswap` in `to_bytes`/`write_file` means the same: the caller
  serialises the values in the other byte order.
- **Hash table**: bloom header (n_bloom_words, shift), n_buckets, bloom
  words, bucket starts, items (hash value, parent, key start, key size,
  type `v`/`H`/`L`, value pointer). The hash is djb2 over the key's bytes
  taken as signed: `h = h.wrapping_mul(33).wrapping_add(byte as i8 as u32)`
  starting at 5381; keys are stored relative to their parent's key.
- **Reader**: lookups follow bloom → bucket → chain with full-key comparison
  through the parent chain; every pointer is range-checked; a malformed file
  reads as missing keys, never panics.
- **Writer**: a deterministic layout: keys sorted, one bucket per item (at
  least one), no bloom words (`n_bloom_words = 0`, which readers treat as
  "may contain"), values aligned to 8; readers never depend on the layout.
  If GLib's `dconf` tool refuses such files in the compatibility test, size
  the bloom filter as needed and report it. `write_file` is atomic
  (temporary file in the same directory, `fsync`, `rename`).

```rust
// crates/gvdb/src/lib.rs
pub struct GvdbFile { /* private */ }

impl GvdbFile {
    pub fn open(path: &Path) -> io::Result<GvdbFile>;
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<GvdbFile>;
    pub fn byteswapped(&self) -> bool;
    pub fn root(&self) -> Table<'_>;
    pub fn bytes(&self) -> &[u8];
}

#[derive(Clone, Copy)]
pub struct Table<'a> { /* private */ }

impl<'a> Table<'a> {
    pub fn names(&self) -> Vec<String>;
    pub fn list(&self, key: &str) -> Option<Vec<String>>;
    pub fn has(&self, key: &str) -> bool;
    pub fn value(&self, key: &str) -> Option<ValueRef<'a>>;
    pub fn table(&self, key: &str) -> Option<Table<'a>>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ValueRef<'a> {
    pub data: &'a [u8],
    pub byteswapped: bool,
}

impl<'a> ValueRef<'a> {
    pub fn split_variant(&self) -> Option<(&'a str, &'a [u8])>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Item {
    Value(Vec<u8>),
    Table(TableBuilder),
    Directory,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TableBuilder { /* private */ }

impl TableBuilder {
    pub fn new() -> TableBuilder;
    pub fn insert(&mut self, key: &str, item: Item, parent: Option<&str>);
    pub fn insert_path(&mut self, key: &str, value: Vec<u8>);
    pub fn contains(&self, key: &str) -> bool;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}

pub fn to_bytes(root: &TableBuilder, byteswap: bool) -> Vec<u8>;

pub fn write_file(path: &Path, root: &TableBuilder, byteswap: bool) -> io::Result<()>;
```

Tests: round trips (values, nested tables, directories with parents),
byteswapped files, lookups of missing keys, malformed headers and pointers;
compatibility (in `hypertk-dconf`'s tests): GLib's `dconf` tool reads our
databases, our reader reads databases GLib's `dconf compile` writes.

## 14. `hypertk-dconf`

dconf and GSettings, compatible with GLib's tools, written from the formats
and the D-Bus protocol (dconf and GLib are LGPL: ideas only).

- **Paths and profiles**: `DconfPaths` from the environment; `Profile::load`
  as dconf: `$DCONF_PROFILE` (name or absolute path), else the profile file
  `user` in `<sysconf>/dconf/profile/`, then `<data_dir>/dconf/profile/`,
  else `user-db:user`.
- **Engine**: one `GvdbFile` per database (missing files read as empty);
  system databases' `.locks` table lists locked keys; `read` walks the stack
  top-down, skipping the databases above a lock; `refresh` checks each
  database's invalidation flag (`<runtime>/dconf/<name>`: a one-byte file
  the writer sets to non-zero and replaces when the database changes) and
  re-maps changed databases.
- **Client**: the worker thread owns a zbus blocking connection
  (`zbus::blocking::Connection::session()` or `connection::Builder::address`
  for `Bus::Address`), adds the match rule for `Notify` on
  `/ca/desrt/dconf/Writer/<user-db>`. The worker is two threads sharing
  that connection (zbus's blocking connection is `Send + Sync`): a receiver
  iterating the `Notify` signals (`zbus::blocking::MessageIterator`) and a
  writer serving the owner's request channel (`std::sync::mpsc`); dropping
  the client closes the channel and the connection, and joins both. Writes
  call
  `ca.desrt.dconf.Writer.Change(ay)` (activating the service if needed) and
  return the tag. Results and notifications go back through a queue and the
  eventfd. Own writes are applied to a local overlay at once and dropped
  when the `Notify` with their tag arrives (or the call failed:
  `take_error`).
- **Service**: owns `ca.desrt.dconf` (replacing existing: no; fail when
  owned), serves `/ca/desrt/dconf/Writer/<name>` with `Init` and `Change`,
  emits `Notify(prefix, paths, tag)` from the object, tags are
  `<bus unique name>:<counter>` (clients only compare them); writes the
  database with
  `hypertk_gvdb::TableBuilder::insert_path` + `write_file` (values
  serialised as `v` in native byte order), then marks the old flag file
  (write 1) and replaces it with a fresh zeroed one.
- **Schemas**: `parse_schema_xml` (keys with `type` or `enum`/`flags`,
  defaults in GVariant text form, `<range>`, `<choices>`, `<aliases>`,
  `<summary>`, `<description>`, `<child>`, `<override>` inside extending
  schemas, `l10n` ignored except recorded), `compile` to the
  `gschemas.compiled` layout GLib reads: a GVDB root table mapping each schema
  id to a table whose keys are the key names with values
  `(<type string>, default, options...)` as `glib-compile-schemas` stores
  them (study the format from `glib-compile-schemas` *output* — run the
  installed tool on fixtures and read its files with our gvdb reader — and
  from GLib's documentation; never from GLib's source), plus `.path`,
  `.gettext-domain`, `.extends`, `.list-of` and child entries.
  `CompiledSchemas` reads both ours and GLib's files.
- **Settings**: GSettings semantics on a `Client` (user value valid for the
  key → it, else the default; ranges and choices enforced on `set`).
- **Migration**: `migrate` maps old settings through a caller-supplied
  function in one change set guarded by a marker key; the mapping table is
  hyper-shell's (later). `MigrationSources::locate` knows the QML shell's
  locations: `$HYPER_SHELL_CONFIG_DIR/settings.json`, else
  `$XDG_CONFIG_HOME/hyperde/hyper-shell/settings.json`, else
  `$XDG_CONFIG_HOME/hyper-shell/settings.json`; HyperDE's directory
  `$XDG_CONFIG_HOME/hyperde`.

```rust
// crates/dconf/src/lib.rs
pub mod changeset;
pub mod client;
pub mod engine;
pub mod migrate;
pub mod paths;
pub mod profile;
pub mod schema;
pub mod service;
pub mod settings;

pub use changeset::Changeset;
pub use client::{Bus, Change, Client, ClientOptions};
pub use engine::{Engine, is_dir, is_key, is_path};
pub use hypertk_gvariant::{Variant, VariantType};
pub use paths::DconfPaths;
pub use profile::{DbSource, Profile};
pub use schema::{CompiledSchemas, Schema, SchemaError, SchemaKey, SchemaSource};
pub use settings::{Settings, SettingsError};

pub const WRITER_BUS_NAME: &str = "ca.desrt.dconf";
pub const WRITER_INTERFACE: &str = "ca.desrt.dconf.Writer";
pub const WRITER_PATH_PREFIX: &str = "/ca/desrt/dconf/Writer/";

// crates/dconf/src/paths.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DconfPaths {
    pub config_home: PathBuf,
    pub runtime_dir: PathBuf,
    pub sysconf_dir: PathBuf,
    pub data_dirs: Vec<PathBuf>,
}

impl DconfPaths {
    pub fn from_env() -> io::Result<DconfPaths>;
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> io::Result<DconfPaths>;
    pub fn user_db(&self, name: &str) -> PathBuf;
    pub fn system_db(&self, name: &str) -> PathBuf;
    pub fn shm_flag(&self, name: &str) -> PathBuf;
}

// crates/dconf/src/profile.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbSource {
    User(String),
    Service(String),
    System(String),
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub sources: Vec<DbSource>,
}

impl Profile {
    pub fn parse(text: &str) -> Profile;
    pub fn default_profile() -> Profile;
    pub fn load(paths: &DconfPaths, dconf_profile: Option<&OsStr>) -> io::Result<Profile>;
    pub fn user_db(&self) -> Option<&str>;
}

// crates/dconf/src/engine.rs
pub fn is_key(s: &str) -> bool;

pub fn is_dir(s: &str) -> bool;

pub fn is_path(s: &str) -> bool;

pub struct Engine { /* private */ }

impl Engine {
    pub fn new(profile: Profile, paths: DconfPaths) -> io::Result<Engine>;
    pub fn profile(&self) -> &Profile;
    pub fn read(&self, key: &str) -> Option<Variant>;
    pub fn read_user(&self, key: &str) -> Option<Variant>;
    pub fn read_default(&self, key: &str) -> Option<Variant>;
    pub fn list(&self, dir: &str) -> Vec<String>;
    pub fn is_writable(&self, key: &str) -> bool;
    pub fn list_locks(&self, dir: &str) -> Vec<String>;
    pub fn refresh(&mut self) -> bool;
}

// crates/dconf/src/changeset.rs
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Changeset { /* private */ }

impl Changeset {
    pub fn new() -> Changeset;
    pub fn set(&mut self, key: &str, value: Variant);
    pub fn reset(&mut self, path: &str);
    pub fn entries(&self) -> &BTreeMap<String, Option<Variant>>;
    pub fn is_empty(&self) -> bool;
    pub fn serialize(&self) -> Vec<u8>;
    pub fn deserialize(bytes: &[u8]) -> Option<Changeset>;
    pub fn describe(&self) -> (String, Vec<String>);
    pub fn apply(&self, database: &mut BTreeMap<String, Variant>);
}

// crates/dconf/src/client.rs
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Bus {
    #[default]
    Session,
    Address(String),
}

#[derive(Clone, Debug, Default)]
pub struct ClientOptions {
    pub profile: Option<Profile>,
    pub paths: Option<DconfPaths>,
    pub bus: Bus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub prefix: String,
    pub paths: Vec<String>,
    pub tag: String,
    pub own: bool,
}

impl Change {
    pub fn full_paths(&self) -> Vec<String>;
}

pub struct Client { /* private */ }

impl Client {
    pub fn new(options: ClientOptions) -> io::Result<Client>;
    pub fn read(&self, key: &str) -> Option<Variant>;
    pub fn read_default(&self, key: &str) -> Option<Variant>;
    pub fn list(&self, dir: &str) -> Vec<String>;
    pub fn is_writable(&self, key: &str) -> bool;
    pub fn write(&self, key: &str, value: Option<Variant>) -> io::Result<()>;
    pub fn change(&self, changeset: Changeset) -> io::Result<()>;
    pub fn sync(&self) -> io::Result<()>;
    pub fn watch(&self, path: &str);
    pub fn unwatch(&self, path: &str);
    pub fn fd(&self) -> BorrowedFd<'_>;
    pub fn dispatch(&self) -> Vec<Change>;
    pub fn take_error(&self) -> Option<String>;
}

// crates/dconf/src/service.rs
#[derive(Clone, Debug)]
pub struct ServiceOptions {
    pub paths: DconfPaths,
    pub bus: Bus,
}

pub fn run(options: ServiceOptions, stop: Option<Arc<AtomicBool>>) -> io::Result<()>;

// crates/dconf/src/schema.rs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    pub file: String,
    pub message: String,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for SchemaError {}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaKey {
    pub name: String,
    pub value_type: VariantType,
    pub default: Variant,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub range: Option<(Variant, Variant)>,
    pub choices: Vec<String>,
    pub aliases: Vec<(String, String)>,
    pub enum_id: Option<String>,
    pub flags_id: Option<String>,
    /// The (nick, value) pairs of an enum or flags key (for `get_enum`).
    pub enum_values: Vec<(String, i32)>,
    /// `l10n`: the category (`'m'` messages, `'t'` time) and the
    /// untranslated text (with its `context`), for the compiled `l` option
    /// and `.gettext-domain`.
    pub l10n: Option<(char, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDef {
    pub id: String,
    pub values: Vec<(String, i32)>,
    pub flags: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaDef {
    pub id: String,
    pub path: Option<String>,
    pub gettext_domain: Option<String>,
    pub extends: Option<String>,
    pub list_of: Option<String>,
    pub keys: Vec<SchemaKey>,
    pub children: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SchemaFile {
    pub schemas: Vec<SchemaDef>,
    pub enums: Vec<EnumDef>,
}

pub fn parse_schema_xml(text: &str, file_name: &str) -> Result<SchemaFile, SchemaError>;

pub fn apply_override(
    files: &mut [SchemaFile],
    text: &str,
    file_name: &str,
) -> Result<(), SchemaError>;

pub fn compile(files: &[SchemaFile]) -> Result<Vec<u8>, SchemaError>;

pub fn compile_dir(dir: &Path) -> Result<Vec<u8>, SchemaError>;

#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    pub id: String,
    pub path: Option<String>,
    pub gettext_domain: Option<String>,
    pub keys: Vec<SchemaKey>,
    pub children: Vec<(String, String)>,
}

impl Schema {
    pub fn key(&self, name: &str) -> Option<&SchemaKey>;
}

pub struct CompiledSchemas { /* private */ }

impl CompiledSchemas {
    pub fn open(path: &Path) -> io::Result<CompiledSchemas>;
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<CompiledSchemas>;
    pub fn list(&self) -> Vec<String>;
    pub fn schema(&self, id: &str) -> Option<Schema>;
}

pub struct SchemaSource { /* private */ }

impl SchemaSource {
    pub fn from_env() -> SchemaSource;
    pub fn from_dirs(dirs: Vec<PathBuf>) -> SchemaSource;
    pub fn lookup(&self, id: &str) -> Option<Schema>;
    pub fn list(&self) -> Vec<String>;
}

// crates/dconf/src/settings.rs
#[derive(Debug)]
pub enum SettingsError {
    NoKey(String),
    Invalid(String),
    NotWritable(String),
    Path(String),
    Io(io::Error),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for SettingsError {}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> SettingsError;
}

pub struct Settings { /* private */ }

impl Settings {
    pub fn new(
        client: Rc<Client>,
        schema: Schema,
        path: Option<&str>,
    ) -> Result<Settings, SettingsError>;
    pub fn schema(&self) -> &Schema;
    pub fn path(&self) -> &str;
    pub fn get(&self, key: &str) -> Result<Variant, SettingsError>;
    pub fn default_value(&self, key: &str) -> Result<Variant, SettingsError>;
    pub fn user_value(&self, key: &str) -> Result<Option<Variant>, SettingsError>;
    pub fn set(&self, key: &str, value: Variant) -> Result<(), SettingsError>;
    pub fn reset(&self, key: &str) -> Result<(), SettingsError>;
    pub fn is_writable(&self, key: &str) -> bool;
    pub fn range_check(&self, key: &str, value: &Variant) -> bool;
    pub fn get_bool(&self, key: &str) -> Result<bool, SettingsError>;
    pub fn get_i32(&self, key: &str) -> Result<i32, SettingsError>;
    pub fn get_u32(&self, key: &str) -> Result<u32, SettingsError>;
    pub fn get_f64(&self, key: &str) -> Result<f64, SettingsError>;
    pub fn get_string(&self, key: &str) -> Result<String, SettingsError>;
    pub fn get_strv(&self, key: &str) -> Result<Vec<String>, SettingsError>;
    pub fn get_enum(&self, key: &str) -> Result<i32, SettingsError>;
    pub fn key_for_path<'a>(&self, path: &'a str) -> Option<&'a str>;
}

// crates/dconf/src/migrate.rs
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigrationSources {
    pub settings_json: Option<PathBuf>,
    pub hyperde_dir: Option<PathBuf>,
}

impl MigrationSources {
    pub fn locate(config_home: &Path, hyper_shell_config_dir: Option<&Path>) -> MigrationSources;
}

#[derive(Clone, Debug, PartialEq)]
pub enum OldSetting<'a> {
    Json {
        path: &'a str,
        value: &'a serde_json::Value,
    },
    File {
        path: &'a Path,
        content: &'a [u8],
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MigrationReport {
    pub already_done: bool,
    pub written: Vec<String>,
    pub skipped: Vec<String>,
}

pub fn migrate(
    client: &Client,
    sources: &MigrationSources,
    marker_key: &str,
    map: &dyn Fn(&OldSetting<'_>) -> Vec<(String, Variant)>,
) -> io::Result<MigrationReport>;
```

Tests: profile parsing and lookup; engine over databases written by our
gvdb (stack order, locks, listing, refresh on the flag); change set
serialisation (byte-exact against GLib's `a{smv}` form computed by hand and,
when installed, against what `dconf` sends: read a database GLib's `dconf
write` produced in a private environment); the client and service in a
private environment (`ShortTempDir`-style runtime directory, private
`dbus-daemon`, `XDG_CONFIG_HOME` under `CARGO_TARGET_TMPDIR`, service started
from the test binary's sibling `hypertk-dconf-service` via
`env!("CARGO_BIN_EXE_hypertk-dconf-service")`), including GLib's `dconf
read`/`dconf write`/`gsettings get` against our service and files when they
are installed (skipped otherwise); schema compilation compared with
`glib-compile-schemas` output by reading both with `CompiledSchemas` (and
`gsettings --schemadir` reading ours); migration with a fixture
`settings.json`.

## 15. `hypertk` and `hypertk-demo`

**Batch 2**: the toolkit API (reactive props, items, elements, handlers,
focus, views, windows, screens, IPC, activation, the text field) and the
ownership of the crate's files by four groups are fixed in
`docs/api/hypertk.md`, which is binding together with the stubs in
`crates/hypertk/src/`. What 15.1 fixes for `App` and `LayerWindow` stays
(same public API), with these batch-2 changes: the code moved to `app.rs`
and `layer_window.rs` (re-exported at the crate root as before);
`AppOptions` gained `icon_theme` and `disable_accessibility` (construct it
with `..AppOptions::default()`); `Error` gained `Settings`; `LayerWindow`
derefs to the common `Window` and has `props()`, `window()`,
`namespace()`, `output_name()`; the crate re-exports `hypertk_a11y`,
`hypertk_anim`, `hypertk_gvariant` and `hypertk_image` as `a11y`, `anim`,
`gvariant`, `image`. Batch 2's integration program, `hypertk-gallery`, and
its rig tests are in 15.2.

### 15.1 `hypertk` (batch 1: `App` and `LayerWindow` only)

- **App::new**: `EventLoop::new()` first; `Connection::connect`;
  `GlobalList::new`; register `WaylandSource` with the loop; `PresentContext`;
  `hypertk_vk::Context::new(&present.vulkan_options())` with
  `application_name = app_id`, `pipeline_cache_path =
  $XDG_CACHE_HOME/hypertk/pipeline-cache.bin`, `allow_software = true`;
  `Renderer::new`; `FontDb::load_system_fonts`; `Seat::new`. `run` saves the
  pipeline cache on exit.
- **WaylandSource**: `prepare`: `loop { match conn.prepare_read() { Ok(()) =>
  break, Err(_) => conn.dispatch_pending() } }`, then `conn.flush()` (on
  `WouldBlock`, `interest()` answers `READABLE | WRITABLE` until a later
  flush succeeds, then `READABLE` again), return `false`; `dispatch(readiness)`:
  `read_events()` when readable (or hang-up/error, so the error surfaces),
  else `cancel_read()`; then `dispatch_pending()`; a fatal connection error
  logs and quits the loop with exit code 1.
- **LayerWindow**: binds `zwlr_layer_shell_v1` (v4+, v5 for
  `set_exclusive_edge`), creates `wl_surface` through the present context
  and the layer surface (`output` by name through `wl_output` v4 names or
  `zxdg_output_manager_v1`), commits without a buffer, and on every
  `configure`: `ack_configure`, `PresentSurface::set_logical_size`, the
  configure handler, then a frame. **Frame**: when a frame is requested and
  the previous frame callback arrived: `on_frame` handlers; take the scene's
  damage; `acquire` (none free: wait for the release handler); the damage to
  repaint is the union of this frame's damage and the damage of the `age − 1`
  previous frames (a ring of the last `buffer_count` damage regions; age 0 →
  everything); `Renderer::render` with `RenderTarget { image: &frame.image,
  old_layout, final_layout, foreign, scale, damage, clear:
  Some(TRANSPARENT), wait: frame.acquire_wait, signal: [frame.render_done] }`;
  `present(frame, damage in buffer pixels)` with `request_frame` while
  `request_frame()` was called during the frame (animation) or damage
  remains. Scale changes damage everything. Input: the seat's handler
  routes each event to the window whose surface it names.

```rust
// crates/hypertk/src/lib.rs
pub use hypertk_core as core;
pub use hypertk_dconf as dconf;
pub use hypertk_input as input;
pub use hypertk_present as present;
pub use hypertk_protocols as protocols;
pub use hypertk_render as render;
pub use hypertk_scene as scene;
pub use hypertk_shaders as shaders;
pub use hypertk_text as text;
pub use hypertk_vk as vk;
pub use hypertk_wayland_client as wayland_client;

pub const VERSION: &str = "0.0.1";

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Bind(BindError),
    Vulkan(hypertk_vk::Error),
    Present(hypertk_present::Error),
    Render(hypertk_render::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error;
}

impl From<BindError> for Error {
    fn from(e: BindError) -> Error;
}

impl From<hypertk_vk::Error> for Error {
    fn from(e: hypertk_vk::Error) -> Error;
}

impl From<hypertk_present::Error> for Error {
    fn from(e: hypertk_present::Error) -> Error;
}

impl From<hypertk_render::Error> for Error {
    fn from(e: hypertk_render::Error) -> Error;
}

pub struct WaylandSource { /* private */ }

impl WaylandSource {
    pub fn new(conn: Connection) -> WaylandSource;
}

impl Source for WaylandSource {
    fn prepare(&mut self) -> bool;
    fn interest(&self) -> Option<hypertk_core::Interest>;
    fn dispatch(&mut self, readiness: Readiness);
}

#[derive(Clone, Debug, Default)]
pub struct AppOptions {
    pub app_id: String,
    pub wayland_display: Option<String>,
    pub validation: bool,
    pub force_shm: bool,
}

#[derive(Clone)]
pub struct App { /* private */ }

impl App {
    pub fn new(options: AppOptions) -> Result<App, Error>;
    pub fn event_loop(&self) -> EventLoop;
    pub fn connection(&self) -> Connection;
    pub fn globals(&self) -> Rc<GlobalList>;
    pub fn vulkan(&self) -> hypertk_vk::Context;
    pub fn fonts(&self) -> Rc<RefCell<FontDb>>;
    pub fn renderer(&self) -> Rc<RefCell<Renderer>>;
    pub fn seat(&self) -> Rc<Seat>;
    pub fn run(&self) -> Result<i32, Error>;
    pub fn quit(&self, code: i32);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Layer {
    Background,
    Bottom,
    #[default]
    Top,
    Overlay,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Anchors(pub u32);

impl Anchors {
    pub const NONE: Anchors = Anchors(0);
    pub const TOP: Anchors = Anchors(1);
    pub const BOTTOM: Anchors = Anchors(2);
    pub const LEFT: Anchors = Anchors(4);
    pub const RIGHT: Anchors = Anchors(8);
    pub const ALL: Anchors = Anchors(15);
}

impl BitOr for Anchors {
    type Output = Anchors;
    fn bitor(self, rhs: Anchors) -> Anchors;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum KeyboardInteractivity {
    #[default]
    None,
    Exclusive,
    OnDemand,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerWindowOptions {
    pub layer: Layer,
    pub anchors: Anchors,
    pub size: Size,
    pub exclusive_zone: i32,
    pub exclusive_edge: Option<Anchors>,
    pub margins: Insets,
    pub keyboard: KeyboardInteractivity,
    pub namespace: String,
    pub output: Option<String>,
}

impl Default for LayerWindowOptions {
    fn default() -> Self;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameTime {
    pub target: Duration,
    pub previous: Duration,
}

#[derive(Clone)]
pub struct LayerWindow { /* private */ }

impl LayerWindow {
    pub fn new(app: &App, options: LayerWindowOptions) -> Result<LayerWindow, Error>;
    pub fn scene(&self) -> RefMut<'_, Scene>;
    pub fn request_frame(&self);
    pub fn size(&self) -> Size;
    pub fn scale(&self) -> f64;
    pub fn set_layer(&self, layer: Layer);
    pub fn set_size(&self, size: Size);
    pub fn set_anchors(&self, anchors: Anchors);
    pub fn set_exclusive_zone(&self, zone: i32);
    pub fn set_margins(&self, margins: Insets);
    pub fn set_keyboard_interactivity(&self, keyboard: KeyboardInteractivity);
    pub fn set_input_region(&self, region: Option<&[Rect]>);
    pub fn set_cursor(&self, shape: CursorShape);
    pub fn on_configure(&self, handler: impl Fn(&LayerWindow, Size) + 'static);
    pub fn on_frame(&self, handler: impl Fn(&LayerWindow, FrameTime) + 'static) -> Subscription;
    pub fn on_input(&self, handler: impl Fn(&LayerWindow, &InputEvent) + 'static) -> Subscription;
    pub fn on_closed(&self, handler: impl Fn(&LayerWindow) + 'static);
    pub fn close(&self);
}
```

### 15.2 `hypertk-demo`

`src/main.rs` (command line, window), `src/ui.rs` (the card's scene and its
interaction, unit-tested with synthetic events) and `build.rs`, which
compiles hyper-shell's `wallpaper.frag` (from hypertk-shaders' fixtures)
with `hypertk_shaders::compiler::Builder`. Command line: `hypertk-demo
[--layer background|bottom|top|overlay] [--output NAME] [--seconds N]
[--shm]`, `--version`, `--help`. It exercises: `App`, one `LayerWindow`
(top layer by default, no anchors, so centred, 640×360 logical, keyboard
on demand, namespace `hypertk-demo`); a rounded card with a border and a
linear gradient; the wallpaper shader as a shader node; text in two
paragraphs laid out with `hypertk_text::layout` (one wrapped at word
boundaries, one elided at the end on one line); a button whose colour
changes under a hovering pointer or pen (`CursorShape::Pointer` over it); a
tap of the mouse, a finger or a pen (`TapDetector`) on the button toggles a
state shown by the button, an indicator and a status line; key events
logged at `info`; frames only on damage, each logged at `debug`
(`HYPERTK_LOG=hypertk_demo=debug`); `--seconds N` quits with code 0 through
a `Timer`.

Helpers for the rig, which has no input devices:

- `hypertk-pointer --output NAME --extent W H <step>...` drives the
  compositor's pointer with `zwlr_virtual_pointer_v1` (created on the named
  output; positions in its logical pixels). Steps: `move X Y`, `down`,
  `up`, `click` (left button), `wait MS`, `scroll N` (N wheel notches,
  positive down: `axis_source` wheel and `axis_discrete` with 15 per notch,
  then `frame`), `drag X0 Y0 X1 Y1 MS` (press, straight motion in 8 ms
  steps over MS milliseconds, release: a fling when fast). Hyprland sends
  `wl_pointer.enter` to a client only on a motion after the client bound
  its pointer, so scripts start with `wait 300` and a move.
- `hypertk-keyboard [--layout L] [--variant V] (type TEXT | key CHORD |
  wait MS)...` types with `zwp_virtual_keyboard_v1` (batch 2, group D).
  The rig's seat has no keyboard until it runs, so a window becomes
  active (keyboard focus) only then.

**`hypertk-gallery`** (batch 2; `src/bin/hypertk-gallery/`: `main.rs`
command line, `gallery.rs` the window and its layout, `theme.rs` the
scheme, `lock.rs` the session lock). Command line: `hypertk-gallery
[--output NAME] [--seed IMAGE] [--seconds N] [--shm] [--no-accessibility]`,
`hypertk-gallery --lock [--output NAME] [--unlock-after N] [--seconds N]`,
`--version`, `--help`. One 960×600 layer window (top layer, anchored top
left with 40-pixel margins, keyboard on demand, namespace
`hypertk-gallery`) on the batch-2 API:

- a `ListView` of the visible applications of `hypertk-svc-desktop`
  (`Applications`, `ApplicationsOptions::from_env`, sorted by name), each
  row a theme `Icon` (`hypertk-image`'s `IconTheme`, hicolor by default)
  and a `Text`; mouse drags scroll it too (`drag_devices` = all), the
  wheel scrolls 64 dp per notch, a fast drag flings;
- a `TextInput` (selection in `primary`, selected text in `onPrimary`);
- a dark tonal-spot scheme (MCU 2021 spec, contrast 0) from the seed
  image's pixels (`hypertk-color`: `extraction_size`,
  `source_colors_from_rgba`, `scheme_for`); the built-in seed
  (`assets/seed.png`, 64×64 `#6750A4` in a grey frame) gives Material 3's
  baseline scheme; the seed is shown as an `Image` with five swatches;
- a workspace indicator (five cells) following `hypertk-svc-hyprland`'s
  `Hyprland::active_workspace`;
- a button that opens a `PopupWindow` (grab; dismissed by a click
  outside), a button that toggles a spring Behavior (stiffness 50,
  damping ratio 0.5) on a ball's `x` and a 2 s linear Behavior on a bar's
  width;
- the accessibility tree (buttons, the field, the list and its rows are
  named);
- `--lock`: `SessionLock` with a `LockWindow` per screen holding a
  password `TextInput`; `unlock` and Return, or `--unlock-after`, unlock,
  then the program quits.

It logs what happens at `info` (`configured: WxH at scale S on OUTPUT`,
`scheme: ...`, `apps: N rows ...`, `workspace: active N`, `text: "..."`,
`selection: "..."`, `popup: mapped|dismissed`, `motion: t=...ms
ball_x=... bar_width=...` once per frame, `list: flick started|settled at
content_y=...`, `lock: locked|unlocked`); `HYPERTK_LOG=hypertk_gallery=debug`
adds every frame, input event and scroll position. The unit tests check
the command line and that the built-in seed gives the baseline scheme
(the dark values of the QML shell's `Core/js/baseline.js`).

The rig tests:

- `tests/rig_e2e.rs` (`#[ignore]`, run with
  `HYPERTK_RIG_HYPRLAND=<Hyprland> cargo test -p hypertk-demo --test
  rig_e2e -- --ignored`; it starts its own rig): `demo_in_the_rig` starts
  a rig with a 1280×720 output at scale 1 and a 1920×1080 output at scale
  1.5, shows the demo on each, checks screenshots at known pixels (outside
  the rounded corner, the border, the gradient, the button, the indicator,
  the shader's corners, title ink, nothing past the elided paragraph, no
  seams), hovers and clicks the button with `hypertk-pointer` and checks
  the new colours, and checks that no frame is drawn without damage;
  `demo_quits_after_its_seconds` runs it with `--seconds 3` and checks
  that it exits 0.
- `tests/rig_gallery.rs` (`#[ignore]`, run inside the rig:
  `HYPERTK_RIG_HYPRLAND=<Hyprland> cargo xtask rig run -- cargo test
  --offline -p hypertk-demo --test rig_gallery -- --ignored`; with
  `VK_DRIVER_FILES=<lavapipe's ICD>` in front the gallery runs on Mesa's
  software device). The tests install 60 fixture applications into the
  rig's HOME (`000 HyperTK Fixture NN`, alternating a 48×48 PNG and an SVG
  icon in the user's hicolor directory), start the gallery with only the
  rig's variables, and check screenshots (`grim`) at the design's places
  and the log: `colour_scheme_from_the_seed_image` (the baseline colours
  of every surface, the swatches and the seed image),
  `application_list_with_icons_scrolls_and_flings` (both fixture icons in
  every fully visible row; one wheel notch settles at 64 px; a 200 px drag
  in 64 ms flings within 25 % of Android's spline distance and settles),
  `text_input_typing_selection_copy_and_paste` (us and pl text through the
  virtual keyboard, Shift+Home selection drawn in `primary`, Ctrl+C, End,
  Ctrl+V through Hyprland's data device),
  `workspace_indicator_follows_hyprctl_dispatch` (`hyprctl dispatch
  'hl.dsp.focus({ workspace = N })'`, Hyprland 0.57's Lua form of
  `dispatch workspace N`), `popup_opens_on_click_and_closes_on_click_outside`,
  `behaviors_and_a_spring_across_frames` (the spring's overshoot and peak
  time against a damped oscillator's step response, the tween's linear
  progress per frame, motion between screenshots),
  `fractional_scale_output` (the same colours, icons and no seams at scale
  1.5), `session_lock_and_unlock` (lock windows on every output, a wrong
  word, then `unlock`), and `accessibility_tree_on_the_rig_bus` (with
  `at-spi-bus-launcher` and `at-spi2-registryd` started in the rig and
  `org.a11y.Status.IsEnabled` set: the gallery's nodes and roles over
  AT-SPI, and `Action.DoAction` on the popup button opens the popup;
  "skipped" when the daemons are missing).

**Batch 3** (the integration agent's) adds to `hypertk-demo`:

- `hypertk-gallery --services [--output NAME] [--inhibit-idle]`
  (`src/bin/hypertk-gallery/services.rs` documents the layout): the
  batch-3 services in one 960×600 layer window, each with no other user in
  HyperTK: the foreign toplevels (`Toplevels`, the activated one in
  `primary`) with a live thumbnail of the newest (`Capture::live` into a
  `CaptureView`), the notification server (`NotificationServer`, the
  newest four as `summary — body`), the tray (`SystemTray`, serving the
  watcher when none runs), the first MPRIS player, UPower's display device
  on the system bus with a bar, an idle watch of 2 s honouring inhibitors
  (with `--inhibit-idle` an `IdleInhibitor` on the window, made 500 ms
  after its first drawn frame: Hyprland judges the surface's visibility at
  `create_inhibitor`), the clipboard's text (`DataControl`) and the
  backlights (`hypertk-svc-hardware`, read only). It logs every report at
  `info` (`toplevel added: APP_ID TITLE`, `thumbnail: frame N WxH via
  BACKEND of APP_ID` for the first and every 120th frame, `notification ID:
  SUMMARY — BODY`, `tray: ID TITLE`, `mpris: ...`, `battery: P% STATE
  laptop=B`, `idle: idle|active`, `idle inhibitor on`, `clipboard: TEXT`,
  `backlights: N ...`).
- `hypertk-toplevel [--app-id ID] [--title TEXT] [--size WxH] [--color
  RRGGBB] [--animate] [--seconds N] [--shm]`: a plain `xdg_toplevel` in one
  colour (default `#336699`, 480×320, app id `org.example.HyperTkToplevel`);
  `--animate` moves a white 48×48 square 8 px every 50 ms. It is the rig's
  "running application" (the services test, hyper-shell's `cargo xtask
  compare` and its fixture desktop entries).
- `tests/rig_services.rs` (`#[ignore]`, inside the rig like
  `rig_gallery`, also with lavapipe's ICD):
  `every_service_shows_in_the_services_window` serves a fake UPower and an
  MPRIS player on the rig's bus (the gallery's `DBUS_SYSTEM_BUS_ADDRESS`),
  starts the gallery and `hypertk-toplevel --animate`, and checks the log
  and screenshots: the toplevel listed, its thumbnail in the client's
  colour receiving frames and changing on screen, a notification from
  `notify-send` (a `Notify` call when it is missing), a fake
  StatusNotifierItem registered with the gallery's watcher, the player, a
  discharging laptop battery at 57 %, `wl-copy`'s text on the clipboard
  (skipped without `wl-copy`); `an_idle_inhibitor_keeps_the_session_active`
  checks that the watch turns idle without the inhibitor and stays active
  for 5 s with it.

## 16. `hypertk-xtask`

`cargo xtask <task>` (alias in `.cargo/config.toml`), and a library that
hyper-shell-rust's xtask uses by path (`hypertk-xtask = { path =
"../hypertk/xtask" }` in its workspace) with its own workspace root.
hyper-shell-rust's xtask passes every task it does not know to
`cli::run` (so `cargo xtask rig ...` works there with that workspace's
`target/rig/`) and adds `shell` and `compare` on the library's `Rig`
(`Rig::start`, `command`, `hyprctl`, `screenshot`, `state_dir`,
`dbus_address`, `find_program`): both shells in the rig for comparison
(its docs/SHELL.md, section 19).

- `license-check`: `cargo metadata --format-version 1 --offline` (all
  features, the whole graph), every non-member package's `license`
  checked with `check_expression`; Smithay names refused; violations printed
  one per line, exit code 1 if any. The same check runs as a `#[test]` in the
  xtask crate (`tests/license.rs`: `check_workspace(workspace root)` is
  empty), so `cargo test --workspace` fails on a bad dependency.
- `check-glibc`: section 2 of ARCHITECTURE.md, through `glibc::command`.
- `rig start [--foreground]` prints the client environment as `KEY=value`
  lines; without `--foreground` the rig keeps running after the command
  returns (state in `target/rig/<instance>/`), with it the command waits
  until SIGINT/SIGTERM, and a watchdog child (`rig __watch`, holding a pipe
  to it) stops the rig when it ends. `rig stop` ends a started rig, also
  every orphan whose `XDG_RUNTIME_DIR` is the rig's; `rig status`;
  `rig screenshot [--output NAME] FILE` (grim); `rig exec -- <command...>`
  runs a command in a started rig; `rig run -- <command...>` (starts the
  rig, runs the command in its environment, stops the rig, exits with the
  command's code; a watchdog stops it on ^C). Options of `start` and `run`:
  `--renderer gles2|vulkan|pixman` (labwc's `WLR_RENDERER`; Hyprland
  needs dmabuf from its parent, so `pixman` is refused unless
  `--no-hyprland`), `--instance
  NAME`, `--no-dbus`, `--no-hyprland`, `--output WxH@SCALE` (repeatable;
  default 1280x720@1 and 1920x1080@1.5).
- The rig: a runtime directory `/tmp/htkr-<8 hex digits of the state
  directory's FNV-1a hash>` (mode 0700; Hyprland's sockets under its
  61-byte signature stay within 108 bytes), a private `HOME` and XDG
  directories under the state directory, `env_clear()` for every child,
  `dbus-daemon --nofork` with a session configuration written by the rig
  (no service activation), labwc (`WLR_BACKENDS=headless`, the chosen
  renderer, `WLR_LIBINPUT_NO_DEVICES=1`, a private `rc.xml`), Hyprland
  nested in it (`LIBSEAT_BACKEND=seatd`, `--config <state>/hyprland.lua`:
  the outputs' `hl.monitor` rules, the backend's own `WAYLAND-1` disabled,
  no animations, no Xwayland), then `hyprctl output create headless HTK-n`
  per output and the monitor rules applied again (labwc's first configure
  undoes them) until `hyprctl monitors -j` reports every mode and scale.
  Dropping a `Rig` from `start` tears it down; `detach` leaves it running,
  and a handle from `attach` tears it down only through `stop`.
  Teardown: SIGTERM to Hyprland, labwc and the bus and to every process of
  the runtime directory (found through `/proc/*/environ`, never by command
  line), SIGKILL after 5 s, then the runtime directory is removed. Programs:
  `$HYPERTK_RIG_LABWC`, `$HYPERTK_RIG_HYPRLAND`, `$HYPERTK_RIG_HYPRCTL`
  (else next to Hyprland), `$HYPERTK_RIG_DBUS_DAEMON`, `$HYPERTK_RIG_GRIM`,
  else `PATH`. Clients see only `client_env()`: the rig's variables plus
  the caller's `VK_*`, `RUST_*`, `CARGO*`, `RUSTUP_*` and `HYPERTK_*`
  (with `CARGO_HOME` and `RUSTUP_HOME` made explicit); never the caller's
  `WAYLAND_DISPLAY`, `DISPLAY` or `DBUS_SESSION_BUS_ADDRESS`. The crate
  links no libc (`forbid(unsafe_code)`, no new dependencies, so that
  hyper-shell-rust's locked build keeps working): signals are sent with the
  system's `kill` program. Nothing in the rig, its tests or the tools
  around it (hyper-shell-rust's rig commands included) stops processes by
  command line (`pkill -f`, `killall`, `pgrep` patterns): a pattern also
  matches unrelated processes of the same program that the user runs, for
  example another copy of a shell started from a directory whose name
  begins the same way. Stop only the processes you started (by PID) or the
  rig's own (through its runtime directory).
- `help`.

```rust
// xtask/src/lib.rs
pub mod cli;
pub mod glibc;
pub mod license;
pub mod rig;

pub fn workspace_root(manifest_dir: &Path) -> Option<PathBuf>;

// xtask/src/cli.rs
pub fn run(args: &[String], workspace_root: &Path) -> ExitCode;

// xtask/src/license.rs
pub const ALLOWED_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "CC0-1.0",
    "0BSD",
    "BSL-1.0",
];

pub const SMITHAY_CRATES: &[&str] = &[
    "smithay",
    "smithay-client-toolkit",
    "smithay-clipboard",
    "smithay-drm-extras",
    "wayland-backend",
    "wayland-client",
    "wayland-server",
    "wayland-protocols",
    "wayland-protocols-wlr",
    "wayland-protocols-misc",
    "wayland-protocols-plasma",
    "wayland-protocols-experimental",
    "wayland-scanner",
    "wayland-sys",
    "wayland-cursor",
    "wayland-egl",
    "calloop",
    "calloop-wayland-source",
    "drm",
    "drm-ffi",
    "drm-sys",
    "drm-fourcc",
    "gbm",
    "gbm-sys",
    "input",
    "input-sys",
    "udev",
    "libudev-sys",
    "xkbcommon",
    "xkbcommon-sys",
    "xkbcommon-dl",
    "xkeysym",
    "pixman",
    "pixman-sys",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub name: String,
    pub version: String,
    pub reason: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}

pub fn check_expression(expression: &str) -> Result<(), String>;

pub fn check_workspace(workspace_root: &Path) -> io::Result<Vec<Violation>>;

pub const REVIEWED_LICENSE_FILES: &[(&str, &str)] = &[];

// xtask/src/glibc.rs
pub fn toolchain() -> String;

pub fn command(workspace_root: &Path) -> io::Result<Command>;

pub fn run(workspace_root: &Path) -> io::Result<bool>;

// xtask/src/rig.rs
#[derive(Clone, Debug, PartialEq)]
pub struct RigOutput {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RigOptions {
    pub workspace_root: PathBuf,
    pub outputs: Vec<RigOutput>,
    pub hyprland: bool,
    pub dbus: bool,
    pub startup_timeout_secs: u64,
    pub renderer: String,
    pub instance: String,
}

impl RigOptions {
    pub fn new(workspace_root: &Path) -> RigOptions;
    pub fn state_dir(&self) -> PathBuf;
    pub fn runtime_dir(&self) -> PathBuf;
}

pub fn output_name(index: usize) -> String;

pub struct Rig { /* private */ }

impl Rig {
    pub fn start(options: &RigOptions) -> io::Result<Rig>;
    pub fn runtime_dir(&self) -> &Path;
    pub fn state_dir(&self) -> &Path;
    pub fn wayland_display(&self) -> &str;
    pub fn dbus_address(&self) -> Option<&str>;
    pub fn outputs(&self) -> &[String];
    pub fn client_env(&self) -> Vec<(OsString, OsString)>;
    pub fn run(
        &self,
        program: &OsString,
        args: &[OsString],
    ) -> io::Result<std::process::ExitStatus>;
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command;
    pub fn hyprctl(&self, args: &[&str]) -> io::Result<Output>;
    pub fn screenshot(&self, output: Option<&str>, file: &Path) -> io::Result<()>;
    pub fn is_alive(&self) -> bool;
    pub fn detach(self);
    pub fn attach(options: &RigOptions) -> io::Result<Rig>;
    pub fn stop(self) -> io::Result<()>;
}

impl Drop for Rig {
    fn drop(&mut self);
}

pub fn find_program(name: &str, override_var: &str) -> Option<PathBuf>;
```

Tests: `check_expression` (`MIT OR Apache-2.0` ok, `MIT AND GPL-2.0` bad,
`(MIT OR Apache-2.0) AND Unicode-3.0` ok, `Apache-2.0 WITH LLVM-exception`
ok, `LGPL-2.1 OR MIT` ok, `MPL-2.0` bad, `MIT/Apache-2.0` ok), the workspace
gate, `find_program` with an override, `workspace_root`.

## 18. Batch 2 and later crates

Batch 2's toolkit contracts: `docs/api/hypertk.md` (the `hypertk` crate,
groups tk-items, tk-interaction, tk-windows, tk-text),
`docs/api/hypertk-anim.md`, `docs/api/hypertk-a11y.md`, section 10.2
(keyboard text and clipboard in `hypertk-input`) and section 11.2 (five new
protocols). From batch 2 on, every new crate's binding interface lives in its own file,
`docs/api/<crate>.md` (written by the batch's architects), so that parallel
contracts never edit one file. Batch 2 adds `hypertk-anim`, `hypertk-image`,
`hypertk-color`, `hypertk-a11y`, `hypertk-svc-hyprland` and
`hypertk-svc-desktop`, and extends `hypertk` (the toolkit API), `hypertk-input`
(keyboard text, clipboard) and `hypertk-protocols` in their sections above or
in their own files, as the toolkit architect decides. The cross-crate items of
`hypertk-image` that the toolkit uses from the start (`Pixmap`,
`ImageSource`, `LoadRequest`, `ImageError`, `decode`, `IconTheme`,
`ImageLoader`, `LoadHandle`) are fixed in `crates/image/src/lib.rs`.

Batch 3 (the services) adds four crates with their contracts:
`docs/api/hypertk-dbus.md` (`hypertk-dbus`: zbus on the local executor,
name watches, owned names, property caches, an ObjectManager client,
signal watches, interfaces served from the main thread, a private
dbus-daemon for tests; implemented in the contract phase),
`docs/api/hypertk-svc-wayland.md` (`hypertk-svc-wayland`: foreign
toplevels, live thumbnails, screenshots and the colour picker, output
colour descriptions, idle notification and inhibition, gamma and CTM,
clipboard management; bound on the `App`'s connection),
`docs/api/hypertk-svc-system.md` (`hypertk-svc-system`: logind/elogind,
UPower, power profiles, MPRIS, the notification server, the system tray
and DBusMenu) and `docs/api/hypertk-svc-hardware.md`
(`hypertk-svc-hardware`: backlight, LEDs, rfkill, IIO sensors, switches,
gamepads). It also changes, additively: `hypertk-core` (`Subscription`
moved here from `hypertk-image`, `hypertk-svc-hyprland` and
`hypertk-svc-desktop`, which re-export it; `Registration::is_active` is
false once the kernel dropped an inotify watch), `hypertk-protocols`
(twelve XMLs, listed in `docs/api/hypertk-svc-wayland.md` section 3),
`hypertk-scene` (`LiveTexture`, `LiveFrame`, `BufferTransform`,
`LiveDemand`), `hypertk-render` (`ExternalTextureOptions` and the external
texture methods of `Renderer`) and `hypertk` (`CaptureView`, the feature
`testing` with `hypertk::testing`); the last three are described in
`docs/api/hypertk-svc-wayland.md` section 4. NetworkManager, BlueZ,
polkit and PipeWire are batch 4.

Batch 4 (NetworkManager, BlueZ, polkit, PipeWire) adds four crates with
their contracts: `docs/api/hypertk-svc-network.md`
(`hypertk-svc-network`, crates/svc-network: NetworkManager's state,
devices, Wi-Fi access points and networks, scans, connection profiles,
active connections, connecting with or without a password, the hotspot,
VPN profiles, and the secret agent `org.freedesktop.NetworkManager.SecretAgent`),
`docs/api/hypertk-svc-bluetooth.md` (`hypertk-svc-bluetooth`,
crates/svc-bluetooth: BlueZ adapters, devices and batteries through its
ObjectManager, and the pairing agent `org.bluez.Agent1`),
`docs/api/hypertk-svc-polkit.md` (`hypertk-svc-polkit`,
crates/svc-polkit: the session's authentication agent
`org.freedesktop.PolicyKit1.AuthenticationAgent` and the conversation with
`polkit-agent-helper-1`) and `docs/api/hypertk-pipewire.md`
(`hypertk-pipewire`, crates/pipewire: a PipeWire client in Rust, the
native protocol, PODs, registry and proxies ported from PipeWire 1.6.12
(MIT), and the shell's audio model; ARCHITECTURE.md section 3's
`hypertk-svc-pipewire`). The services keep batch 3's pattern (main-thread
objects on a `Bus` with getters and `subscribe`, no dependency on the
`hypertk` crate); agents that ask the user take a prompt callback that is
answered asynchronously and can be cancelled. `hypertk-dbus` gains two
additive helpers, implemented and tested in the contract phase:
`hypertk_dbus::Secret` (a password, PIN or key, zeroed on drop, never
printed) and `hypertk_dbus::SenderGate` (served agent interfaces accept
calls only from the owner of a well-known name); their listing is in
`docs/api/hypertk-svc-network.md` section 4.

The input stack came from HyperWM as three crates: `hypertk-evdev`
(crates/evdev: evdev and libevdev), `hypertk-libinput` (crates/libinput:
libinput, with its device quirks in crates/libinput/quirks) and
`hypertk-uevent` (crates/uevent: device discovery and hotplug without
libudev, from sysfs, the kernel's uevents and, when a udev daemon runs, its
netlink group and `/run/udev/data`), their code as it was in HyperWM with
`hyperwm_*` renamed to
`hypertk_*` (ARCHITECTURE.md section 2). Their interface is their doc
comments; every file names the upstream file it ports. Build-time
variables: `HYPERTK_LIBINPUT_QUIRKS_DIR` (the quirks directory, by default
`/usr/share/hypertk/libinput`, which a package of a program using the crate
installs from crates/libinput/quirks), `HYPERTK_LIBINPUT_IS_DEBUG_BUILD` and
`HYPERTK_LIBINPUT_BUILD_ROOT` (between `build.rs` and the tests' build
directory lookup, with `HYPERTK_TEST_BUILDDIR_LOOKUP_MODE`).

## 17. Upstream sources and where they go

All read-only references, kept outside the repository, each upstream tree in
a directory of its own (never in `/tmp`, a cache or a scratch directory).
Only the files this section names as vendored or as fixtures are copied in.

| source | used by | license |
|---|---|---|
| libwayland 1.26.0 (`src/wayland-client.c`, `src/connection.c`, `tests/`) | wayland-client | MIT |
| wayland-protocols 1.47 | protocols (vendored), present, input | MIT (pointer-gestures HPND-sell-variant) |
| Hyprland 0.57.2 `protocols/` (wlr XMLs) | protocols | HPND-sell-variant |
| Mesa `src/vulkan/wsi/wsi_common_wayland.c`, `wsi_common_drm.c` | present | MIT |
| AOSP `aosp-frameworks-base/core/java/android/view/{ViewGroup,ViewConfiguration,GestureDetector,ScaleGestureDetector,VelocityTracker}.java` | input | Apache-2.0 |
| HyperWM `crates/{utils,wayland-server,scanner}`, `docs/API.md`, `docs/PORTING.md` | wayland-client, protocols | BSD-3-Clause |
| hyper-shell `Shaders/*.frag`, `Modules/Notifications/silhouette.frag` | shaders (fixtures), render (tests) | Apache-2.0, frame.frag MIT (DankMaterialShell) |
| Linux uapi `drm.h`, `drm_fourcc.h` (values), `dma-buf.h`, `sync_file.h` (ioctl numbers) | vk | MIT / interface constants |

GPL, LGPL and MPL code (GLib, dconf, Qt Quick, Quickshell, ...) is never
read to be translated: ideas only, from documentation and observed behaviour
of the installed tools.
