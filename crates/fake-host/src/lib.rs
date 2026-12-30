//! HyperTK, no upstream counterpart: a fake HyperWM for the embedded
//! backend's tests (`docs/EMBEDDED.md`, section 4).
//!
//! [`FakeHost`] implements [`hyperwm_embed::Host`] the way HyperWM's
//! compositor does (`crates/compositor/src/embed/` in HyperWM's repository),
//! with the parts HyperWM does not have yet: a real shared Vulkan device
//! (`hyperwm_vulkan::Context`, lavapipe unless `HYPERTK_TEST_REAL_GPU=1`,
//! see [`testing`]), a frame clock that calls [`hyperwm_embed::Shell::render`],
//! a compositor that reads the shell's images back and composes its scene
//! elements on the CPU per output ([`blend`]), and the 1.5 event-loop calls
//! ([`FakeHost::run_loop`]). It records every host call, drives events,
//! input and frames, and runs the shell with the compositor's isolation
//! rules (catch_unwind, restart through the factory, the snapshot, the lock
//! that survives). [`FakeHostOptions::degraded`] answers like today's HyperWM
//! (no device; `schedule_frame`, `watch_window_texture`,
//! `set_window_transform`, `finish_effect` and the five event-loop calls
//! `NotSupported`; no `render` calls).
//!
//! # Isolation
//!
//! Every call into the shell runs under `catch_unwind` with the "no call
//! while a call runs" rule of `crates/compositor/src/embed/isolation.rs`:
//! the [`hyperwm_embed::Shell`] methods, loop callbacks and wakes, and
//! dispatchers run as key bindings ([`FakeHost::run_dispatcher`]) are
//! refused while another shell call runs ([`FakeHost::refused_calls`]
//! counts them). Shell code that a host method the shell called runs on its
//! behalf (its own dispatcher through `Host::dispatch`, a selection source)
//! runs inside that call, as in HyperWM. Events raised during a call are
//! queued and delivered in order after it returns. A panic drops what the
//! shell registered (after the GPU is idle), drops the object, and
//! registers a new one from the factory with `Snapshot::restarts`
//! incremented and the lock kept, within the restart policy.
//!
//! # Recording
//!
//! Every `Host` call, through the handle the shell got or through the
//! [`FakeHost`] itself, is recorded as a [`HostCall`] (arguments in `Debug`
//! form; callbacks, dispatchers and selection sources as `<callback>`,
//! `<dispatcher>` and `<source>`).
//!
//! Everything runs on the test's thread; nothing here is `Send`.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod blend;
mod event_loop;
mod gpu;
mod host;
pub mod testing;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

pub use hyperwm_embed;
pub use hyperwm_vulkan;

use ash::vk;
use hyperwm_embed::clipboard::{SelectionInfo, SelectionKind, SelectionOwner, SelectionSource};
use hyperwm_embed::color::{Ctm, GammaRamp};
use hyperwm_embed::effects::WindowTransform;
use hyperwm_embed::event_loop::FdInterest;
use hyperwm_embed::geometry::{Edges, Point, Size};
use hyperwm_embed::idle::{IdleState, IdleTimeoutOptions, IdleTimeoutState, Inhibitor};
use hyperwm_embed::input::CursorShape;
use hyperwm_embed::keyboard::KeyboardState;
use hyperwm_embed::layer::LayerInfo;
use hyperwm_embed::lock::{LockOwner, LockState};
use hyperwm_embed::output::{Mode, OutputInfo};
use hyperwm_embed::overview::{OutputStyle, ShellTheme};
use hyperwm_embed::render::{FrameContext, Presentation, ShellImage};
use hyperwm_embed::scene::{Element, ElementRole, SceneCommit, SceneLayer};
use hyperwm_embed::snapshot::FocusInfo;
use hyperwm_embed::tablet::TabletModeState;
use hyperwm_embed::text_input::TextInputState;
use hyperwm_embed::window::WindowInfo;
use hyperwm_embed::workspace::WorkspaceInfo;
use hyperwm_embed::{
    CONTRACT_VERSION, DispatchResult, DispatcherFn, ElementId, Event, GrabId, Host, HostError,
    HostInfo, IdleTimeoutId, ImageId, InputDisposition, InputEvent, OutputId, Registration,
    RestartPolicy, Shell, ShellFactory, Snapshot, WindowId, WorkspaceId,
};

pub use blend::Picture;
pub use event_loop::monotonic_now;
use event_loop::{LoopState, Ready, Wake, WakeOn};
use gpu::Gpu;
pub use gpu::TestImage;

/// How the fake host is set up (section 4.1).
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub struct FakeHostOptions {
    /// The outputs `Host::outputs` lists and the snapshot carries (ids from
    /// 1, in this order).
    pub outputs: Vec<OutputSpec>,
    /// Outputs the compositor drives but leaves out of `Host::outputs`
    /// (HyperWM's kiosk outputs, section 4.5); they get no frames. Their ids
    /// follow those of [`FakeHostOptions::outputs`].
    pub hidden_outputs: Vec<OutputSpec>,
    /// Answer like today's HyperWM: no Vulkan device, `schedule_frame`,
    /// `watch_window_texture`, `set_window_transform`, `finish_effect` and
    /// the 1.5 event-loop calls `NotSupported`, no `render` calls (section
    /// 4.2).
    pub degraded: bool,
    /// The compositor's background under the shell's elements, premultiplied
    /// RGBA8 (transparent black by default).
    pub background: [u8; 4],
    /// The compositor's restart policy (`RestartPolicy::default()`, five
    /// restarts a minute, when `None`); a registration that names one
    /// replaces it.
    pub restart_policy: Option<RestartPolicy>,
    /// Answer `Host::set_shell_theme` `NotSupported`, like a compositor
    /// older than contract 1.10 (the call is recorded, nothing is kept).
    pub without_shell_theme: bool,
}

impl FakeHostOptions {
    /// Options with `outputs`, not degraded.
    pub fn with_outputs(outputs: Vec<OutputSpec>) -> FakeHostOptions {
        FakeHostOptions {
            outputs,
            ..FakeHostOptions::default()
        }
    }
}

/// One output of the fake host.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct OutputSpec {
    /// The connector name (`HEADLESS-1`).
    pub name: String,
    /// The size in pixels.
    pub size_px: (u32, u32),
    /// The fractional scale.
    pub scale: f64,
}

impl OutputSpec {
    /// An output `name` of `width` x `height` pixels at scale 1.
    pub fn new(name: impl Into<String>, width: u32, height: u32) -> OutputSpec {
        OutputSpec {
            name: name.into(),
            size_px: (width, height),
            scale: 1.0,
        }
    }

    /// The same output at `scale`.
    pub fn with_scale(mut self, scale: f64) -> OutputSpec {
        self.scale = scale;
        self
    }
}

/// One recorded host call (section 4.3): the method's name and its
/// arguments in `Debug` form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCall {
    /// The `Host` method (`set_keyboard_focus`).
    pub method: &'static str,
    /// Its arguments, formatted with `{:?}` and joined with `, `.
    pub args: String,
}

/// A client's selection in the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientSelection {
    /// Clipboard or primary selection.
    pub kind: SelectionKind,
    /// The client's process id.
    pub pid: i32,
    /// The offered types and their content (what `Host::read_selection`
    /// writes).
    pub data: Vec<(String, Vec<u8>)>,
}

/// The compositor's state the test edits ([`FakeHost::edit_model`]):
/// plain data, reported as the `Host` queries and the snapshot report it.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Listed outputs.
    pub outputs: Vec<OutputInfo>,
    /// Kiosk outputs: never listed (section 4.5).
    pub hidden_outputs: Vec<OutputInfo>,
    /// Workspaces.
    pub workspaces: Vec<WorkspaceInfo>,
    /// Windows in stacking order (bottom first).
    pub windows: Vec<WindowInfo>,
    /// Clients' layer surfaces.
    pub layers: Vec<LayerInfo>,
    /// The focused window.
    pub focused_window: Option<WindowId>,
    /// Windows by recency of focus, most recent first.
    pub focus_history: Vec<WindowId>,
    /// The focused output.
    pub focused_output: Option<OutputId>,
    /// The keyboard.
    pub keyboard: Option<KeyboardState>,
    /// The focused text field.
    pub text_input: Option<TextInputState>,
    /// Selections clients own.
    pub client_selections: Vec<ClientSelection>,
    /// Inhibitors of clients and window rules.
    pub client_inhibitors: Vec<Inhibitor>,
    /// Tablet mode and orientation.
    pub tablet: TabletModeState,
    /// The key binding submap.
    pub submap: String,
    /// The cursor in global logical coordinates.
    pub cursor: Point,
}

impl Model {
    /// Sets every window's `focus_history_index` from `focus_history`
    /// (0: the most recently focused; `None`: never focused).
    pub fn update_focus_history_indices(&mut self) {
        for window in &mut self.windows {
            window.focus_history_index = self
                .focus_history
                .iter()
                .position(|w| *w == window.id)
                .and_then(|i| u32::try_from(i).ok());
        }
    }
}

/// Why [`FakeHost::frame`] made no frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The host is degraded: no device, no frames.
    Degraded,
    /// No listed output with that id (kiosk outputs get no frames).
    NoSuchOutput(OutputId),
    /// A shell call runs: the host does not re-enter the shell.
    InShellCall,
    /// The device could not be created or used.
    Device(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Degraded => write!(f, "the fake host is degraded"),
            FrameError::NoSuchOutput(id) => write!(f, "no output {}", id.0),
            FrameError::InShellCall => write!(f, "a shell call runs"),
            FrameError::Device(why) => write!(f, "device: {why}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// What one frame did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    /// The frame's sequence number (from 1 per output).
    pub sequence: u64,
    /// Whether `Shell::render` was called.
    pub rendered: bool,
    /// Whether the shell asked for another frame.
    pub needs_frame: bool,
    /// How many elements were drawn.
    pub drawn: usize,
}

/// An idle timeout of the shell.
struct IdleTimeout {
    options: IdleTimeoutOptions,
    idle: bool,
}

/// What a shell object registered; it goes with the object.
#[derive(Default)]
struct ShellParts {
    scene: BTreeMap<OutputId, Vec<Element>>,
    images: BTreeMap<ImageId, ShellImage>,
    dispatchers: BTreeMap<String, DispatcherFn>,
    keyboard_focus: Option<ElementId>,
    cursor_shape: CursorShape,
    grabs: Vec<(GrabId, ElementId)>,
    gamma: BTreeMap<OutputId, GammaRamp>,
    ctm: BTreeMap<OutputId, Ctm>,
    output_styles: BTreeMap<OutputId, OutputStyle>,
    overlays: BTreeSet<OutputId>,
    /// The theme the shell handed the overview (contract 1.10).
    shell_theme: Option<ShellTheme>,
    idle_timeouts: BTreeMap<IdleTimeoutId, IdleTimeout>,
    inhibitors: Vec<Inhibitor>,
    selections: Vec<(SelectionKind, Rc<dyn SelectionSource>, Vec<String>)>,
    watched_textures: BTreeSet<WindowId>,
    transforms: BTreeMap<WindowId, WindowTransform>,
    event_loop: LoopState,
}

/// Frames of one output.
#[derive(Default)]
struct OutputFrame {
    sequence: u64,
    pending: bool,
    pixels: Option<Picture>,
}

struct State {
    calls: Vec<HostCall>,
    model: Model,
    lock: LockState,
    /// What `Host::input_layer_at` answers at every position (contract 1.7).
    input_layer: Option<SceneLayer>,
    parts: ShellParts,
    pending_release: BTreeSet<ImageId>,
    restarts: u32,
    panics: Vec<Instant>,
    policy: RestartPolicy,
    refused: u32,
    next_id: u64,
    clock: Duration,
    last_activity: Duration,
    frames: BTreeMap<OutputId, OutputFrame>,
    offered: Vec<(InputEvent, InputDisposition)>,
    dispatched: Vec<(String, String)>,
    /// Every theme `set_shell_theme` took that differed from the one before
    /// it, across shell objects.
    shell_themes: Vec<ShellTheme>,
    builtins: BTreeSet<String>,
    executed: Vec<String>,
    device_error_logged: bool,
}

impl State {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn output(&self, id: OutputId) -> Option<&OutputInfo> {
        self.model.outputs.iter().find(|o| o.id == id)
    }

    fn element(&self, id: ElementId) -> Option<&Element> {
        self.parts.scene.values().flatten().find(|e| e.id == id)
    }

    fn idle_state(&self) -> IdleState {
        let mut state = IdleState::default();
        state.inhibitors = self
            .model
            .client_inhibitors
            .iter()
            .chain(&self.parts.inhibitors)
            .cloned()
            .collect();
        state.inhibited = state.inhibitors.iter().any(|i| i.active);
        state
    }

    fn selection(&self, kind: SelectionKind) -> Option<SelectionInfo> {
        if let Some((_, _, mimes)) = self.parts.selections.iter().find(|(k, _, _)| *k == kind) {
            return Some(SelectionInfo::new(
                kind,
                mimes.clone(),
                SelectionOwner::Shell,
            ));
        }
        self.model
            .client_selections
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| {
                SelectionInfo::new(
                    kind,
                    s.data.iter().map(|(m, _)| m.clone()).collect(),
                    SelectionOwner::Client { pid: s.pid },
                )
            })
    }
}

/// The dispatchers the fake host knows as built-ins (they succeed and are
/// recorded, [`FakeHost::dispatched`]); tests add more with
/// [`FakeHost::add_builtin_dispatcher`].
pub const BUILTIN_DISPATCHERS: [&str; 12] = [
    "exec",
    "workspace",
    "movetoworkspace",
    "movetoworkspacesilent",
    "killactive",
    "togglefloating",
    "fullscreen",
    "focuswindow",
    "togglespecialworkspace",
    "dpms",
    "exit",
    "event",
];

pub(crate) struct Inner {
    options: FakeHostOptions,
    weak: Weak<Inner>,
    state: RefCell<State>,
    shell: RefCell<Option<Box<dyn Shell>>>,
    /// The shell box is out of its slot for a running call.
    taken: Cell<bool>,
    factory: RefCell<Option<ShellFactory>>,
    registration: RefCell<Option<Registration>>,
    queue: RefCell<VecDeque<Event>>,
    in_call: Cell<bool>,
    flushing: Cell<bool>,
    restart_requested: Cell<bool>,
    restarting: Cell<bool>,
    stop_requested: Cell<bool>,
    /// Counts the shell objects that went (restarted or stopped), so that
    /// a caller can tell whether the object it called is still the
    /// registered one.
    generation: Cell<u64>,
    gpu: RefCell<Option<Gpu>>,
}

/// The fake compositor (crate documentation).
#[derive(Clone)]
pub struct FakeHost {
    inner: Rc<Inner>,
}

/// The `Host` the shell gets: a weak handle, so that the shell holding it
/// keeps no cycle to the fake host. Once the fake host is gone, calls
/// answer like the trait's defaults (`NotSupported` or empty).
pub(crate) struct ShellHost(Weak<Inner>);

/// A [`FakeHost::when_readable`] or [`FakeHost::at`] wait; dropping it
/// cancels the wake.
struct LoopWait {
    inner: Weak<Inner>,
    id: u64,
}

impl Drop for LoopWait {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let removed = inner
            .state
            .borrow_mut()
            .parts
            .event_loop
            .wakes
            .remove(&self.id);
        // The wake's closure drops outside the borrow (it is shell code).
        drop(removed);
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "(no message)"
    }
}

fn output_info(id: i64, spec: &OutputSpec, x: f64) -> OutputInfo {
    let (w, h) = spec.size_px;
    let mut mode = Mode::default();
    mode.width = w as i32;
    mode.height = h as i32;
    mode.refresh_mhz = 60_000;
    mode.preferred = true;
    let mut o = OutputInfo::default();
    o.id = OutputId(id);
    o.name = spec.name.clone();
    o.description = format!("HyperTK fake-host {}", spec.name);
    o.make = "HyperTK".into();
    o.model = "fake-host".into();
    o.serial = id.to_string();
    o.enabled = true;
    o.mode = Some(mode);
    o.modes = vec![mode];
    o.position = Point { x, y: 0.0 };
    o.logical_size = Size {
        width: f64::from(w) / spec.scale,
        height: f64::from(h) / spec.scale,
    };
    o.scale = spec.scale;
    o.power_on = true;
    o.gamma_size = 256;
    o.ctm_supported = true;
    o
}

/// The refresh interval of an output's mode (16.666 ms at 60 Hz).
fn refresh_interval(output: &OutputInfo) -> Duration {
    match output.mode {
        Some(mode) if mode.refresh_mhz > 0 => {
            Duration::from_nanos(1_000_000_000_000 / u64::from(mode.refresh_mhz))
        }
        _ => Duration::ZERO,
    }
}

/// A window for the model: mapped, with `id`, `app_id`, `title`, on
/// `workspace` (the other fields at their defaults; assign them after).
pub fn window_info(id: u64, app_id: &str, title: &str, workspace: i64) -> WindowInfo {
    let mut w = WindowInfo::default();
    w.id = WindowId(id);
    w.app_id = app_id.into();
    w.initial_app_id = app_id.into();
    w.title = title.into();
    w.initial_title = title.into();
    w.workspace = WorkspaceId(workspace);
    w.mapped = true;
    w
}

/// What the fake host says about itself.
pub(crate) fn host_info() -> HostInfo {
    let mut info = HostInfo::default();
    info.contract = CONTRACT_VERSION;
    info.version = env!("CARGO_PKG_VERSION").into();
    info.instance_signature = "hypertk-fake-host".into();
    info
}

impl Inner {
    fn record(&self, method: &'static str, args: String) {
        self.state
            .borrow_mut()
            .calls
            .push(HostCall { method, args });
    }

    /// Whether a shell is registered (also while a call into it runs).
    fn shell_active(&self) -> bool {
        self.taken.get() || self.shell.borrow().is_some()
    }

    /// Whether a shell is embedded (`start_shell` ran and `stop_shell` did
    /// not): HyperWM's "an embed manager exists".
    fn embedded(&self) -> bool {
        self.factory.borrow().is_some()
    }

    fn refuse(&self, what: &str) {
        log::error!("fake host: a call into the shell ({what}) while another one runs was refused");
        self.state.borrow_mut().refused += 1;
    }

    /// Runs shell code under `catch_unwind` with the in-call flag set;
    /// `None` when it panicked. Does not restart.
    fn run_isolated<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let outer = self.in_call.replace(true);
        let result = catch_unwind(AssertUnwindSafe(f));
        if !outer {
            self.in_call.set(false);
        }
        match result {
            Ok(value) => Some(value),
            Err(payload) => {
                log::error!(
                    "fake host: the shell panicked: {}",
                    panic_message(payload.as_ref())
                );
                None
            }
        }
    }

    /// Calls the registered shell (`Shell` methods), refusing a nested
    /// call; `None` when no shell is registered, the call was refused or it
    /// panicked (the shell is restarted then).
    fn call_shell<R>(&self, what: &str, f: impl FnOnce(&mut dyn Shell) -> R) -> Option<R> {
        if self.in_call.get() {
            self.refuse(what);
            return None;
        }
        let mut shell = self.shell.borrow_mut().take()?;
        self.taken.set(true);
        let result = self.run_isolated(|| f(shell.as_mut()));
        self.taken.set(false);
        *self.shell.borrow_mut() = Some(shell);
        match result {
            Some(value) => {
                self.after_call();
                Some(value)
            }
            None => {
                self.restart_after_panic();
                None
            }
        }
    }

    /// What follows a shell call that returned: the stop or the restart
    /// requested during it (by a nested panic or `stop_shell`), otherwise
    /// the events queued during it.
    fn after_call(&self) {
        if self.stop_requested.replace(false) {
            self.stop_shell();
        } else if self.restart_requested.get() {
            self.restart_after_panic();
        } else {
            self.flush_queue();
        }
    }

    /// Runs other shell code (a dispatcher, a selection source, a loop
    /// callback): outside a shell call it counts as one; inside one (on
    /// behalf of a host method the shell called) it runs within it, and a
    /// panic restarts the shell once that call returns.
    fn call_shell_code<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let nested = self.in_call.get();
        match self.run_isolated(f) {
            Some(value) => {
                if !nested {
                    self.after_call();
                }
                Some(value)
            }
            None => {
                self.restart_after_panic();
                None
            }
        }
    }

    /// Queues an event for the shell; delivered at once outside a shell
    /// call, after the running call otherwise.
    fn forward(&self, event: Event) {
        if self.in_call.get() || self.flushing.get() {
            self.queue.borrow_mut().push_back(event);
            return;
        }
        if !self.shell_active() {
            return;
        }
        self.queue.borrow_mut().push_back(event);
        self.flush_queue();
    }

    fn flush_queue(&self) {
        if self.flushing.get() || self.in_call.get() {
            return;
        }
        self.flushing.set(true);
        loop {
            if self.shell.borrow().is_none() {
                self.queue.borrow_mut().clear();
                break;
            }
            let next = self.queue.borrow_mut().pop_front();
            let Some(event) = next else {
                break;
            };
            self.call_shell("event", |shell| shell.event(&event));
        }
        self.flushing.set(false);
    }

    fn restart_after_panic(&self) {
        if self.in_call.get() || self.restarting.get() {
            self.restart_requested.set(true);
            return;
        }
        self.restarting.set(true);
        loop {
            self.restart_requested.set(false);
            self.restart_once();
            if !self.restart_requested.get() {
                break;
            }
        }
        self.restarting.set(false);
    }

    fn restart_once(&self) {
        self.generation.set(self.generation.get() + 1);
        let shell = self.shell.borrow_mut().take();
        let name = self
            .registration
            .borrow_mut()
            .take()
            .map(|r| r.name)
            .unwrap_or_default();
        // Events raised before the restart are stale: the new shell gets a
        // snapshot instead.
        self.queue.borrow_mut().clear();
        self.drop_shell_parts();
        self.drop_shell(shell);
        if !self.embedded() {
            return;
        }

        let mut st = self.state.borrow_mut();
        let policy = st.policy;
        let now = Instant::now();
        st.panics
            .retain(|t| now.saturating_duration_since(*t) <= policy.window);
        st.panics.push(now);
        if st.panics.len() > policy.max_restarts as usize {
            log::error!(
                "fake host: shell {name} panicked {} times within {:?}, it stays down",
                st.panics.len(),
                policy.window
            );
            return;
        }
        st.restarts += 1;
        log::warn!(
            "fake host: shell {name} panicked, restarting it (restart {})",
            st.restarts
        );
        drop(st);
        self.create_and_register();
    }

    /// Drops what the shell registered, the GPU idle first; the lock stays
    /// (its lock screen counts as gone).
    fn drop_shell_parts(&self) {
        if let Some(gpu) = self.gpu.borrow().as_ref() {
            gpu.wait_idle();
        }
        let parts = {
            let mut st = self.state.borrow_mut();
            let parts = std::mem::take(&mut st.parts);
            st.pending_release.clear();
            for output in &mut st.model.outputs {
                output.shell_reserved = Edges::default();
            }
            if let LockState::Locked {
                owner: LockOwner::Shell,
                ..
            } = st.lock
            {
                st.lock = LockState::Locked {
                    owner: LockOwner::Shell,
                    owner_gone: true,
                };
            }
            parts
        };
        // The selections it owns are cancelled.
        for (_, source, _) in &parts.selections {
            let source = source.clone();
            self.run_isolated(move || source.cancelled());
        }
        if self.run_isolated(move || drop(parts)).is_none() {
            log::error!("fake host: dropping the shell's parts panicked");
        }
    }

    fn drop_shell(&self, shell: Option<Box<dyn Shell>>) {
        let Some(shell) = shell else {
            return;
        };
        if let Some(gpu) = self.gpu.borrow().as_ref() {
            gpu.wait_idle();
        }
        if self.run_isolated(move || drop(shell)).is_none() {
            log::error!("fake host: dropping the shell panicked");
        }
    }

    fn create_and_register(&self) {
        let Some(factory) = self.factory.borrow().clone() else {
            return;
        };
        let created = self.run_isolated(move || {
            let shell = factory();
            let registration = shell.registration();
            (shell, registration)
        });
        let Some((shell, registration)) = created else {
            self.restart_after_panic();
            return;
        };
        if !CONTRACT_VERSION.serves(registration.contract) {
            log::error!(
                "fake host: shell {} was built against contract {}.{}, the host implements {}.{}; not registering it",
                registration.name,
                registration.contract.major,
                registration.contract.minor,
                CONTRACT_VERSION.major,
                CONTRACT_VERSION.minor
            );
            self.drop_shell(Some(shell));
            return;
        }
        log::info!(
            "fake host: registering shell {} (contract {}.{}, restarts {})",
            registration.name,
            registration.contract.major,
            registration.contract.minor,
            self.state.borrow().restarts
        );
        self.queue.borrow_mut().clear();
        if let Some(policy) = registration.restart_policy {
            self.state.borrow_mut().policy = policy;
        }
        *self.registration.borrow_mut() = Some(registration);
        *self.shell.borrow_mut() = Some(shell);
        let host: Rc<dyn Host> = Rc::new(ShellHost(self.weak.clone()));
        let snapshot = self.build_snapshot();
        self.call_shell("registered", move |shell| shell.registered(host, snapshot));
    }

    fn stop_shell(&self) {
        if self.in_call.get() {
            self.stop_requested.set(true);
            return;
        }
        self.generation.set(self.generation.get() + 1);
        let mut shell = self.shell.borrow_mut().take();
        if let Some(shell) = shell.as_mut() {
            self.run_isolated(|| shell.unregistering());
        }
        *self.registration.borrow_mut() = None;
        self.queue.borrow_mut().clear();
        self.drop_shell_parts();
        self.drop_shell(shell);
        let factory = self.factory.borrow_mut().take();
        if self.run_isolated(move || drop(factory)).is_none() {
            log::error!("fake host: dropping the shell factory panicked");
        }
    }

    fn build_snapshot(&self) -> Snapshot {
        let st = self.state.borrow();
        let mut s = Snapshot::default();
        s.host = host_info();
        s.restarts = st.restarts;
        s.outputs = st.model.outputs.clone();
        s.workspaces = st.model.workspaces.clone();
        s.windows = st.model.windows.clone();
        s.layers = st.model.layers.clone();
        let mut focus = FocusInfo::default();
        focus.window = st.model.focused_window;
        focus.output = st.model.focused_output;
        focus.workspace = st
            .model
            .focused_output
            .and_then(|o| st.output(o))
            .and_then(|o| o.active_workspace);
        focus.element = st.parts.keyboard_focus;
        focus.history = st.model.focus_history.clone();
        s.focus = focus;
        s.lock = st.lock;
        s.idle = st.idle_state();
        s.tablet = st.model.tablet;
        s.keyboard = st.model.keyboard.clone();
        s.text_input = st.model.text_input.clone();
        s.selections = [SelectionKind::Clipboard, SelectionKind::Primary]
            .into_iter()
            .filter_map(|kind| st.selection(kind))
            .collect();
        s.submap = st.model.submap.clone();
        s
    }

    fn ensure_gpu(&self) -> Result<(), String> {
        if self.gpu.borrow().is_some() {
            return Ok(());
        }
        match Gpu::new() {
            Ok(gpu) => {
                *self.gpu.borrow_mut() = Some(gpu);
                Ok(())
            }
            Err(e) => {
                let mut st = self.state.borrow_mut();
                if !st.device_error_logged {
                    st.device_error_logged = true;
                    log::error!("fake host: no device: {e}");
                }
                Err(e)
            }
        }
    }

    fn set_lock(&self, state: LockState) {
        let old = std::mem::replace(&mut self.state.borrow_mut().lock, state);
        if old != state {
            self.forward(Event::LockChanged(state));
        }
    }

    /// Replaces the shell's elements on an output; grabs and the keyboard
    /// focus of elements that are gone end.
    fn apply_commit(&self, commit: SceneCommit) -> Result<(), HostError> {
        let events;
        {
            let mut st = self.state.borrow_mut();
            if st.output(commit.output).is_none() {
                return Err(HostError::NoSuchOutput(commit.output));
            }
            st.parts.scene.insert(commit.output, commit.elements);
            events = Self::end_stale_focus_and_grabs(&mut st);
        }
        for event in events {
            self.forward(event);
        }
        Ok(())
    }

    /// After elements went (a commit or a removed output): the keyboard
    /// focus of a missing element is cleared and grabs on missing elements
    /// end; returns the `GrabEnded` events to send.
    fn end_stale_focus_and_grabs(st: &mut State) -> Vec<Event> {
        if let Some(focus) = st.parts.keyboard_focus
            && st.element(focus).is_none()
        {
            st.parts.keyboard_focus = None;
        }
        let mut events = Vec::new();
        let grabs = std::mem::take(&mut st.parts.grabs);
        for (grab, element) in grabs {
            if st.element(element).is_some() {
                st.parts.grabs.push((grab, element));
            } else {
                events.push(Event::GrabEnded(grab));
            }
        }
        events
    }

    /// Takes the images the shell returned; an image that replaces an
    /// earlier one with the same id releases the earlier one at the end of
    /// the frame.
    fn apply_images(&self, images: Vec<ShellImage>) {
        let mut st = self.state.borrow_mut();
        for image in images {
            if st.parts.images.insert(image.id, image.clone()).is_some() {
                st.pending_release.insert(image.id);
            }
        }
    }

    /// The images to release after a frame: replaced ones, and those no
    /// element of any output shows (removed from the host).
    fn take_releases(&self) -> Vec<ImageId> {
        let mut st = self.state.borrow_mut();
        let referenced: BTreeSet<ImageId> = st
            .parts
            .scene
            .values()
            .flatten()
            .filter_map(|e| e.image)
            .collect();
        let mut released = std::mem::take(&mut st.pending_release);
        let unreferenced: Vec<ImageId> = st
            .parts
            .images
            .keys()
            .filter(|id| !referenced.contains(id))
            .copied()
            .collect();
        for id in unreferenced {
            st.parts.images.remove(&id);
            released.insert(id);
        }
        released.into_iter().collect()
    }

    /// Idle timeouts that elapsed on the fake clock.
    fn check_idle(&self) {
        let mut events = Vec::new();
        {
            let mut st = self.state.borrow_mut();
            let elapsed = st.clock.saturating_sub(st.last_activity);
            let inhibited = st.idle_state().inhibited;
            for (id, timeout) in &mut st.parts.idle_timeouts {
                if !timeout.idle
                    && elapsed >= timeout.options.timeout
                    && !(timeout.options.respect_inhibitors && inhibited)
                {
                    timeout.idle = true;
                    events.push(Event::IdleTimeout(IdleTimeoutState::new(*id, true)));
                }
            }
        }
        for event in events {
            self.forward(event);
        }
    }

    /// User activity: idle timeouts that were idle report activity.
    fn activity(&self) {
        let mut events = Vec::new();
        {
            let mut st = self.state.borrow_mut();
            st.last_activity = st.clock;
            for (id, timeout) in &mut st.parts.idle_timeouts {
                if timeout.idle {
                    timeout.idle = false;
                    events.push(Event::IdleTimeout(IdleTimeoutState::new(*id, false)));
                }
            }
        }
        for event in events {
            self.forward(event);
        }
    }

    /// What is ready on the loop after polling for up to `wait`.
    fn collect_ready(&self, wait: Duration) -> Ready {
        enum Target {
            Watch(u64, FdInterest),
            Wake(u64),
        }
        let (fds, targets): (Vec<_>, Vec<_>) = {
            let st = self.state.borrow();
            let lp = &st.parts.event_loop;
            let watches = lp
                .watches
                .iter()
                .filter(|(_, w)| w.interest != FdInterest::NONE)
                .map(|(id, w)| ((w.fd, w.interest), Target::Watch(*id, w.interest)));
            let wakes = lp.wakes.iter().filter_map(|(id, w)| match &w.on {
                WakeOn::Readable(fd) => {
                    Some(((fd.as_raw_fd(), FdInterest::READABLE), Target::Wake(*id)))
                }
                WakeOn::At(_) => None,
            });
            watches.chain(wakes).unzip()
        };
        let readiness = event_loop::poll_fds(&fds, wait);
        let mut ready = Ready::default();
        let st = self.state.borrow();
        let lp = &st.parts.event_loop;
        let mono = monotonic_now();
        let mut timers: Vec<(Duration, u64)> = lp
            .timers
            .iter()
            .filter(|(_, t)| t.deadline <= mono)
            .map(|(id, t)| (t.deadline, *id))
            .collect();
        timers.sort();
        ready.timers = timers.into_iter().map(|(_, id)| id).collect();
        let now = Instant::now();
        ready.wakes = lp
            .wakes
            .iter()
            .filter(|(_, w)| matches!(w.on, WakeOn::At(deadline) if deadline <= now))
            .map(|(id, _)| *id)
            .collect();
        for (target, r) in targets.iter().zip(readiness) {
            match target {
                Target::Watch(id, interest) => {
                    let wanted = interest.0
                        | hyperwm_embed::event_loop::FdReadiness::HANGUP.0
                        | hyperwm_embed::event_loop::FdReadiness::ERROR.0;
                    if r.0 & wanted != 0 {
                        ready
                            .watches
                            .push((*id, hyperwm_embed::event_loop::FdReadiness(r.0 & wanted)));
                    }
                }
                Target::Wake(id) => {
                    if r.0 != 0 {
                        ready.wakes.push(*id);
                    }
                }
            }
        }
        ready
    }

    /// The time until the earliest timer or deadline wake.
    fn next_deadline(&self) -> Option<Duration> {
        let st = self.state.borrow();
        let lp = &st.parts.event_loop;
        let mono = monotonic_now();
        let now = Instant::now();
        let timers = lp.timers.values().map(|t| t.deadline.saturating_sub(mono));
        let wakes = lp.wakes.values().filter_map(|w| match w.on {
            WakeOn::At(deadline) => Some(deadline.saturating_duration_since(now)),
            WakeOn::Readable(_) => None,
        });
        timers.chain(wakes).min()
    }

    /// Runs what is ready, each callback as an isolated shell call; returns
    /// how many ran.
    fn run_ready(&self, ready: Ready) -> usize {
        let mut count = 0;
        for id in ready.timers {
            let timer = self.state.borrow_mut().parts.event_loop.timers.remove(&id);
            if let Some(timer) = timer {
                count += 1;
                let callback = timer.callback;
                self.call_shell_code(move || callback());
            }
        }
        for id in ready.wakes {
            let wake = self.state.borrow_mut().parts.event_loop.wakes.remove(&id);
            if let Some(wake) = wake {
                count += 1;
                let f = wake.wake;
                self.call_shell_code(f);
            }
        }
        for (id, readiness) in ready.watches {
            let callback = self
                .state
                .borrow()
                .parts
                .event_loop
                .watches
                .get(&id)
                .map(|w| w.callback.clone());
            if let Some(callback) = callback {
                count += 1;
                self.call_shell_code(move || callback(readiness));
            }
        }
        count
    }
}

impl Drop for Inner {
    /// The last handle went: the shell is stopped as at shutdown (its
    /// object is dropped with the GPU idle, before the device goes).
    fn drop(&mut self) {
        if self.shell.borrow().is_some() {
            self.stop_shell();
        }
    }
}

impl FakeHost {
    /// A fake host with `options`; the Vulkan device is created on first
    /// use (never in degraded mode).
    pub fn new(options: FakeHostOptions) -> FakeHost {
        let mut model = Model::default();
        let mut x = 0.0;
        let mut id = 0;
        for spec in &options.outputs {
            id += 1;
            let mut info = output_info(id, spec, x);
            info.active_workspace = Some(WorkspaceId(id));
            info.focused = id == 1;
            x += info.logical_size.width;
            let mut ws = WorkspaceInfo::default();
            ws.id = WorkspaceId(id);
            ws.name = id.to_string();
            ws.output = Some(info.id);
            ws.visible = true;
            model.workspaces.push(ws);
            model.outputs.push(info);
        }
        for spec in &options.hidden_outputs {
            id += 1;
            let info = output_info(id, spec, x);
            x += info.logical_size.width;
            model.hidden_outputs.push(info);
        }
        model.focused_output = model.outputs.first().map(|o| o.id);
        let state = State {
            calls: Vec::new(),
            model,
            lock: LockState::Unlocked,
            input_layer: Some(SceneLayer::Desktop),
            parts: ShellParts::default(),
            pending_release: BTreeSet::new(),
            restarts: 0,
            panics: Vec::new(),
            policy: options.restart_policy.unwrap_or_default(),
            refused: 0,
            next_id: 0,
            clock: Duration::from_secs(1),
            last_activity: Duration::from_secs(1),
            frames: BTreeMap::new(),
            offered: Vec::new(),
            dispatched: Vec::new(),
            shell_themes: Vec::new(),
            builtins: BUILTIN_DISPATCHERS.iter().map(|s| s.to_string()).collect(),
            executed: Vec::new(),
            device_error_logged: false,
        };
        let inner = Rc::new_cyclic(|weak| Inner {
            options,
            weak: weak.clone(),
            state: RefCell::new(state),
            shell: RefCell::new(None),
            taken: Cell::new(false),
            factory: RefCell::new(None),
            registration: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            in_call: Cell::new(false),
            flushing: Cell::new(false),
            restart_requested: Cell::new(false),
            restarting: Cell::new(false),
            stop_requested: Cell::new(false),
            generation: Cell::new(0),
            gpu: RefCell::new(None),
        });
        FakeHost { inner }
    }

    /// The options it was created with.
    pub fn options(&self) -> &FakeHostOptions {
        &self.inner.options
    }

    pub(crate) fn inner_rc(&self) -> Option<Rc<Inner>> {
        Some(self.inner.clone())
    }

    // ----------------------------------------------------------------- //
    // The shell

    /// Creates a shell with `factory` and registers it with a snapshot of
    /// the models (section 4.4). Refused while a shell call runs; a second
    /// call replaces the factory and registers again only when no shell is
    /// registered.
    pub fn start_shell(&self, factory: ShellFactory) {
        if self.inner.in_call.get() {
            self.inner.refuse("start_shell");
            return;
        }
        if self.inner.shell_active() {
            log::error!("fake host: a shell is already embedded, ignoring the second one");
            return;
        }
        *self.inner.factory.borrow_mut() = Some(factory);
        self.inner.create_and_register();
    }

    /// Unregisters the shell (`Shell::unregistering`) and drops it and what
    /// it registered, as HyperWM does at shutdown (after the running shell
    /// call, inside one).
    pub fn stop_shell(&self) {
        self.inner.stop_shell();
    }

    /// Whether a shell is registered.
    pub fn shell_active(&self) -> bool {
        self.inner.shell_active()
    }

    /// Restarts so far (`Snapshot::restarts` of the next registration).
    pub fn restarts(&self) -> u32 {
        self.inner.state.borrow().restarts
    }

    /// The registered shell's registration.
    pub fn registration(&self) -> Option<Registration> {
        self.inner.registration.borrow().clone()
    }

    /// Calls into the shell that were refused because another one ran.
    pub fn refused_calls(&self) -> u32 {
        self.inner.state.borrow().refused
    }

    // ----------------------------------------------------------------- //
    // Recording

    /// Every host call so far, in order.
    pub fn calls(&self) -> Vec<HostCall> {
        self.inner.state.borrow().calls.clone()
    }

    /// The recorded calls of one method.
    pub fn calls_of(&self, method: &str) -> Vec<HostCall> {
        self.inner
            .state
            .borrow()
            .calls
            .iter()
            .filter(|c| c.method == method)
            .cloned()
            .collect()
    }

    /// Forgets the recorded calls.
    pub fn clear_calls(&self) {
        self.inner.state.borrow_mut().calls.clear();
    }

    /// The built-in dispatches so far (name, argument).
    pub fn dispatched(&self) -> Vec<(String, String)> {
        self.inner.state.borrow().dispatched.clone()
    }

    /// The commands `Host::exec` was asked to run (none is started).
    pub fn executed(&self) -> Vec<String> {
        self.inner.state.borrow().executed.clone()
    }

    /// Input offered so far and the shell's answers.
    pub fn offered(&self) -> Vec<(InputEvent, InputDisposition)> {
        self.inner.state.borrow().offered.clone()
    }

    // ----------------------------------------------------------------- //
    // The models

    /// A copy of the models.
    pub fn model(&self) -> Model {
        self.inner.state.borrow().model.clone()
    }

    /// Edits the models without telling the shell (use the methods below,
    /// or [`FakeHost::push_event`], to report a change).
    pub fn edit_model<R>(&self, f: impl FnOnce(&mut Model) -> R) -> R {
        f(&mut self.inner.state.borrow_mut().model)
    }

    /// Adds a built-in dispatcher (it succeeds and is recorded).
    pub fn add_builtin_dispatcher(&self, name: &str) {
        self.inner
            .state
            .borrow_mut()
            .builtins
            .insert(name.to_string());
    }

    /// Maps a window (`WindowOpened`).
    pub fn add_window(&self, mut window: WindowInfo) {
        {
            let mut st = self.inner.state.borrow_mut();
            window.focus_history_index = st
                .model
                .focus_history
                .iter()
                .position(|w| *w == window.id)
                .and_then(|i| u32::try_from(i).ok());
            st.model.windows.push(window.clone());
        }
        self.inner.forward(Event::WindowOpened(window));
    }

    /// Changes a window (`WindowChanged`); adds it when unknown.
    pub fn change_window(&self, window: WindowInfo) {
        {
            let mut st = self.inner.state.borrow_mut();
            match st.model.windows.iter_mut().find(|w| w.id == window.id) {
                Some(w) => *w = window.clone(),
                None => st.model.windows.push(window.clone()),
            }
        }
        self.inner.forward(Event::WindowChanged(window));
    }

    /// Closes a window (`WindowClosed`; `WindowFocused(None)` first when it
    /// had the focus).
    pub fn remove_window(&self, window: WindowId) {
        let had_focus = {
            let mut st = self.inner.state.borrow_mut();
            st.model.windows.retain(|w| w.id != window);
            st.model.focus_history.retain(|w| *w != window);
            st.model.update_focus_history_indices();
            let had = st.model.focused_window == Some(window);
            if had {
                st.model.focused_window = None;
            }
            had
        };
        if had_focus {
            self.inner.forward(Event::WindowFocused(None));
        }
        self.inner.forward(Event::WindowClosed(window));
    }

    /// Focuses a window, or none (`WindowFocused`); a window taking the
    /// focus takes the keyboard from the shell's element.
    ///
    /// The model's `focus_history` and every window's
    /// `WindowInfo::focus_history_index` follow (0: the most recently
    /// focused). Like HyperWM, only `WindowFocused` is sent: the index is
    /// part of the next `WindowInfo` the shell reads, not a `WindowChanged`.
    pub fn focus_window(&self, window: Option<WindowId>) {
        {
            let mut st = self.inner.state.borrow_mut();
            st.model.focused_window = window;
            if let Some(w) = window {
                st.model.focus_history.retain(|h| *h != w);
                st.model.focus_history.insert(0, w);
                st.parts.keyboard_focus = None;
            }
            st.model.update_focus_history_indices();
        }
        self.inner.forward(Event::WindowFocused(window));
    }

    /// Connects a listed output (`OutputAdded`); returns its id.
    pub fn add_output(&self, spec: &OutputSpec) -> OutputId {
        let info = {
            let mut st = self.inner.state.borrow_mut();
            let id = st
                .model
                .outputs
                .iter()
                .chain(&st.model.hidden_outputs)
                .map(|o| o.id.0)
                .max()
                .unwrap_or(0)
                + 1;
            let x = st
                .model
                .outputs
                .iter()
                .chain(&st.model.hidden_outputs)
                .map(|o| o.position.x + o.logical_size.width)
                .fold(0.0, f64::max);
            let info = output_info(id, spec, x);
            st.model.outputs.push(info.clone());
            info
        };
        let id = info.id;
        self.inner.forward(Event::OutputAdded(info));
        id
    }

    /// Disconnects a listed output (`OutputRemoved`); the shell's elements
    /// and its per-output settings there go, like after a commit the
    /// keyboard focus of a removed element is cleared and its grabs end
    /// (`GrabEnded`), and the output's workspaces move to the first
    /// remaining output (`WorkspaceChanged`, hidden there), which also takes
    /// the output focus (`OutputFocused`) when the removed one had it.
    pub fn remove_output(&self, output: OutputId) {
        let mut events = Vec::new();
        {
            let mut st = self.inner.state.borrow_mut();
            let before = st.model.outputs.len();
            st.model.outputs.retain(|o| o.id != output);
            if before == st.model.outputs.len() {
                return;
            }
            st.parts.scene.remove(&output);
            st.parts.gamma.remove(&output);
            st.parts.ctm.remove(&output);
            st.parts.output_styles.remove(&output);
            st.parts.overlays.remove(&output);
            st.frames.remove(&output);
            let grabs = Inner::end_stale_focus_and_grabs(&mut st);
            let fallback = st.model.outputs.first().map(|o| o.id);
            let mut moved = Vec::new();
            for workspace in &mut st.model.workspaces {
                if workspace.output == Some(output) {
                    workspace.output = fallback;
                    workspace.visible = false;
                    moved.push(Event::WorkspaceChanged(workspace.clone()));
                }
            }
            events.push(Event::OutputRemoved(output));
            events.extend(grabs);
            events.extend(moved);
            if st.model.focused_output == Some(output) {
                st.model.focused_output = fallback;
                if let Some(fallback) = fallback {
                    events.push(Event::OutputFocused(fallback));
                }
            }
        }
        for event in events {
            self.inner.forward(event);
        }
    }

    /// Sets the keyboard (`KeyboardChanged` when there is one).
    pub fn set_keyboard(&self, keyboard: Option<KeyboardState>) {
        self.inner.state.borrow_mut().model.keyboard = keyboard.clone();
        if let Some(keyboard) = keyboard {
            self.inner.forward(Event::KeyboardChanged(keyboard));
        }
    }

    /// Sets the focused text field (`TextInputChanged`).
    pub fn set_text_input(&self, text_input: Option<TextInputState>) {
        self.inner.state.borrow_mut().model.text_input = text_input.clone();
        self.inner.forward(Event::TextInputChanged(text_input));
    }

    /// A client takes a selection (`SelectionChanged`); a shell source of
    /// that kind is cancelled.
    pub fn set_client_selection(&self, selection: ClientSelection) {
        let kind = selection.kind;
        let replaced = {
            let mut st = self.inner.state.borrow_mut();
            st.model.client_selections.retain(|s| s.kind != kind);
            st.model.client_selections.push(selection);
            let (shell, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut st.parts.selections)
                .into_iter()
                .partition(|(k, _, _)| *k == kind);
            st.parts.selections = rest;
            shell
        };
        for (_, source, _) in replaced {
            self.inner.call_shell_code(move || source.cancelled());
        }
        self.inner.forward(Event::SelectionChanged(kind));
    }

    /// Sets the session lock (`LockChanged` when it changed), as a client
    /// locking through ext-session-lock-v1 or a session started locked.
    pub fn set_lock_state(&self, state: LockState) {
        self.inner.set_lock(state);
    }

    /// Sets what `Host::input_layer_at` answers at every position (contract
    /// 1.7): the lowest scene layer whose elements take input, as a client's
    /// window or layer-shell surface over the shell covers the layers below
    /// it; `None` while the compositor's own interface takes input. A new
    /// fake host answers `Some(SceneLayer::Desktop)`: nothing covers the
    /// shell. The query is not recorded: the shell asks on every pointer
    /// event.
    pub fn set_input_layer(&self, layer: Option<SceneLayer>) {
        self.inner.state.borrow_mut().input_layer = layer;
    }

    /// Sets tablet mode and orientation (`TabletModeChanged` when changed).
    pub fn set_tablet_mode(&self, tablet: TabletModeState) {
        let changed =
            std::mem::replace(&mut self.inner.state.borrow_mut().model.tablet, tablet) != tablet;
        if changed {
            self.inner.forward(Event::TabletModeChanged(tablet));
        }
    }

    /// Ends a grab of the shell (`GrabEnded`), as a click outside does.
    pub fn end_grab(&self, grab: GrabId) {
        let found = {
            let mut st = self.inner.state.borrow_mut();
            let before = st.parts.grabs.len();
            st.parts.grabs.retain(|(g, _)| *g != grab);
            before != st.parts.grabs.len()
        };
        if found {
            self.inner.forward(Event::GrabEnded(grab));
        }
    }

    // ----------------------------------------------------------------- //
    // Driving

    /// Delivers an event to the shell: at once, or after the running shell
    /// call (queued in order).
    pub fn push_event(&self, event: Event) {
        self.inner.forward(event);
    }

    /// Offers input to the shell first, as HyperWM does before key bindings
    /// and clients; counts as user activity. `Pass` when no shell is
    /// registered, the shell panicked, or a shell call runs (refused).
    pub fn offer_input(&self, event: InputEvent) -> InputDisposition {
        if self.inner.in_call.get() {
            self.inner.refuse("input");
            return InputDisposition::Pass;
        }
        if let InputEvent::PointerMotion { position, .. } = &event {
            self.inner.state.borrow_mut().model.cursor = *position;
        }
        self.inner.activity();
        let disposition = self
            .inner
            .call_shell("input", |shell| shell.input(&event))
            .unwrap_or(InputDisposition::Pass);
        self.inner
            .state
            .borrow_mut()
            .offered
            .push((event, disposition));
        disposition
    }

    /// Runs a dispatcher as a key binding does (outside a shell call): a
    /// shell dispatcher as an isolated shell call, a built-in recorded.
    pub fn run_dispatcher(&self, name: &str, argument: &str) -> DispatchResult {
        if self.inner.in_call.get() {
            self.inner.refuse("dispatcher");
            return Err("a call into the shell runs".into());
        }
        Host::dispatch(&*self.inner, name, argument)
    }

    /// Advances the fake clock (frames' predicted presentation, idle
    /// timeouts).
    pub fn advance_clock(&self, by: Duration) {
        self.inner.state.borrow_mut().clock += by;
        self.inner.check_idle();
    }

    /// The fake clock (`CLOCK_MONOTONIC` as the frames see it).
    pub fn clock(&self) -> Duration {
        self.inner.state.borrow().clock
    }

    /// Whether a frame of `output` was asked for (`schedule_frame`, or
    /// `needs_frame`) and not made yet.
    pub fn frame_pending(&self, output: OutputId) -> bool {
        self.inner
            .state
            .borrow()
            .frames
            .get(&output)
            .is_some_and(|f| f.pending)
    }

    /// Makes one frame of `output` (section 4.2): `Shell::render` (when the
    /// shell draws its scene), the images and the commit it returns, the
    /// images read back after their sync, the composition into the
    /// output's pixels ([`FakeHost::pixels`]), then `Presented` and the
    /// `ImageReleased` of replaced or unused images.
    pub fn frame(&self, output: OutputId) -> Result<FrameInfo, FrameError> {
        let inner = &self.inner;
        if inner.options.degraded {
            return Err(FrameError::Degraded);
        }
        if inner.in_call.get() {
            inner.refuse("render");
            return Err(FrameError::InShellCall);
        }
        let info = inner
            .state
            .borrow()
            .output(output)
            .cloned()
            .ok_or(FrameError::NoSuchOutput(output))?;
        inner.ensure_gpu().map_err(FrameError::Device)?;

        let refresh = refresh_interval(&info);
        let (sequence, clock) = {
            let mut st = inner.state.borrow_mut();
            let clock = st.clock;
            let frame = st.frames.entry(output).or_default();
            frame.sequence += 1;
            frame.pending = false;
            (frame.sequence, clock)
        };
        let size_px = info
            .mode
            .map_or((0, 0), |m| (m.width.max(0) as u32, m.height.max(0) as u32));
        let mut ctx = FrameContext::default();
        ctx.output = output;
        ctx.sequence = sequence;
        ctx.predicted_presentation = clock + refresh;
        ctx.refresh_interval = refresh;
        ctx.size_px = size_px;
        ctx.scale = info.scale;
        ctx.transform = info.transform;
        ctx.target_color = info.color;

        let draws_scene = inner
            .registration
            .borrow()
            .as_ref()
            .is_some_and(|r| r.features.scene);
        let mut rendered = false;
        let mut needs_frame = false;
        let generation = inner.generation.get();
        if draws_scene
            && inner.shell_active()
            && let Some(outcome) = inner.call_shell("render", |shell| shell.render(&ctx))
        {
            // A stop or a restart during the call dropped the shell object
            // that answered, and with it its images: its outcome is stale,
            // and the frame shows what the current shell registered.
            if inner.generation.get() != generation {
                log::warn!(
                    "fake host: the shell went during its render call; its outcome is dropped"
                );
                drop(outcome);
            } else {
                rendered = true;
                needs_frame = outcome.needs_frame;
                inner.apply_images(outcome.images);
                if let Some(commit) = outcome.commit
                    && let Err(e) = inner.apply_commit(commit)
                {
                    log::error!("fake host: the shell's commit was refused: {e}");
                }
            }
        }

        // What is drawn, back to front.
        let (elements, images) = {
            let st = inner.state.borrow();
            let locked = st.lock.is_locked();
            let mut elements: Vec<(usize, Element)> = st
                .parts
                .scene
                .get(&output)
                .map(|list| {
                    list.iter()
                        .enumerate()
                        .filter(|(_, e)| e.visible && e.role != ElementRole::OverviewBackground)
                        .filter(|(_, e)| !locked || e.lock_screen)
                        .filter(|(_, e)| {
                            e.image.is_some_and(|id| st.parts.images.contains_key(&id))
                        })
                        .map(|(i, e)| (i, e.clone()))
                        .collect()
                })
                .unwrap_or_default();
            elements.sort_by_key(|(i, e)| (e.layer, e.z, *i));
            let mut images: Vec<ShellImage> = Vec::new();
            for (_, e) in &elements {
                let id = e.image.unwrap_or_default();
                if !images.iter().any(|i| i.id == id)
                    && let Some(image) = st.parts.images.get(&id)
                {
                    images.push(image.clone());
                }
            }
            (elements, images)
        };
        let pictures = {
            let gpu = inner.gpu.borrow();
            let gpu = gpu
                .as_ref()
                .ok_or_else(|| FrameError::Device("no device".into()))?;
            let refs: Vec<&ShellImage> = images.iter().collect();
            gpu.read_images(&refs).map_err(FrameError::Device)?
        };

        let (w, h) = size_px;
        let mut target = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize) * (h as usize) {
            target.extend_from_slice(&inner.options.background);
        }
        let mut drawn = 0;
        for (_, e) in &elements {
            let id = e.image.unwrap_or_default();
            let Some(Some(picture)) = images.iter().position(|i| i.id == id).map(|i| &pictures[i])
            else {
                continue;
            };
            let Some(src) =
                blend::source_rect(picture, e.source.map(|s| (s.x, s.y, s.width, s.height)))
            else {
                continue;
            };
            let draw = blend::Draw {
                picture,
                dst: blend::PixelBox::from_logical(
                    e.rect.x,
                    e.rect.y,
                    e.rect.width,
                    e.rect.height,
                    info.scale,
                ),
                src,
                clip: e.clip.map(|c| {
                    blend::PixelBox::from_logical(c.x, c.y, c.width, c.height, info.scale)
                }),
                opacity: blend::opacity8(e.opacity),
            };
            blend::draw_over(&mut target, w, h, &draw);
            drawn += 1;
        }
        {
            let mut st = inner.state.borrow_mut();
            let frame = st.frames.entry(output).or_default();
            frame.pixels = Some(Picture {
                width: w,
                height: h,
                rgba: target,
            });
            if needs_frame {
                frame.pending = true;
            }
        }

        let mut presentation = Presentation::default();
        presentation.output = output;
        presentation.sequence = sequence;
        presentation.time = clock + refresh;
        presentation.refresh = refresh;
        presentation.vsync = true;
        inner.forward(Event::Presented(presentation));
        for id in inner.take_releases() {
            inner.forward(Event::ImageReleased(id));
        }
        Ok(FrameInfo {
            sequence,
            rendered,
            needs_frame,
            drawn,
        })
    }

    /// Makes a frame of every output with one pending; returns how many.
    pub fn run_pending_frames(&self) -> Result<usize, FrameError> {
        let pending: Vec<OutputId> = self
            .inner
            .state
            .borrow()
            .frames
            .iter()
            .filter(|(_, f)| f.pending)
            .map(|(id, _)| *id)
            .collect();
        for output in &pending {
            self.frame(*output)?;
        }
        Ok(pending.len())
    }

    // ----------------------------------------------------------------- //
    // The event loop

    /// One iteration of the fake host's event loop: waits up to `timeout`
    /// for a watched descriptor, a due timer or a wake, then runs every
    /// ready callback, each as an isolated shell call (due timers by
    /// deadline, deadline wakes, descriptor watches, readable wakes).
    /// Returns how many ran; 0 when the timeout passed with nothing ready,
    /// or when a shell call runs (refused).
    pub fn run_loop(&self, timeout: Duration) -> usize {
        let inner = &self.inner;
        if inner.in_call.get() {
            inner.refuse("run_loop");
            return 0;
        }
        let start = Instant::now();
        loop {
            let ready = inner.collect_ready(Duration::ZERO);
            if !ready.is_empty() {
                return inner.run_ready(ready);
            }
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return 0;
            }
            let mut wait = timeout - elapsed;
            if let Some(next) = inner.next_deadline() {
                wait = wait.min(next);
            }
            let ready = inner.collect_ready(wait);
            if !ready.is_empty() {
                return inner.run_ready(ready);
            }
        }
    }

    /// Calls `wake` once when `fd` is readable (on the next `run_loop`
    /// iteration when it already is), as an isolated shell call; dropping
    /// the returned value cancels it. The host waits on a duplicate of the
    /// descriptor, so the caller keeps its own. Works in both modes (the
    /// `LoopDriver` a degraded host's tests give the backend).
    pub fn when_readable(&self, fd: BorrowedFd<'_>, wake: Box<dyn FnOnce()>) -> Box<dyn Any> {
        let on = match fd.try_clone_to_owned() {
            Ok(fd) => WakeOn::Readable(fd),
            Err(e) => {
                // A wake is never dropped: it runs on the next iteration.
                log::error!("fake host: cannot duplicate a descriptor to wait on: {e}");
                WakeOn::At(Instant::now())
            }
        };
        self.add_wake(on, wake)
    }

    /// Calls `wake` once at `deadline` (on the next `run_loop` iteration
    /// when it passed), as an isolated shell call; dropping the returned
    /// value cancels it.
    pub fn at(&self, deadline: Instant, wake: Box<dyn FnOnce()>) -> Box<dyn Any> {
        self.add_wake(WakeOn::At(deadline), wake)
    }

    fn add_wake(&self, on: WakeOn, wake: Box<dyn FnOnce()>) -> Box<dyn Any> {
        let id = {
            let mut st = self.inner.state.borrow_mut();
            let id = st.next_id();
            st.parts.event_loop.wakes.insert(id, Wake { on, wake });
            id
        };
        Box::new(LoopWait {
            inner: Rc::downgrade(&self.inner),
            id,
        })
    }

    /// What is armed on the loop: descriptor watches, timers, wakes.
    pub fn armed(&self) -> (usize, usize, usize) {
        let st = self.inner.state.borrow();
        let lp = &st.parts.event_loop;
        (lp.watches.len(), lp.timers.len(), lp.wakes.len())
    }

    // ----------------------------------------------------------------- //
    // The device

    /// The device (created now if needed); `None` when degraded or when no
    /// device can be created.
    pub fn vulkan_context(&self) -> Option<hyperwm_vulkan::Context> {
        if self.inner.options.degraded || self.inner.ensure_gpu().is_err() {
            return None;
        }
        self.inner.gpu.borrow().as_ref().map(|g| g.context.clone())
    }

    /// Creates an image on the fake host's device filled with `bytes`
    /// (tightly packed pixels of `format`), for tests that hand the host a
    /// [`ShellImage`] themselves.
    pub fn create_test_image(
        &self,
        format: vk::Format,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<TestImage, String> {
        if self.inner.options.degraded {
            return Err("the fake host is degraded".into());
        }
        self.inner.ensure_gpu()?;
        let gpu = self.inner.gpu.borrow();
        let gpu = gpu.as_ref().ok_or("no device")?;
        TestImage::new(gpu, format, width, height, bytes)
    }

    // ----------------------------------------------------------------- //
    // What the shell set

    /// The shell's elements on `output` as last committed.
    pub fn scene(&self, output: OutputId) -> Vec<Element> {
        self.inner
            .state
            .borrow()
            .parts
            .scene
            .get(&output)
            .cloned()
            .unwrap_or_default()
    }

    /// The images the host holds (shown by an element, or replaced and not
    /// released yet).
    pub fn images(&self) -> Vec<ImageId> {
        self.inner
            .state
            .borrow()
            .parts
            .images
            .keys()
            .copied()
            .collect()
    }

    /// The last frame of `output` (premultiplied RGBA8).
    pub fn pixels(&self, output: OutputId) -> Option<Picture> {
        self.inner
            .state
            .borrow()
            .frames
            .get(&output)
            .and_then(|f| f.pixels.clone())
    }

    /// The element holding the keyboard focus.
    pub fn keyboard_focus(&self) -> Option<ElementId> {
        self.inner.state.borrow().parts.keyboard_focus
    }

    /// The cursor shape the shell set.
    pub fn cursor_shape(&self) -> CursorShape {
        self.inner.state.borrow().parts.cursor_shape
    }

    /// The shell's grabs.
    pub fn grabs(&self) -> Vec<(GrabId, ElementId)> {
        self.inner.state.borrow().parts.grabs.clone()
    }

    /// The names of the shell's dispatchers.
    pub fn dispatchers(&self) -> Vec<String> {
        self.inner
            .state
            .borrow()
            .parts
            .dispatchers
            .keys()
            .cloned()
            .collect()
    }

    /// The gamma ramp the shell set on `output`.
    pub fn gamma(&self, output: OutputId) -> Option<GammaRamp> {
        self.inner.state.borrow().parts.gamma.get(&output).cloned()
    }

    /// The colour transform matrix the shell set on `output`.
    pub fn ctm(&self, output: OutputId) -> Option<Ctm> {
        self.inner.state.borrow().parts.ctm.get(&output).copied()
    }

    /// The output style the shell set on `output`.
    pub fn output_style(&self, output: OutputId) -> Option<OutputStyle> {
        self.inner
            .state
            .borrow()
            .parts
            .output_styles
            .get(&output)
            .copied()
    }

    /// Whether the shell shows an overlay on `output`.
    pub fn shell_overlay(&self, output: OutputId) -> bool {
        self.inner.state.borrow().parts.overlays.contains(&output)
    }

    /// The theme the registered shell handed the overview with
    /// `Host::set_shell_theme` (contract 1.10); `None` before it did, after
    /// the shell object is gone, or while
    /// [`FakeHostOptions::without_shell_theme`] is set.
    pub fn shell_theme(&self) -> Option<ShellTheme> {
        self.inner.state.borrow().parts.shell_theme.clone()
    }

    /// Every theme the shell handed the overview that differed from the one
    /// before it (like HyperWM, which ignores a repeated theme), in order,
    /// across shell objects. Every call, repeated or not, is in
    /// [`FakeHost::calls_of`] as `set_shell_theme`.
    pub fn shell_themes(&self) -> Vec<ShellTheme> {
        self.inner.state.borrow().shell_themes.clone()
    }

    /// The shell's idle timeouts and whether each is idle.
    pub fn idle_timeouts(&self) -> Vec<(IdleTimeoutId, bool)> {
        self.inner
            .state
            .borrow()
            .parts
            .idle_timeouts
            .iter()
            .map(|(id, t)| (*id, t.idle))
            .collect()
    }

    /// The windows whose textures the shell watches.
    pub fn watched_textures(&self) -> Vec<WindowId> {
        self.inner
            .state
            .borrow()
            .parts
            .watched_textures
            .iter()
            .copied()
            .collect()
    }

    /// The window transforms the shell set.
    pub fn window_transforms(&self) -> Vec<(WindowId, WindowTransform)> {
        self.inner
            .state
            .borrow()
            .parts
            .transforms
            .iter()
            .map(|(id, t)| (*id, *t))
            .collect()
    }
}
