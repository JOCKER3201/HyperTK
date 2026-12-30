//! HyperTK, no upstream counterpart: the compositor's services in process,
//! for a shell embedded in HyperWM (`docs/EMBEDDED.md`, section 6).
//!
//! [`Compositor`] is the main-thread service that takes the place of
//! HyperWM's IPC (`hypertk-svc-hyperwm`) and of the client protocols of
//! `hypertk-svc-wayland` (foreign toplevels, idle notify and inhibit, gamma
//! and CTM, data control, input method) when the shell runs inside the
//! compositor. It keeps a model of the compositor's state, current from the
//! registration [`Snapshot`] and the [`Event`]s the embedded backend forwards
//! ([`Compositor::handle_event`]), hands out subscriptions to its changes, and
//! wraps the [`Host`] calls with the fallbacks of `docs/EMBEDDED.md` section
//! 6.4 (a call the host answers with [`HostError::NotSupported`] is logged once
//! per method and the service degrades as that table says).
//!
//! Threading: everything is `!Send` and lives on the compositor's thread,
//! like the [`Host`] it wraps.

#![deny(unsafe_code)]

mod model;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::subscription::Subscription;
pub use hyperwm_embed;
use hyperwm_embed::clipboard::{SelectionInfo, SelectionKind, SelectionSource};
use hyperwm_embed::color::{Ctm, GammaRamp};
use hyperwm_embed::dispatch::{DispatchResult, DispatcherFn};
use hyperwm_embed::effects::WindowTransform;
use hyperwm_embed::event_loop::{FdCallback, FdInterest, TimerCallback};
use hyperwm_embed::geometry::{Edges, Point, Rect};
use hyperwm_embed::idle::{IdleState, IdleTimeoutOptions};
use hyperwm_embed::input::{CursorShape, GrabKind};
use hyperwm_embed::keyboard::{HeldModifiers, KeyboardState};
use hyperwm_embed::layer::LayerInfo;
use hyperwm_embed::lock::LockState;
use hyperwm_embed::output::OutputInfo;
use hyperwm_embed::overview::OutputStyle;
use hyperwm_embed::render::{VulkanDevice, WindowTexture};
use hyperwm_embed::scene::SceneCommit;
use hyperwm_embed::snapshot::HostInfo;
use hyperwm_embed::tablet::TabletModeState;
use hyperwm_embed::text_input::{Preedit, TextInputState};
use hyperwm_embed::window::{FullscreenMode, WindowInfo};
use hyperwm_embed::workspace::WorkspaceInfo;
use hyperwm_embed::{
    EffectId, ElementId, Event, FdWatchId, GrabId, Host, HostError, IdleTimeoutId, InhibitorId,
    OutputId, Snapshot, TimerId, WindowId, WorkspaceId,
};
use model::Model;

/// What changed in the model ([`Compositor::subscribe`]); one value per
/// event that changed it.
// The variants are the frozen API: the event is carried by value, as the contract's.
#[allow(clippy::large_enum_variant)]
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// The model was replaced from a snapshot (registration, re-registration).
    Reset,
    /// An event of the compositor changed the model (or is only forwarded:
    /// overview, navigation, home, bell, custom events).
    Event(Event),
}

/// One window, as the shell's toplevel models read it (section 6.2).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// The contract's description of the window.
    pub info: WindowInfo,
}

impl Window {
    /// The window's id.
    pub fn id(&self) -> WindowId {
        self.info.id
    }

    /// The app id (`org.gnome.Nautilus`).
    pub fn app_id(&self) -> &str {
        &self.info.app_id
    }

    /// The title.
    pub fn title(&self) -> &str {
        &self.info.title
    }

    /// The client's process id (0 when unknown).
    pub fn pid(&self) -> i32 {
        self.info.pid
    }

    /// The workspace the window is on.
    pub fn workspace(&self) -> WorkspaceId {
        self.info.workspace
    }

    /// The output the window is on.
    pub fn output(&self) -> Option<OutputId> {
        self.info.output
    }

    /// Position and size in the compositor's logical space.
    pub fn geometry(&self) -> Rect {
        self.info.geometry
    }

    /// Whether the window is fullscreen.
    pub fn fullscreen(&self) -> bool {
        self.info.fullscreen == FullscreenMode::Fullscreen
    }

    /// Whether the window is maximized.
    pub fn maximized(&self) -> bool {
        self.info.fullscreen == FullscreenMode::Maximized
    }

    /// Whether the shell minimized the window.
    pub fn minimized(&self) -> bool {
        self.info.minimized
    }

    /// Whether the window asks for attention.
    pub fn urgent(&self) -> bool {
        self.info.urgent
    }

    /// Whether HyperWM keeps the window in the background (contract 1.5,
    /// `WindowInfo::background`; false until HyperWM fills it, section 6.2).
    pub fn background(&self) -> bool {
        self.info.background
    }

    /// Place in the focus history (0: the focused window).
    pub fn focus_history_index(&self) -> Option<u32> {
        self.info.focus_history_index
    }
}

/// What every call of a detached service fails with.
const DETACHED: &str = "the compositor service is detached";

/// A subscriber; the list and the delivery in progress both hold it.
type Subscriber = Rc<RefCell<dyn FnMut(&Change)>>;

struct Inner {
    host: Option<Rc<dyn Host>>,
    snapshot: RefCell<Snapshot>,
    model: RefCell<Model>,
    subscribers: RefCell<Vec<(u64, Subscriber)>>,
    next_subscriber: Cell<u64>,
    /// Changes waiting for their turn: a subscriber that feeds an event back
    /// does not overtake the changes that are being delivered.
    queue: RefCell<VecDeque<Change>>,
    delivering: Cell<bool>,
    /// `NotSupported` answers by method (the log-once counter).
    not_supported: RefCell<HashMap<&'static str, u32>>,
}

/// Clears the delivery flag when the delivery ends, a panic of a subscriber
/// included.
struct Delivering<'a>(&'a Cell<bool>);

impl Drop for Delivering<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Inner {
    fn new(host: Option<Rc<dyn Host>>, snapshot: Snapshot) -> Inner {
        Inner {
            host,
            model: RefCell::new(Model::from_snapshot(&snapshot)),
            snapshot: RefCell::new(snapshot),
            subscribers: RefCell::new(Vec::new()),
            next_subscriber: Cell::new(0),
            queue: RefCell::new(VecDeque::new()),
            delivering: Cell::new(false),
            not_supported: RefCell::new(HashMap::new()),
        }
    }

    /// Calls the subscribers, in subscription order, with `change` and the
    /// changes queued meanwhile. A subscriber may query, subscribe and
    /// unsubscribe (itself too) while it is called.
    fn notify(&self, change: Change) {
        self.queue.borrow_mut().push_back(change);
        if self.delivering.replace(true) {
            return;
        }
        let _guard = Delivering(&self.delivering);
        loop {
            let Some(change) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            // A copy of the list, so that callbacks may change the list.
            let entries: Vec<_> = self.subscribers.borrow().clone();
            for (id, callback) in entries {
                if !self
                    .subscribers
                    .borrow()
                    .iter()
                    .any(|(entry, _)| *entry == id)
                {
                    continue;
                }
                match callback.try_borrow_mut() {
                    Ok(mut callback) => (*callback)(&change),
                    Err(_) => log::warn!("a subscriber was re-entered; skipped"),
                }
            }
        }
    }

    fn note_not_supported(&self, method: &'static str) {
        let mut counts = self.not_supported.borrow_mut();
        let count = counts.entry(method).or_insert(0);
        *count += 1;
        if *count == 1 {
            log::info!(
                "the compositor does not support {method}; the shell degrades \
                 (docs/EMBEDDED.md section 6.4)"
            );
        }
    }
}

/// The compositor's services in process (crate documentation).
///
/// Queries answer from the model (section 6.1); every [`Host`] call has a
/// typed wrapper with the fallbacks of section 6.4 (a `NotSupported` answer
/// is logged once per method, at info, counted and returned to the caller).
#[derive(Clone)]
pub struct Compositor {
    inner: Rc<Inner>,
}

impl Compositor {
    /// A service over `host`, starting from `snapshot` (the registration's).
    pub fn new(host: Rc<dyn Host>, snapshot: Snapshot) -> Compositor {
        Compositor {
            inner: Rc::new(Inner::new(Some(host), snapshot)),
        }
    }

    /// A service without a host: every query answers empty and every call
    /// fails with [`HostError::Failed`] (tests, and the time after the embedding
    /// shut down).
    pub fn detached() -> Compositor {
        Compositor {
            inner: Rc::new(Inner::new(None, Snapshot::default())),
        }
    }

    /// The host, while one is attached.
    pub fn host(&self) -> Option<Rc<dyn Host>> {
        self.inner.host.clone()
    }

    /// The snapshot the model started from (section 6.1).
    pub fn snapshot(&self) -> Snapshot {
        self.inner.snapshot.borrow().clone()
    }

    /// Replaces the model with a new snapshot (the shell registered again
    /// after a restart) and notifies the subscribers with [`Change::Reset`].
    pub fn reset(&self, snapshot: Snapshot) {
        *self.inner.model.borrow_mut() = Model::from_snapshot(&snapshot);
        *self.inner.snapshot.borrow_mut() = snapshot;
        self.inner.notify(Change::Reset);
    }

    /// Applies an event of the compositor to the model and notifies the
    /// subscribers (section 6.1), with [`Change::Event`] for every event this
    /// version knows (those that change nothing in the model too: overview,
    /// navigation, bell, custom, idle timeouts). Events of a newer contract
    /// that this version does not know are ignored.
    pub fn handle_event(&self, event: &Event) {
        // The event names only the kind of a selection; the host knows the rest.
        let selection = match event {
            Event::SelectionChanged(kind) => Some(
                self.inner
                    .host
                    .as_ref()
                    .and_then(|host| host.selection(*kind)),
            ),
            _ => None,
        };
        let known = self
            .inner
            .model
            .borrow_mut()
            .apply(event, selection.flatten());
        if known && matches!(event, Event::WindowOpened(_) | Event::WindowFocused(_)) {
            // Events carry no stacking order; opening and focusing are what
            // re-stack, so the host's order is read again (no borrow is held).
            if let Some(host) = &self.inner.host {
                let order: Vec<WindowId> = host.windows().iter().map(|w| w.id).collect();
                self.inner.model.borrow_mut().restack(&order);
            }
        }
        if known {
            self.inner.notify(Change::Event(event.clone()));
        }
    }

    /// Calls `callback` with every change from now on, until the
    /// subscription drops. Callbacks run in subscription order; one may query
    /// the service and unsubscribe while it runs.
    pub fn subscribe(&self, callback: impl FnMut(&Change) + 'static) -> Subscription {
        let id = self.inner.next_subscriber.get();
        self.inner.next_subscriber.set(id + 1);
        self.inner
            .subscribers
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                // Take the entry out inside the borrow and drop it after the
                // borrow ends: the callback may own subscriptions of this
                // service, whose own unsubscribing borrows the list again.
                let removed = {
                    let mut subscribers = inner.subscribers.borrow_mut();
                    subscribers
                        .iter()
                        .position(|(entry, _)| *entry == id)
                        .map(|index| subscribers.remove(index))
                };
                drop(removed);
            }
        })
    }

    // ------------------------------------------------------------------ //
    // Queries (section 6.1)

    /// The outputs the compositor lists, in its order.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.inner.model.borrow().outputs.clone()
    }

    /// One output.
    pub fn output(&self, output: OutputId) -> Option<OutputInfo> {
        self.inner.model.borrow().output(output).cloned()
    }

    /// The focused output.
    pub fn focused_output(&self) -> Option<OutputId> {
        self.inner.model.borrow().focused_output
    }

    /// Whether the output shows its home (`OutputInfo::home`, kept current
    /// from `Event::Home`: set from the start of the way under the desktop,
    /// cleared from the start of the way back).
    pub fn is_home(&self, output: OutputId) -> bool {
        self.inner
            .model
            .borrow()
            .output(output)
            .is_some_and(|o| o.home)
    }

    /// Workspaces, special ones included.
    pub fn workspaces(&self) -> Vec<WorkspaceInfo> {
        self.inner.model.borrow().workspaces.clone()
    }

    /// The active workspace of an output.
    pub fn active_workspace(&self, output: OutputId) -> Option<WorkspaceId> {
        self.inner.model.borrow().active_workspace(output)
    }

    /// Windows in stacking order (bottom first), with the flags of section
    /// 6.2. The model trusts the host's list and does not filter on
    /// `WindowInfo::mapped` (a window stays until `WindowClosed`). The order is the host's at the snapshot and re-read from
    /// `Host::windows` when a window opens or takes the focus (the events
    /// carry no order); a host that lists no windows leaves the model's order.
    pub fn windows(&self) -> Vec<Window> {
        self.inner
            .model
            .borrow()
            .windows
            .iter()
            .map(|info| Window { info: info.clone() })
            .collect()
    }

    /// One window.
    pub fn window(&self, window: WindowId) -> Option<Window> {
        let model = self.inner.model.borrow();
        let info = model.windows.iter().find(|w| w.id == window)?;
        Some(Window { info: info.clone() })
    }

    /// The focused window.
    pub fn focused_window(&self) -> Option<WindowId> {
        self.inner.model.borrow().focused_window
    }

    /// Layer-shell surfaces of clients.
    pub fn layers(&self) -> Vec<LayerInfo> {
        self.inner.model.borrow().layers.clone()
    }

    /// The session lock's state.
    pub fn lock_state(&self) -> LockState {
        self.inner.model.borrow().lock
    }

    /// Idle state and the clients' inhibitors.
    pub fn idle_state(&self) -> IdleState {
        self.inner.model.borrow().idle.clone()
    }

    /// Tablet mode and orientation.
    pub fn tablet_mode(&self) -> TabletModeState {
        self.inner.model.borrow().tablet
    }

    /// The keyboard's keymap and modifiers.
    pub fn keyboard(&self) -> Option<KeyboardState> {
        self.inner.model.borrow().keyboard.clone()
    }

    /// The focused text field of a client, if any.
    pub fn text_input(&self) -> Option<TextInputState> {
        self.inner.model.borrow().text_input.clone()
    }

    /// The selections and their owners.
    pub fn selections(&self) -> Vec<SelectionInfo> {
        self.inner.model.borrow().selections.clone()
    }

    /// The active key-binding submap (empty: the default one).
    pub fn submap(&self) -> String {
        self.inner.model.borrow().submap.clone()
    }

    /// About the compositor (empty while detached).
    pub fn info(&self) -> HostInfo {
        self.host().map(|host| host.info()).unwrap_or_default()
    }

    // ------------------------------------------------------------------ //
    // Calls

    /// Runs a call of the host. The host is called with no borrow of the
    /// service held; a `NotSupported` answer is logged once per `method`,
    /// counted, and returned.
    fn call<T>(
        &self,
        method: &'static str,
        call: impl FnOnce(&dyn Host) -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        let Some(host) = self.host() else {
            return Err(HostError::Failed(DETACHED.to_string()));
        };
        let result = call(&*host);
        if matches!(result, Err(HostError::NotSupported(_))) {
            self.inner.note_not_supported(method);
        }
        result
    }

    // ------------------------------------------------------------------ //
    // Dispatchers (section 6.3)

    /// Runs a dispatcher in the classic syntax.
    pub fn dispatch(&self, dispatcher: &str, argument: &str) -> DispatchResult {
        let Some(host) = self.host() else {
            return Err(DETACHED.to_string());
        };
        let result = host.dispatch(dispatcher, argument);
        if let Err(error) = &result {
            log::debug!("dispatch {dispatcher} {argument:?} failed: {error}");
        }
        result
    }

    /// Registers a dispatcher of the shell; the handler is passed to the host
    /// unchanged (a panic in it is the host's to isolate).
    pub fn register_dispatcher(&self, name: &str, handler: DispatcherFn) -> Result<(), HostError> {
        self.call("register_dispatcher", |host| {
            host.register_dispatcher(name, handler)
        })
    }

    /// Removes a dispatcher of the shell.
    pub fn unregister_dispatcher(&self, name: &str) -> Result<(), HostError> {
        self.call("unregister_dispatcher", |host| {
            host.unregister_dispatcher(name)
        })
    }

    /// Runs a command through the compositor (its environment and rules).
    pub fn exec(&self, command: &str) -> Result<i32, HostError> {
        self.call("exec", |host| host.exec(command))
    }

    // ------------------------------------------------------------------ //
    // Outputs

    /// Reserves space on the edges of an output.
    pub fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError> {
        self.call("set_reserved_area", |host| {
            host.set_reserved_area(output, edges)
        })
    }

    /// Sets (or with `None` resets) an output's gamma ramp.
    pub fn set_gamma(&self, output: OutputId, ramp: Option<GammaRamp>) -> Result<(), HostError> {
        self.call("set_gamma", |host| host.set_gamma(output, ramp))
    }

    /// Sets (or with `None` resets) an output's colour transformation matrix.
    pub fn set_ctm(&self, output: OutputId, ctm: Option<Ctm>) -> Result<(), HostError> {
        self.call("set_ctm", |host| host.set_ctm(output, ctm))
    }

    /// Turns an output's display on or off.
    pub fn set_output_power(&self, output: OutputId, on: bool) -> Result<(), HostError> {
        self.call("set_output_power", |host| host.set_output_power(output, on))
    }

    /// Styles what HyperWM draws in the shell's look on an output.
    pub fn set_output_style(
        &self,
        output: OutputId,
        style: Option<OutputStyle>,
    ) -> Result<(), HostError> {
        self.call("set_output_style", |host| {
            host.set_output_style(output, style)
        })
    }

    /// Tells whether one of the shell's overlays is open on an output.
    pub fn set_shell_overlay(&self, output: OutputId, open: bool) -> Result<(), HostError> {
        self.call("set_shell_overlay", |host| {
            host.set_shell_overlay(output, open)
        })
    }

    // ------------------------------------------------------------------ //
    // Keyboard and text input

    /// Gives the keyboard to a shell element, or with `None` back.
    pub fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError> {
        self.call("set_keyboard_focus", |host| {
            host.set_keyboard_focus(element)
        })
    }

    /// Commits text into the focused text field of a client.
    pub fn text_input_commit(&self, text: &str) -> Result<(), HostError> {
        self.call("text_input_commit", |host| host.text_input_commit(text))
    }

    /// Sets (or with `None` clears) the preedit string.
    pub fn text_input_preedit(&self, preedit: Option<Preedit>) -> Result<(), HostError> {
        self.call("text_input_preedit", |host| {
            host.text_input_preedit(preedit)
        })
    }

    /// Deletes text around the cursor (bytes before and after).
    pub fn text_input_delete_surrounding(&self, before: u32, after: u32) -> Result<(), HostError> {
        self.call("text_input_delete_surrounding", |host| {
            host.text_input_delete_surrounding(before, after)
        })
    }

    /// Types `text` through the shell's virtual keyboard (contract 1.9): every character a key press of a keyboard
    /// of the compositor's own, so it reaches whatever has the keyboard, also a client without text input (an
    /// Xwayland app). Sent after the current call into the shell returns.
    pub fn virtual_keyboard_type(&self, text: &str) -> Result<(), HostError> {
        self.call("virtual_keyboard_type", |host| {
            host.virtual_keyboard_type(text)
        })
    }

    /// Presses and releases the key named by the XKB keysym name `keysym` ("BackSpace", "Return", "a") through the
    /// shell's virtual keyboard, with `modifiers` held around it (contract 1.9).
    pub fn virtual_keyboard_key(
        &self,
        keysym: &str,
        modifiers: HeldModifiers,
    ) -> Result<(), HostError> {
        self.call("virtual_keyboard_key", |host| {
            host.virtual_keyboard_key(keysym, modifiers)
        })
    }

    // ------------------------------------------------------------------ //
    // Selections

    /// Asks a selection's owner to write it in `mime_type` to `fd`.
    pub fn read_selection(
        &self,
        kind: SelectionKind,
        mime_type: &str,
        fd: OwnedFd,
    ) -> Result<(), HostError> {
        self.call("read_selection", |host| {
            host.read_selection(kind, mime_type, fd)
        })
    }

    /// Makes the shell the owner of a selection (`None` clears it).
    pub fn set_selection(
        &self,
        kind: SelectionKind,
        source: Option<Rc<dyn SelectionSource>>,
    ) -> Result<(), HostError> {
        self.call("set_selection", |host| host.set_selection(kind, source))
    }

    // ------------------------------------------------------------------ //
    // Idle, lock, tablet

    /// Registers an idle timeout (`Event::IdleTimeout`).
    pub fn add_idle_timeout(
        &self,
        options: IdleTimeoutOptions,
    ) -> Result<IdleTimeoutId, HostError> {
        self.call("add_idle_timeout", |host| host.add_idle_timeout(options))
    }

    /// Removes an idle timeout.
    pub fn remove_idle_timeout(&self, timeout: IdleTimeoutId) -> Result<(), HostError> {
        self.call("remove_idle_timeout", |host| {
            host.remove_idle_timeout(timeout)
        })
    }

    /// Inhibits idle for the shell (keep awake).
    pub fn inhibit_idle(&self, reason: &str) -> Result<InhibitorId, HostError> {
        self.call("inhibit_idle", |host| host.inhibit_idle(reason))
    }

    /// Ends one of the shell's idle inhibitors.
    pub fn uninhibit_idle(&self, inhibitor: InhibitorId) -> Result<(), HostError> {
        self.call("uninhibit_idle", |host| host.uninhibit_idle(inhibitor))
    }

    /// Counts as user activity (`SimulateUserActivity`).
    pub fn notify_activity(&self) -> Result<(), HostError> {
        self.call("notify_activity", |host| host.notify_activity())
    }

    /// Locks the session (the shell's lock screen shows as `lock_screen`
    /// elements).
    pub fn lock(&self) -> Result<(), HostError> {
        self.call("lock", |host| host.lock())
    }

    /// Unlocks the session (after authentication).
    pub fn unlock(&self) -> Result<(), HostError> {
        self.call("unlock", |host| host.unlock())
    }

    /// Locks or unlocks automatic rotation.
    pub fn set_rotation_lock(&self, locked: bool) -> Result<(), HostError> {
        self.call("set_rotation_lock", |host| host.set_rotation_lock(locked))
    }

    // ------------------------------------------------------------------ //
    // Additions: the remaining calls of the host, with the same fallbacks
    // (cursor, grabs, frames, window textures and effects, event loop).

    /// The shared Vulkan device, once the compositor's renderer runs (`None`
    /// is logged once like a `NotSupported` answer).
    pub fn vulkan_device(&self) -> Option<VulkanDevice> {
        let device = self.host()?.vulkan_device();
        if device.is_none() {
            self.inner.note_not_supported("vulkan_device");
        }
        device
    }

    /// Asks for a frame of an output.
    pub fn schedule_frame(&self, output: OutputId) -> Result<(), HostError> {
        self.call("schedule_frame", |host| host.schedule_frame(output))
    }

    /// Replaces the shell's elements on an output outside a frame.
    pub fn commit_scene(&self, commit: SceneCommit) -> Result<(), HostError> {
        self.call("commit_scene", |host| host.commit_scene(commit))
    }

    /// The current buffer of a window (`None` is logged once like a
    /// `NotSupported` answer).
    pub fn window_texture(&self, window: WindowId) -> Option<WindowTexture> {
        let texture = self.host()?.window_texture(window);
        if texture.is_none() {
            self.inner.note_not_supported("window_texture");
        }
        texture
    }

    /// Starts or stops `Event::WindowTextureUpdated` for a window.
    pub fn watch_window_texture(&self, window: WindowId, watch: bool) -> Result<(), HostError> {
        self.call("watch_window_texture", |host| {
            host.watch_window_texture(window, watch)
        })
    }

    /// Applies (or with `None` removes) a transform to a window the shell animates.
    pub fn set_window_transform(
        &self,
        window: WindowId,
        transform: Option<WindowTransform>,
    ) -> Result<(), HostError> {
        self.call("set_window_transform", |host| {
            host.set_window_transform(window, transform)
        })
    }

    /// Ends a window effect the shell took.
    pub fn finish_effect(&self, effect: EffectId) -> Result<(), HostError> {
        self.call("finish_effect", |host| host.finish_effect(effect))
    }

    /// Sets the cursor shape shown while the pointer is over a shell element.
    pub fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError> {
        self.call("set_cursor_shape", |host| host.set_cursor_shape(shape))
    }

    /// Starts an input grab for a shell element.
    pub fn grab_input(&self, element: ElementId, kind: GrabKind) -> Result<GrabId, HostError> {
        self.call("grab_input", |host| host.grab_input(element, kind))
    }

    /// Ends a grab.
    pub fn release_grab(&self, grab: GrabId) -> Result<(), HostError> {
        self.call("release_grab", |host| host.release_grab(grab))
    }

    /// The cursor position in global logical coordinates (the origin while detached).
    pub fn cursor_position(&self) -> Point {
        self.host()
            .map(|host| host.cursor_position())
            .unwrap_or_default()
    }

    /// Moves the cursor.
    pub fn warp_cursor(&self, position: Point) -> Result<(), HostError> {
        self.call("warp_cursor", |host| host.warp_cursor(position))
    }

    /// Calls `callback` on the compositor's thread when `fd` is ready.
    pub fn watch_fd(
        &self,
        fd: BorrowedFd<'_>,
        interest: FdInterest,
        callback: FdCallback,
    ) -> Result<FdWatchId, HostError> {
        self.call("watch_fd", |host| host.watch_fd(fd, interest, callback))
    }

    /// Changes what a descriptor watch waits for.
    pub fn update_fd_watch(&self, watch: FdWatchId, interest: FdInterest) -> Result<(), HostError> {
        self.call("update_fd_watch", |host| {
            host.update_fd_watch(watch, interest)
        })
    }

    /// Ends a descriptor watch.
    pub fn unwatch_fd(&self, watch: FdWatchId) -> Result<(), HostError> {
        self.call("unwatch_fd", |host| host.unwatch_fd(watch))
    }

    /// Calls `callback` once when the monotonic clock reaches `deadline`.
    pub fn add_timer(
        &self,
        deadline: Duration,
        callback: TimerCallback,
    ) -> Result<TimerId, HostError> {
        self.call("add_timer", |host| host.add_timer(deadline, callback))
    }

    /// Removes a timer that has not fired yet.
    pub fn remove_timer(&self, timer: TimerId) -> Result<(), HostError> {
        self.call("remove_timer", |host| host.remove_timer(timer))
    }

    // ------------------------------------------------------------------ //
    // Tests

    /// How often `method` was answered with `NotSupported` (the log-once
    /// counter of section 6.4: the first answer is logged, every answer is
    /// counted; tests read it).
    pub fn not_supported_count(&self, method: &str) -> u32 {
        self.inner
            .not_supported
            .borrow()
            .get(method)
            .copied()
            .unwrap_or(0)
    }
}
