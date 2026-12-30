//! HyperTK, no upstream counterpart: what every window has. Group C
//! (tk-windows).
//!
//! A [`Window`] is a presented `wl_surface` with a role (layer surface,
//! popup, lock surface, toplevel) that shows one item tree: its content
//! item. `LayerWindow`, `PopupWindow`, `LockWindow` and `ToplevelWindow`
//! deref to their `Window`.
//!
//! - **Size and scale**: `size` is the configured logical size (the
//!   content item is set to it, `crate::frame::ItemTreeHost::set_size`);
//!   `scale` the preferred scale (fractional scale protocol, else the
//!   buffer scale).
//! - **Frames** follow batch 1's `LayerWindow` logic (damage-driven, buffer
//!   age, frame callbacks while animating) with `crate::frame`'s pass in
//!   the middle; `request_frame` asks for one; `tree_changed` is what items
//!   call (it does nothing while the window's frame pass is between its
//!   clock ticks and its sync, see `crate::frame`).
//! - **Input**: the app routes seat events to the window whose surface they
//!   name; the window sets `active` on keyboard enter/leave, then hands the
//!   event to `crate::dispatch::WindowInput::handle_event` inside a batch,
//!   then to its `on_input` handlers (raw events, batch 1's API).
//! - **Cursor**: `set_cursor` remembers the shape and sets it on the seat
//!   while the pointer is over this window (batch 1's logic).
//! - **Closing**: `close` (or the compositor) destroys the role object and
//!   the surface, cancels input (`WindowInput::cancel_all`), detaches the
//!   item tree's nodes (`ItemTreeHost::detach`; the items live on), emits
//!   `closed` once and removes the window from `App::windows`. A closed
//!   window never shows again.
//! - **dp**: logical pixels per dp (default 1); the shell sets it from its
//!   screen profile; the window passes `ViewConfiguration::new(dp)` to its
//!   input.
//!
//! Raw scene access ([`Window::scene`]) is for `on_frame` handlers, input
//! handlers and other code outside the frame pass; animation tickers run
//! inside the pass, while the scene is lent to the item tree, and must not
//! call it.
//!
//! **Embedded mode** (docs/EMBEDDED.md section 5.4): a window of an embedded
//! app has no `wl_surface`. Mapping it makes it one scene element of the
//! compositor (`crate::embedded`), which gives it its size and scale and an
//! identity proxy for input events; draws go to the backend's frames instead
//! of a presented surface; the input region, cursor and visibility reach
//! the element. Toplevels do not exist there: mapping one fails with an
//! `Unsupported` I/O error.

use std::any::Any;
use std::cell::{Cell, RefCell, RefMut};
use std::collections::VecDeque;
use std::io;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::gpu::vk as ash_vk;
use hypertk_core::EventLoop;
use hypertk_core::geom::{Color, IRect, Rect, Region, Size};
use hypertk_input::{CursorShape, InputEvent, ViewConfiguration};
use hypertk_present::{FrameTiming, PresentSurface, SurfaceOptions};
use hypertk_protocols::wayland::CcWlSurface;
use hypertk_render::{RenderTarget, Renderer, SemaphoreSignal, SemaphoreWait};
use hypertk_scene::Scene;
use hypertk_text::FontDb;
use hypertk_wayland_client::{Proxy, Sp};

use crate::Error;
use crate::accessibility::WindowAccessibility;
use crate::animation::FrameClock;
use crate::app::{App, AppInner};
use crate::dispatch::WindowInput;
use crate::frame::{FrameInput, ItemTreeHost};
use crate::item::Item;
use crate::reactive::{Prop, Scope, Signal, Subscription, batch, untracked};
use crate::repeater::Dispose;
use crate::screens::Screen;

/// Frame timing given to `on_frame` handlers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameTime {
    /// The expected presentation time of this frame (`CLOCK_MONOTONIC`);
    /// animations step to it.
    pub target: Duration,
    /// The previous frame's target (zero for the first frame).
    pub previous: Duration,
}

/// The role of a window.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WindowKind {
    /// A layer-shell surface (`LayerWindow`).
    Layer,
    /// An `xdg_popup` (`PopupWindow`).
    Popup,
    /// A session lock surface (`LockWindow`).
    Lock,
    /// An `xdg_toplevel` (`ToplevelWindow`).
    Toplevel,
}

/// The protocol side of a role (layer surface, popup, lock surface,
/// toplevel), owned by the window.
pub(crate) trait WindowRole: 'static {
    /// Creates the role objects on `surface` (a fresh `wl_surface` without
    /// a buffer) and sends whatever the role needs before the first
    /// configure, including the initial commit when the role wants one.
    fn attach(&self, window: &Window, surface: &Sp<CcWlSurface>) -> Result<(), Error>;
    /// Destroys the role objects (the surface stays with the window).
    fn detach(&self, window: &Window);
    /// Whether `Window::visible` false may destroy and later re-create the
    /// surface (lock surfaces must stay).
    fn can_unmap(&self) -> bool {
        true
    }
    /// For downcasting (typed handles, a popup's parent).
    fn into_any(self: Rc<Self>) -> Rc<dyn Any>;
}

/// Where a frame is in its draw (see `docs/api/hypertk.md` section 8).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// No draw runs.
    Idle,
    /// Step 2: the `on_frame` handlers.
    Handlers,
    /// Step 3: the item tree's frame pass.
    Tree,
    /// Step 4: the accessibility sync.
    Accessibility,
}

/// The frame bookkeeping of a window (batch 1's, shared by every role).
pub(crate) struct WindowState {
    pub(crate) configured: bool,
    pub(crate) closed: bool,
    /// Something wants a draw (damage, animation, a pending commit).
    pub(crate) want_frame: bool,
    /// A frame callback was requested with the last commit.
    pub(crate) callback_pending: bool,
    /// A draw is queued on the loop's idle list.
    pub(crate) draw_scheduled: bool,
    /// `acquire` found no free buffer; the release handler resumes.
    pub(crate) waiting_release: bool,
    /// Where the current draw is.
    phase: Phase,
    /// `request_frame` was called during the draw's steps 2 to 4.
    pub(crate) animate: bool,
    /// The next frame repaints everything (configure, scale change).
    pub(crate) full_damage: bool,
    /// Damage taken from the scene but not presented yet.
    pub(crate) pending_damage: Region,
    /// The damage of the last frames, newest first (buffer age).
    pub(crate) damage_ring: VecDeque<Region>,
    /// The timing of the frame callback that started the next draw.
    pub(crate) timing: Option<FrameTiming>,
    pub(crate) previous_target: Duration,
    /// State changed that needs a commit even without new content.
    pub(crate) needs_commit: bool,
    pub(crate) cursor: Option<CursorShape>,
    /// The window was closed during the tree pass; detach afterwards.
    detach_pending: bool,
    /// Headless windows: a frame was requested since the last frame.
    headless_requested: bool,
}

impl WindowState {
    fn new() -> WindowState {
        WindowState {
            configured: false,
            closed: false,
            want_frame: false,
            callback_pending: false,
            draw_scheduled: false,
            waiting_release: false,
            phase: Phase::Idle,
            animate: false,
            full_damage: true,
            pending_damage: Region::new(),
            damage_ring: VecDeque::new(),
            timing: None,
            previous_target: Duration::ZERO,
            needs_commit: false,
            cursor: None,
            detach_pending: false,
            headless_requested: false,
        }
    }
}

type FrameHandler = Rc<dyn Fn(&Window, FrameTime)>;
type InputHandler = Rc<dyn Fn(&Window, &InputEvent)>;

#[derive(Default)]
struct WindowHandlers {
    next_id: u64,
    frame: Vec<(u64, FrameHandler)>,
    input: Vec<(u64, InputHandler)>,
}

/// The tracked state a window exposes through read-only getters.
struct Tracked {
    size: Prop<Size>,
    scale: Prop<f64>,
    mapped: Prop<bool>,
    active: Prop<bool>,
    screen: Prop<Option<Screen>>,
}

/// The state shared by every role.
pub(crate) struct WindowCore {
    pub(crate) kind: WindowKind,
    pub(crate) app: Weak<AppInner>,
    event_loop: EventLoop,
    renderer: Option<Rc<RefCell<Renderer>>>,
    fonts: Rc<RefCell<FontDb>>,
    headless: bool,
    /// A window of an embedded app (module documentation).
    embedded: bool,
    role: RefCell<Option<Rc<dyn WindowRole>>>,
    present: RefCell<Option<PresentSurface>>,
    surface: RefCell<Option<Sp<CcWlSurface>>>,
    pub(crate) surface_proxy: RefCell<Option<Proxy>>,
    scene: RefCell<Scene>,
    pub(crate) state: RefCell<WindowState>,
    handlers: RefCell<WindowHandlers>,
    buffer_count: usize,
    content: Item,
    host: RefCell<ItemTreeHost>,
    clock: FrameClock,
    input: WindowInput,
    accessibility: RefCell<Option<Rc<WindowAccessibility>>>,
    closed: Signal<()>,
    visible: Prop<bool>,
    dp: Prop<f32>,
    color: Prop<Color>,
    input_region: Prop<Option<Vec<Rect>>>,
    tracked: Tracked,
    title: RefCell<String>,
    /// Subscriptions on the window's own props (cleared on close).
    scope: Scope,
    /// The screen follows `wl_surface.enter` (toplevels, layer windows
    /// without a named output).
    screen_follows_enter: Cell<bool>,
    /// The outputs the surface entered, most recent last.
    entered: RefCell<Vec<Proxy>>,
    /// Popups of this window (closed before it).
    popups: RefCell<Vec<WeakWindow>>,
}

/// A window (see the module documentation). Cheap to clone; equality is
/// identity.
#[derive(Clone)]
pub struct Window {
    pub(crate) inner: Rc<WindowCore>,
}

/// A weak handle of a window.
#[derive(Clone)]
pub struct WeakWindow {
    inner: Weak<WindowCore>,
}

impl WeakWindow {
    /// The window, if it still exists.
    pub fn upgrade(&self) -> Option<Window> {
        self.inner.upgrade().map(|inner| Window { inner })
    }
}

impl std::fmt::Debug for WeakWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeakWindow")
    }
}

impl PartialEq for Window {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for Window {}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Window").field(&self.inner.kind).finish()
    }
}

impl Dispose for Window {
    fn dispose(&self) {
        self.close();
    }
}

/// The current `CLOCK_MONOTONIC` time.
pub(crate) fn monotonic_now() -> Duration {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(
        ts.tv_sec.max(0) as u64,
        ts.tv_nsec.clamp(0, 999_999_999) as u32,
    )
}

/// What a window core is built from.
struct CoreParts {
    kind: WindowKind,
    app: Weak<AppInner>,
    event_loop: EventLoop,
    renderer: Option<Rc<RefCell<Renderer>>>,
    fonts: Rc<RefCell<FontDb>>,
    headless: bool,
    embedded: bool,
    buffer_count: usize,
    title: String,
}

/// One frame of an embedded window after its frame pass (unit embed-draw
/// draws it; docs/EMBEDDED.md section 5.4).
// The drawing fields are read by unit embed-draw's `draw_window`.
#[allow(dead_code)]
pub(crate) struct EmbeddedFrame {
    /// Another frame is needed (animations, damage left).
    pub(crate) animating: bool,
    /// What changed, in logical pixels inside the window (everything after a
    /// configure, a scale change or a failed draw).
    pub(crate) damage: Region,
    /// The logical size.
    pub(crate) size: Size,
    /// The scale (the output's).
    pub(crate) scale: f64,
    /// The clear colour behind the items.
    pub(crate) clear: Color,
}

impl Window {
    fn from_parts(parts: CoreParts) -> Window {
        let inner = Rc::new_cyclic(|weak: &Weak<WindowCore>| {
            let clock = {
                let weak = weak.clone();
                FrameClock::new_window(move || {
                    if let Some(inner) = weak.upgrade() {
                        Window { inner }.request_frame();
                    }
                })
            };
            let content = Item::new();
            let host = ItemTreeHost::new(content.clone(), clock.clone());
            let input = WindowInput::new(&parts.event_loop);
            WindowCore {
                kind: parts.kind,
                app: parts.app,
                event_loop: parts.event_loop,
                renderer: parts.renderer,
                fonts: parts.fonts,
                headless: parts.headless,
                embedded: parts.embedded,
                role: RefCell::new(None),
                present: RefCell::new(None),
                surface: RefCell::new(None),
                surface_proxy: RefCell::new(None),
                scene: RefCell::new(Scene::new()),
                state: RefCell::new(WindowState::new()),
                handlers: RefCell::new(WindowHandlers::default()),
                buffer_count: parts.buffer_count,
                content,
                host: RefCell::new(host),
                clock,
                input,
                accessibility: RefCell::new(None),
                closed: Signal::new(),
                visible: Prop::new(true),
                dp: Prop::new(1.0),
                color: Prop::new(Color::TRANSPARENT),
                input_region: Prop::new(None),
                tracked: Tracked {
                    size: Prop::new(Size::ZERO),
                    scale: Prop::new(1.0),
                    mapped: Prop::new(false),
                    active: Prop::new(false),
                    screen: Prop::new(None),
                },
                title: RefCell::new(parts.title),
                scope: Scope::new(),
                screen_follows_enter: Cell::new(false),
                entered: RefCell::new(Vec::new()),
                popups: RefCell::new(Vec::new()),
            }
        });
        let window = Window { inner };
        window.inner.content.set_window(Some(window.downgrade()));
        window.watch_own_props();
        window
    }

    /// A window of `kind` for `app` without a role yet (the role modules
    /// call [`Window::set_role`] and [`Window::map`] next). It joins
    /// `App::windows` and gets an accessibility bridge unless the app
    /// disabled them.
    pub(crate) fn new_window(app: &App, kind: WindowKind, title: &str) -> Window {
        let app_inner = &app.inner;
        let buffer_count = SurfaceOptions::default().buffer_count.max(1) as usize;
        let embedded = app.is_embedded();
        let window = Window::from_parts(CoreParts {
            kind,
            app: Rc::downgrade(app_inner),
            event_loop: app_inner.event_loop.clone(),
            // Embedded windows draw with the backend's renderer, which exists
            // once the compositor shares its device.
            renderer: (!embedded).then(|| app_inner.renderer.clone()),
            fonts: app_inner.fonts.clone(),
            headless: false,
            embedded,
            buffer_count,
            title: title.to_owned(),
        });
        app_inner.windows.borrow_mut().push(window.clone());
        if !app_inner.disable_accessibility {
            match WindowAccessibility::new(&app_inner.event_loop, &window, &app_inner.app_id) {
                Ok(bridge) => *window.inner.accessibility.borrow_mut() = Some(Rc::new(bridge)),
                Err(e) => log::warn!("no accessibility for {title}: {e}"),
            }
        }
        window
    }

    /// Reacts to changes of the window's own props.
    fn watch_own_props(&self) {
        let inner = &self.inner;
        let weak = self.downgrade();
        inner.scope.add(inner.dp.on_change(move |dp| {
            if let Some(window) = weak.upgrade() {
                window
                    .inner
                    .input
                    .set_view_configuration(ViewConfiguration::new(*dp));
            }
        }));
        let weak = self.downgrade();
        inner.scope.add(inner.color.on_change(move |_| {
            if let Some(window) = weak.upgrade() {
                window.inner.state.borrow_mut().full_damage = true;
                window.request_frame();
            }
        }));
        let weak = self.downgrade();
        inner.scope.add(inner.input_region.on_change(move |_| {
            if let Some(window) = weak.upgrade() {
                window.apply_input_region();
            }
        }));
        let weak = self.downgrade();
        inner.scope.add(inner.visible.on_change(move |visible| {
            if let Some(window) = weak.upgrade() {
                window.visibility_changed(*visible);
            }
        }));
        let weak = self.downgrade();
        inner
            .scope
            .add(inner.tracked.active.on_change(move |active| {
                if let Some(window) = weak.upgrade() {
                    let bridge = window.inner.accessibility.borrow().clone();
                    if let Some(bridge) = bridge {
                        bridge.set_window_focused(*active);
                    }
                }
            }));
    }

    /// A weak handle.
    pub fn downgrade(&self) -> WeakWindow {
        WeakWindow {
            inner: Rc::downgrade(&self.inner),
        }
    }

    /// The role.
    pub fn kind(&self) -> WindowKind {
        self.inner.kind
    }

    /// The app.
    pub fn app(&self) -> Option<App> {
        self.inner.app.upgrade().map(|inner| App { inner })
    }

    /// The content item (root of the item tree; its size is the window's).
    pub fn content_item(&self) -> Item {
        self.inner.content.clone()
    }

    /// Adds an item to the content item.
    pub fn add(&self, child: impl AsRef<Item>) {
        self.content_item().add_child(child);
    }

    /// The configured logical size (tracked).
    pub fn size(&self) -> Size {
        self.inner.tracked.size.get()
    }

    /// The preferred scale (tracked).
    pub fn scale(&self) -> f64 {
        self.inner.tracked.scale.get()
    }

    /// The screen it is on (tracked; layer and lock windows: their output;
    /// popups: the parent's; toplevels: the last `wl_surface.enter`).
    pub fn screen(&self) -> Option<Screen> {
        self.inner.tracked.screen.get()
    }

    /// Whether it has keyboard focus (tracked).
    pub fn active(&self) -> bool {
        self.inner.tracked.active.get()
    }

    /// Whether it is configured and visible (tracked).
    pub fn mapped(&self) -> bool {
        self.inner.tracked.mapped.get()
    }

    /// Whether it should be shown (default true; false unmaps it, see the
    /// role's documentation).
    pub fn visible(&self) -> Prop<bool> {
        self.inner.visible.clone()
    }

    /// Logical pixels per dp (default 1).
    pub fn dp(&self) -> Prop<f32> {
        self.inner.dp.clone()
    }

    /// The clear colour behind the items (default transparent; QML
    /// `PanelWindow.color`).
    pub fn color(&self) -> Prop<Color> {
        self.inner.color.clone()
    }

    /// The input region in logical px (`None`: the whole surface; empty:
    /// none), applied on change (QML `mask: Region {}`).
    pub fn input_region(&self) -> Prop<Option<Vec<Rect>>> {
        self.inner.input_region.clone()
    }

    /// A title for logs and accessibility (layer: the namespace; toplevel:
    /// its title).
    pub fn title(&self) -> String {
        self.inner.title.borrow().clone()
    }

    /// The window's frame clock.
    pub fn clock(&self) -> FrameClock {
        self.inner.clock.clone()
    }

    /// Schedules a frame.
    pub fn request_frame(&self) {
        {
            let mut state = self.inner.state.borrow_mut();
            if self.inner.headless {
                state.headless_requested = true;
                return;
            }
            if state.phase != Phase::Idle {
                state.animate = true;
                return;
            }
            state.want_frame = true;
        }
        self.schedule_draw();
    }

    /// The item tree changed (group A calls it; see the module
    /// documentation).
    pub(crate) fn tree_changed(&self) {
        let phase = self.inner.state.borrow().phase;
        match phase {
            // The tree pass of this frame (which follows the handlers)
            // syncs the change.
            Phase::Handlers | Phase::Tree => {}
            Phase::Idle | Phase::Accessibility => self.request_frame(),
        }
    }

    /// The raw scene (nodes added here draw above the item tree).
    pub fn scene(&self) -> RefMut<'_, Scene> {
        let idle = {
            let mut state = self.inner.state.borrow_mut();
            if state.phase == Phase::Idle {
                state.want_frame = true;
                if self.inner.headless {
                    state.headless_requested = true;
                }
            }
            state.phase == Phase::Idle
        };
        if idle {
            // Changes made inside `on_frame` are drawn by that frame.
            self.schedule_draw();
        }
        self.inner.scene.borrow_mut()
    }

    /// Sets the cursor shown over this window.
    pub fn set_cursor(&self, shape: CursorShape) {
        self.inner.state.borrow_mut().cursor = Some(shape);
        if self.inner.embedded {
            crate::embedded::cursor_changed(self, shape);
            return;
        }
        let Some(app) = self.inner.app.upgrade() else {
            return;
        };
        let surface = self.inner.surface_proxy.borrow().clone();
        let over_this = surface.is_some() && *app.pointer_focus.borrow() == surface;
        if over_this {
            app.seat.set_cursor(shape);
        }
    }

    /// The `wl_surface` (`None` while unmapped or closed).
    pub fn surface(&self) -> Option<Sp<CcWlSurface>> {
        self.inner.surface.borrow().clone()
    }

    /// Closes the window (idempotent): its popups first, then its surface;
    /// `closed` is emitted, then its item tree is destroyed (`Item::destroy`
    /// of the content item).
    pub fn close(&self) {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.closed {
                return;
            }
            state.closed = true;
        }
        log::debug!("closing {:?} {}", self.inner.kind, self.title());
        // Popups first: xdg-shell destroys them top-down.
        self.close_popups();
        self.destroy_surface();
        self.inner.input.cancel_all(self);
        let in_tree_pass = {
            let mut state = self.inner.state.borrow_mut();
            let in_pass = state.phase == Phase::Tree;
            state.detach_pending = in_pass;
            in_pass
        };
        if !in_tree_pass {
            self.detach_tree();
        }
        self.inner.accessibility.borrow_mut().take();
        if let Some(app) = self.inner.app.upgrade() {
            app.windows.borrow_mut().retain(|w| w != self);
        }
        self.inner.tracked.mapped.set(false);
        self.inner.tracked.active.set(false);
        self.inner.scope.clear();
        self.inner.closed.emit(());
        // The window destroys the items it holds (`crate::item`, "Ownership
        // and destruction") once the `closed` handlers saw them; during the
        // tree pass, after it (with the deferred detach).
        if !in_tree_pass {
            self.destroy_content();
        }
    }

    /// Whether it was closed.
    pub fn is_closed(&self) -> bool {
        self.inner.state.borrow().closed
    }

    /// Emitted once when the window closes (by `close` or the compositor).
    pub fn closed(&self) -> Signal<()> {
        self.inner.closed.clone()
    }

    /// Called before each frame (batch 1's `on_frame` for every role).
    pub fn on_frame(&self, handler: impl Fn(&Window, FrameTime) + 'static) -> Subscription {
        let id = {
            let mut handlers = self.inner.handlers.borrow_mut();
            handlers.next_id += 1;
            let id = handlers.next_id;
            handlers.frame.push((id, Rc::new(handler)));
            id
        };
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.handlers.borrow_mut().frame.retain(|(i, _)| *i != id);
            }
        })
    }

    /// Called with every raw input event after the item tree had it.
    pub fn on_input(&self, handler: impl Fn(&Window, &InputEvent) + 'static) -> Subscription {
        let id = {
            let mut handlers = self.inner.handlers.borrow_mut();
            handlers.next_id += 1;
            let id = handlers.next_id;
            handlers.input.push((id, Rc::new(handler)));
            id
        };
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.handlers.borrow_mut().input.retain(|(i, _)| *i != id);
            }
        })
    }

    /// Group B's input state of this window.
    pub(crate) fn input(&self) -> &crate::dispatch::WindowInput {
        &self.inner.input
    }
}

/// Group C's role plumbing.
impl Window {
    /// Sets the role (once, before [`Window::map`]).
    pub(crate) fn set_role(&self, role: Rc<dyn WindowRole>) {
        *self.inner.role.borrow_mut() = Some(role);
    }

    /// The role object.
    pub(crate) fn role(&self) -> Option<Rc<dyn WindowRole>> {
        self.inner.role.borrow().clone()
    }

    /// The role object as its concrete type.
    pub(crate) fn typed_role<R: 'static>(&self) -> Option<Rc<R>> {
        self.role()?.into_any().downcast::<R>().ok()
    }

    /// Keeps `subscription` until the window closes.
    pub(crate) fn own(&self, subscription: Subscription) {
        self.inner.scope.add(subscription);
    }

    /// State changed that needs a commit (role requests): commits with the
    /// next frame.
    pub(crate) fn request_commit(&self) {
        self.inner.state.borrow_mut().needs_commit = true;
        self.request_frame();
    }

    /// Sets the title (logs, accessibility).
    pub(crate) fn set_title(&self, title: &str) {
        *self.inner.title.borrow_mut() = title.to_owned();
    }

    /// The tracked screen (roles set or bind it).
    pub(crate) fn screen_prop(&self) -> &Prop<Option<Screen>> {
        &self.inner.tracked.screen
    }

    /// Whether `wl_surface.enter` decides the screen.
    pub(crate) fn set_screen_follows_enter(&self, follows: bool) {
        self.inner.screen_follows_enter.set(follows);
    }

    /// Registers a popup of this window (closed before it).
    pub(crate) fn add_popup(&self, popup: &Window) {
        let mut popups = self.inner.popups.borrow_mut();
        popups.retain(|p| p.upgrade().is_some_and(|p| !p.is_closed()));
        popups.push(popup.downgrade());
    }

    fn close_popups(&self) {
        let popups = std::mem::take(&mut *self.inner.popups.borrow_mut());
        // The most recent first: a popup's own popups are its children.
        for popup in popups.iter().rev().filter_map(WeakWindow::upgrade) {
            popup.close();
        }
    }

    /// Creates the `wl_surface`, its presentation and the role objects
    /// (the first configure then arrives through the loop).
    pub(crate) fn map(&self) -> Result<(), Error> {
        if self.inner.embedded {
            return self.map_embedded();
        }
        if self.is_closed() || self.inner.surface.borrow().is_some() {
            return Ok(());
        }
        let Some(app) = self.inner.app.upgrade() else {
            return Err(Error::Io(io::Error::from(io::ErrorKind::NotConnected)));
        };
        let Some(role) = self.role() else {
            return Err(Error::Io(io::Error::other("a window without a role")));
        };
        let surface = app.present.create_surface();
        let surface_options = SurfaceOptions {
            force_shm: app.force_shm,
            ..SurfaceOptions::default()
        };
        let present =
            PresentSurface::new(&app.present, &app.vulkan, surface.clone(), surface_options)?;
        self.install_surface_handlers(&surface, &present);
        self.inner.tracked.scale.set(present.scale().factor());
        *self.inner.surface_proxy.borrow_mut() = surface.proxy();
        *self.inner.surface.borrow_mut() = Some(surface.clone());
        *self.inner.present.borrow_mut() = Some(present);
        {
            let mut state = self.inner.state.borrow_mut();
            state.configured = false;
            state.full_damage = true;
            state.damage_ring.clear();
            state.pending_damage = Region::new();
            state.callback_pending = false;
            state.waiting_release = false;
            state.timing = None;
        }
        self.apply_input_region();
        if let Err(e) = role.attach(self, &surface) {
            self.destroy_surface();
            return Err(e);
        }
        if let Err(e) = app.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            return Err(Error::Io(e));
        }
        Ok(())
    }

    fn install_surface_handlers(&self, surface: &Sp<CcWlSurface>, present: &PresentSurface) {
        let weak = self.downgrade();
        present.set_frame_handler(move |timing| {
            if let Some(window) = weak.upgrade() {
                {
                    let mut state = window.inner.state.borrow_mut();
                    state.callback_pending = false;
                    state.timing = Some(timing);
                }
                if let Some(refresh) = timing.last_presented.and_then(|p| p.refresh) {
                    window.inner.clock.set_frame_interval(refresh);
                    FrameClock::app().set_frame_interval(refresh);
                }
                window.schedule_draw();
            }
        });
        let weak = self.downgrade();
        present.set_release_handler(move || {
            if let Some(window) = weak.upgrade() {
                window.inner.state.borrow_mut().waiting_release = false;
                window.schedule_draw();
            }
        });
        let weak = self.downgrade();
        present.set_scale_handler(move |scale| {
            if let Some(window) = weak.upgrade() {
                {
                    let mut state = window.inner.state.borrow_mut();
                    state.full_damage = true;
                    state.want_frame = true;
                }
                window.inner.tracked.scale.set(scale.factor());
                window.schedule_draw();
            }
        });
        let weak = self.downgrade();
        surface.set_enter(move |_, output| {
            let (Some(window), Some(output)) = (weak.upgrade(), output) else {
                return;
            };
            window.inner.entered.borrow_mut().retain(|o| o != output);
            window.inner.entered.borrow_mut().push(output.clone());
            window.update_entered_screen();
        });
        let weak = self.downgrade();
        surface.set_leave(move |_, output| {
            let (Some(window), Some(output)) = (weak.upgrade(), output) else {
                return;
            };
            window.inner.entered.borrow_mut().retain(|o| o != output);
            window.update_entered_screen();
        });
    }

    /// Sets the screen from the last entered output when the role says so.
    fn update_entered_screen(&self) {
        if !self.inner.screen_follows_enter.get() {
            return;
        }
        let Some(app) = self.inner.app.upgrade() else {
            return;
        };
        let last = self.inner.entered.borrow().last().cloned();
        let screen = last.and_then(|output| {
            untracked(|| {
                app.screens
                    .list()
                    .into_iter()
                    .find(|s| s.output_proxy().as_ref() == Some(&output))
            })
        });
        if screen.is_some() || self.inner.entered.borrow().is_empty() {
            self.inner.tracked.screen.set(screen);
        }
    }

    /// Destroys the role objects, the presentation and the surface; the
    /// window may map again (unless closed). The renderer frees the pooled
    /// offscreen images the GPU is done with now, and the rest with the
    /// idle trim.
    fn destroy_surface(&self) {
        if self.inner.embedded {
            self.unmap_embedded();
            return;
        }
        if self.inner.surface.borrow().is_none() {
            return;
        }
        if let Some(role) = self.role() {
            role.detach(self);
        }
        let present = self.inner.present.borrow_mut().take();
        if let Some(present) = present {
            present.destroy();
        }
        if let Some(renderer) = &self.inner.renderer
            && let Ok(mut renderer) = renderer.try_borrow_mut()
        {
            renderer.release_offscreen();
        }
        if let Some(app) = self.inner.app.upgrade() {
            app.schedule_renderer_trim();
        }
        let surface = self.inner.surface.borrow_mut().take();
        self.inner.surface_proxy.borrow_mut().take();
        self.inner.entered.borrow_mut().clear();
        if let Some(surface) = surface {
            surface.send_destroy();
        }
        let mut state = self.inner.state.borrow_mut();
        state.configured = false;
        state.callback_pending = false;
        state.waiting_release = false;
        state.want_frame = false;
    }

    /// Re-creates the surface and the role objects (the item tree stays).
    pub(crate) fn remap(&self) {
        if self.is_closed() {
            return;
        }
        self.lose_surface(false);
        if let Err(e) = self.map() {
            log::warn!("{} not re-created: {e}", self.title());
            self.close();
        }
    }

    /// Destroys the surface with the popups and the pressed pointers that
    /// belong to it. The keyboard focus went with it (no `leave` comes for a
    /// destroyed surface), so the window is no longer `active`; with
    /// `unmapped` it is no longer `mapped` either (hidden: a remap keeps it
    /// mapped, the new surface's configure maps it again).
    pub(crate) fn lose_surface(&self, unmapped: bool) {
        self.close_popups();
        self.inner.input.cancel_all(self);
        self.destroy_surface();
        self.surface_lost(unmapped);
    }

    /// The surface was destroyed: the window loses the keyboard focus
    /// (`active`), and with `unmapped` it is no longer mapped (hidden;
    /// a remap maps again with the new surface's configure).
    fn surface_lost(&self, unmapped: bool) {
        batch(|| {
            if unmapped {
                self.inner.tracked.mapped.set(false);
            }
            self.inner.tracked.active.set(false);
        });
    }

    /// `Window::visible` changed.
    fn visibility_changed(&self, visible: bool) {
        if self.is_closed() || self.inner.headless {
            return;
        }
        let Some(role) = self.role() else {
            return;
        };
        if !role.can_unmap() {
            if !visible {
                log::debug!("{:?} windows stay mapped", self.inner.kind);
            }
            return;
        }
        if visible {
            if let Err(e) = self.map() {
                log::warn!("{} not shown again: {e}", self.title());
            }
        } else {
            self.lose_surface(true);
        }
    }

    /// Applies `input_region` to the current surface (with the next
    /// commit).
    fn apply_input_region(&self) {
        if self.inner.embedded {
            crate::embedded::window_changed(self);
            return;
        }
        let Some(app) = self.inner.app.upgrade() else {
            return;
        };
        let Some(surface) = self.inner.surface.borrow().clone() else {
            return;
        };
        let region = self.inner.input_region.get_untracked();
        crate::layer_surface::send_input_region(
            app.present.compositor(),
            &surface,
            region.as_deref(),
        );
        self.inner.state.borrow_mut().needs_commit = true;
        self.request_frame();
    }

    /// The role's configure: the logical size (acked by the role already).
    pub(crate) fn configured(&self, size: Size) {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.closed {
                return;
            }
            if !state.configured || self.inner.tracked.size.get_untracked() != size {
                state.full_damage = true;
            }
            state.configured = true;
            state.want_frame = true;
            // The ack must reach the compositor with a commit.
            state.needs_commit = true;
        }
        if let Some(present) = self.inner.present.borrow_mut().as_mut() {
            present.set_logical_size(
                size.width.max(0.0).round() as u32,
                size.height.max(0.0).round() as u32,
            );
        }
        batch(|| {
            self.inner.host.borrow().set_size(size);
            self.inner.tracked.size.set(size);
            self.inner.tracked.mapped.set(true);
        });
        self.schedule_draw();
    }

    /// The compositor closed the role object.
    pub(crate) fn role_closed(&self) {
        self.close();
    }

    /// Queues one draw on the loop's idle list unless one is queued, a
    /// frame callback is pending (it will draw), or no buffer is free.
    pub(crate) fn schedule_draw(&self) {
        if self.inner.headless {
            return;
        }
        if self.inner.embedded {
            let ready = {
                let state = self.inner.state.borrow();
                !state.closed && state.configured && state.want_frame
            };
            if ready {
                crate::embedded::window_needs_frame(self);
            }
            return;
        }
        {
            let mut state = self.inner.state.borrow_mut();
            if state.closed
                || !state.configured
                || !state.want_frame
                || state.callback_pending
                || state.draw_scheduled
                || state.waiting_release
            {
                return;
            }
            state.draw_scheduled = true;
        }
        let weak = self.downgrade();
        self.inner
            .event_loop
            .add_idle(move || {
                if let Some(window) = weak.upgrade() {
                    window.inner.state.borrow_mut().draw_scheduled = false;
                    window.draw();
                }
            })
            .detach();
    }

    /// Steps 1 to 4 of the draw (section 8): handlers, the tree pass, the
    /// accessibility sync. Returns the target time and whether another
    /// frame is needed for animation; `None` when the window closed.
    fn frame_pass(&self, renderer: Option<&RefCell<Renderer>>) -> Option<(Duration, bool)> {
        let (target, previous) = {
            let mut state = self.inner.state.borrow_mut();
            state.want_frame = false;
            let target = state
                .timing
                .take()
                .map_or_else(monotonic_now, |t| t.target_time);
            let previous = state.previous_target;
            state.previous_target = target;
            state.phase = Phase::Handlers;
            state.animate = false;
            (target, previous)
        };
        let handlers: Vec<FrameHandler> = self
            .inner
            .handlers
            .borrow()
            .frame
            .iter()
            .map(|(_, h)| h.clone())
            .collect();
        batch(|| {
            for handler in handlers {
                handler(self, FrameTime { target, previous });
            }
        });

        self.inner.state.borrow_mut().phase = Phase::Tree;
        let output = if self.is_closed() {
            None
        } else {
            let loader = self
                .inner
                .app
                .upgrade()
                .map(|app| app.image_loader.borrow().clone());
            let scale = self.inner.tracked.scale.get_untracked() as f32;
            let mut host = self.inner.host.borrow_mut();
            let mut scene = self.inner.scene.borrow_mut();
            let fonts = self.inner.fonts.borrow();
            let mut renderer = renderer.map(RefCell::borrow_mut);
            Some(host.frame(FrameInput {
                scene: &mut scene,
                renderer: renderer.as_deref_mut(),
                fonts: &fonts,
                images: loader.as_deref(),
                scale,
                time: target,
            }))
        };

        self.inner.state.borrow_mut().phase = Phase::Accessibility;
        let bridge = self.inner.accessibility.borrow().clone();
        if let Some(bridge) = bridge
            && !self.is_closed()
        {
            bridge.sync(self);
        }
        let (requested, detach) = {
            let mut state = self.inner.state.borrow_mut();
            state.phase = Phase::Idle;
            (state.animate, std::mem::take(&mut state.detach_pending))
        };
        if detach {
            self.detach_tree();
            self.destroy_content();
        }
        let output = output?;
        if self.is_closed() {
            return None;
        }
        Some((target, output.animating || requested))
    }

    /// Destroys the item tree of a closed window (its nodes are detached
    /// already): bindings, effects and handlers of its items stop, and
    /// items that hold themselves are freed.
    fn destroy_content(&self) {
        self.content_item().destroy();
    }

    /// Removes the item tree's nodes from the scene.
    fn detach_tree(&self) {
        let mut host = self.inner.host.borrow_mut();
        let mut scene = self.inner.scene.borrow_mut();
        host.detach(&mut scene);
    }

    /// One frame: the frame pass, damage, acquire, render, present.
    fn draw(&self) {
        {
            let state = self.inner.state.borrow();
            if state.closed || !state.configured {
                return;
            }
        }
        let Some(renderer) = self.inner.renderer.clone() else {
            return;
        };
        let Some((_target, animating)) = self.frame_pass(Some(&renderer)) else {
            return;
        };
        let (size, full) = {
            let state = self.inner.state.borrow();
            (self.inner.tracked.size.get_untracked(), state.full_damage)
        };
        let bounds = Rect::from_size(size);

        // This frame's damage.
        let mut damage = std::mem::take(&mut self.inner.state.borrow_mut().pending_damage);
        damage.add_region(&self.inner.scene.borrow_mut().take_damage());
        if full {
            damage = Region::from_rect(bounds);
        }
        damage.intersect(bounds);

        if damage.is_empty() && !animating {
            let mut state = self.inner.state.borrow_mut();
            if state.needs_commit {
                state.needs_commit = false;
                drop(state);
                if let Some(surface) = self.inner.surface.borrow().as_ref() {
                    surface.send_commit();
                }
            }
            return;
        }

        let mut present_guard = self.inner.present.borrow_mut();
        let Some(present) = present_guard.as_mut() else {
            return;
        };
        let frame = match present.acquire() {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                let mut state = self.inner.state.borrow_mut();
                state.pending_damage = damage;
                state.waiting_release = true;
                state.want_frame = true;
                return;
            }
            Err(e) => {
                log::error!("no buffer to draw into: {e}");
                self.inner.state.borrow_mut().pending_damage = damage;
                return;
            }
        };

        // What the buffer misses: this frame's damage plus that of the
        // frames since the buffer was last shown.
        let repaint = {
            let state = self.inner.state.borrow();
            let age = frame.age as usize;
            if age == 0 || age > state.damage_ring.len() + 1 {
                Region::from_rect(bounds)
            } else {
                let mut repaint = damage.clone();
                for previous in state.damage_ring.iter().take(age - 1) {
                    repaint.add_region(previous);
                }
                repaint.intersect(bounds);
                repaint
            }
        };
        let scale = frame.scale as f32;
        let waits: Vec<SemaphoreWait> = frame
            .acquire_wait
            .map(|semaphore| SemaphoreWait {
                semaphore,
                value: 0,
                stages: ash_vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            })
            .into_iter()
            .collect();
        let signals = [SemaphoreSignal {
            semaphore: frame.render_done,
            value: 0,
            stages: ash_vk::PipelineStageFlags2::ALL_COMMANDS,
        }];
        let clear = self.inner.color.get_untracked();
        let rendered = {
            let scene = self.inner.scene.borrow();
            let fonts = self.inner.fonts.borrow();
            let target = RenderTarget {
                image: &frame.image,
                old_layout: frame.old_layout,
                final_layout: frame.final_layout,
                foreign: frame.foreign,
                scale,
                damage: &repaint,
                clear: Some(clear),
                wait: &waits,
                signal: &signals,
            };
            renderer.borrow_mut().render(&scene, &target, &fonts)
        };
        if let Err(e) = rendered {
            log::error!("render failed: {e}");
            drop(present_guard);
            self.inner.state.borrow_mut().full_damage = true;
            return;
        }
        // Frees what this frame's pooled images hold once drawing stops.
        if let Some(app) = self.inner.app.upgrade() {
            app.schedule_renderer_trim();
        }

        let more = animating || self.inner.scene.borrow().has_damage();
        if more {
            present.request_frame();
        }
        // An animation step without damage still presents (an empty
        // damage list would mean the whole buffer).
        let mut buffer_damage = damage.to_pixels(scale);
        if buffer_damage.is_empty() {
            buffer_damage.push(IRect::new(0, 0, 0, 0));
        }
        let presented = present.present(frame, &buffer_damage);
        drop(present_guard);
        let mut state = self.inner.state.borrow_mut();
        if let Err(e) = presented {
            log::error!("present failed: {e}");
            state.full_damage = true;
            return;
        }
        state.full_damage = false;
        state.needs_commit = false;
        state.callback_pending = more;
        // The frame callback continues the animation or the remaining
        // damage.
        state.want_frame = state.want_frame || more;
        state.damage_ring.push_front(damage);
        state.damage_ring.truncate(self.inner.buffer_count + 1);
    }

    /// A seat event for this window (section 8's input path).
    pub(crate) fn deliver_input(&self, event: &InputEvent) {
        if self.is_closed() {
            return;
        }
        match event {
            InputEvent::KeyboardEnter { .. } => self.inner.tracked.active.set(true),
            InputEvent::KeyboardLeave { .. } => self.inner.tracked.active.set(false),
            _ => {}
        }
        batch(|| self.inner.input.handle_event(self, event));
        let handlers: Vec<InputHandler> = self
            .inner
            .handlers
            .borrow()
            .input
            .iter()
            .map(|(_, h)| h.clone())
            .collect();
        if !handlers.is_empty() {
            batch(|| {
                for handler in handlers {
                    handler(self, event);
                }
            });
        }
    }
}

/// The embedded backend's side of a window (module documentation).
impl Window {
    /// Whether the window belongs to an embedded app.
    pub(crate) fn is_embedded(&self) -> bool {
        self.inner.embedded
    }

    /// Maps an embedded window: it becomes a scene element, which gives it
    /// its size, scale and identity proxy (`crate::embedded::map_window`).
    fn map_embedded(&self) -> Result<(), Error> {
        if self.inner.kind == WindowKind::Toplevel {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::Unsupported,
                "toplevel windows are not available inside the compositor",
            )));
        }
        if self.is_closed() || self.inner.surface_proxy.borrow().is_some() {
            return Ok(());
        }
        let proxy = crate::embedded::map_window(self)?;
        *self.inner.surface_proxy.borrow_mut() = Some(proxy);
        let mut state = self.inner.state.borrow_mut();
        state.full_damage = true;
        state.damage_ring.clear();
        state.pending_damage = Region::new();
        state.timing = None;
        Ok(())
    }

    /// Removes an embedded window's element (it may map again unless
    /// closed).
    fn unmap_embedded(&self) {
        if self.inner.surface_proxy.borrow_mut().take().is_none() {
            return;
        }
        crate::embedded::unmap_window(self);
        let mut state = self.inner.state.borrow_mut();
        state.configured = false;
        state.want_frame = false;
    }

    /// The backend placed the window: its scale and logical size (a
    /// configure without a protocol).
    pub(crate) fn embedded_configure(&self, size: Size, scale: f64) {
        if self.inner.tracked.scale.get_untracked() != scale {
            self.inner.state.borrow_mut().full_damage = true;
            self.inner.tracked.scale.set(scale);
        }
        let unchanged = {
            let state = self.inner.state.borrow();
            state.configured && self.inner.tracked.size.get_untracked() == size
        };
        if unchanged {
            return;
        }
        self.configured(size);
    }

    /// Runs one frame pass of an embedded window at `time` (the frame's
    /// predicted presentation): `on_frame` handlers, the item tree, the
    /// accessibility sync; returns what to draw, `None` when the window is
    /// closed or not placed.
    pub(crate) fn embedded_frame(
        &self,
        time: Duration,
        last_presented: Option<hypertk_present::Presented>,
        renderer: Option<&RefCell<Renderer>>,
    ) -> Option<EmbeddedFrame> {
        {
            let mut state = self.inner.state.borrow_mut();
            if state.closed || !state.configured {
                return None;
            }
            state.timing = Some(FrameTiming {
                callback_time: time,
                last_presented,
                target_time: time,
            });
        }
        // The output's refresh paces the window's clock, as the client
        // backend's frame callbacks do.
        if let Some(refresh) = last_presented.and_then(|p| p.refresh) {
            self.inner.clock.set_frame_interval(refresh);
        }
        let (_, animating) = self.frame_pass(renderer)?;
        let size = self.inner.tracked.size.get_untracked();
        let bounds = Rect::from_size(size);
        let mut damage = std::mem::take(&mut self.inner.state.borrow_mut().pending_damage);
        damage.add_region(&self.inner.scene.borrow_mut().take_damage());
        let full = std::mem::replace(&mut self.inner.state.borrow_mut().full_damage, false);
        if full {
            damage = Region::from_rect(bounds);
        }
        damage.intersect(bounds);
        let more = animating || self.inner.scene.borrow().has_damage();
        {
            let mut state = self.inner.state.borrow_mut();
            state.needs_commit = false;
            state.want_frame = state.want_frame || more;
        }
        Some(EmbeddedFrame {
            animating: more,
            damage,
            size,
            scale: self.inner.tracked.scale.get_untracked(),
            clear: self.inner.color.get_untracked(),
        })
    }

    /// Lends the scene and the fonts to the embedded draw (unit embed-draw).
    #[allow(dead_code)]
    pub(crate) fn with_scene<R>(&self, f: impl FnOnce(&Scene, &FontDb) -> R) -> R {
        let scene = self.inner.scene.borrow();
        let fonts = self.inner.fonts.borrow();
        f(&scene, &fonts)
    }

    /// The next embedded frame repaints everything (a draw failed, the image
    /// was lost).
    pub(crate) fn damage_all(&self) {
        self.inner.state.borrow_mut().full_damage = true;
        self.request_frame();
    }

    /// The cursor shape the window asked for.
    pub(crate) fn cursor(&self) -> Option<CursorShape> {
        self.inner.state.borrow().cursor
    }

    /// The window's identity proxy while mapped (embedded: the element's;
    /// client: the `wl_surface`'s).
    pub(crate) fn surface_identity(&self) -> Option<Proxy> {
        self.inner.surface_proxy.borrow().clone()
    }

    /// The input region (untracked).
    pub(crate) fn input_region_untracked(&self) -> Option<Vec<Rect>> {
        self.inner.input_region.get_untracked()
    }

    /// Whether `Window::visible` is true (untracked).
    pub(crate) fn visible_untracked(&self) -> bool {
        self.inner.visible.get_untracked()
    }
}

/// Headless windows for the unit tests of groups A, B and D (group C
/// implements them; see `docs/api/hypertk.md`, "Test harness"), and for
/// `crate::testing` (feature `testing`).
#[cfg(any(test, feature = "testing"))]
impl Window {
    /// A window without a surface: a content item of `size`, scale 1,
    /// mapped and active (keyboard focus), its own scene, a window clock
    /// and a `WindowInput`; no accessibility bridge, no renderer.
    pub(crate) fn new_headless(size: Size) -> Window {
        let event_loop = match EventLoop::current() {
            Some(event_loop) => event_loop,
            None => EventLoop::new().expect("an event loop for a headless window"),
        };
        let fonts =
            crate::elements::font_db().unwrap_or_else(|| Rc::new(RefCell::new(FontDb::new())));
        let window = Window::from_parts(CoreParts {
            kind: WindowKind::Layer,
            app: Weak::new(),
            event_loop,
            renderer: None,
            fonts,
            headless: true,
            embedded: false,
            buffer_count: 1,
            title: "headless".into(),
        });
        {
            let mut state = window.inner.state.borrow_mut();
            state.configured = true;
        }
        batch(|| {
            window.inner.host.borrow().set_size(size);
            window.inner.tracked.size.set(size);
            window.inner.tracked.mapped.set(true);
            window.inner.tracked.active.set(true);
        });
        window
    }

    /// Runs the window's draw without presenting: `on_frame` handlers and
    /// `ItemTreeHost::frame` at `time` on the headless scene (renderer and
    /// image loader `None`, fonts from `crate::elements::font_db` or an
    /// empty database).
    pub(crate) fn headless_frame(&self, time: Duration) -> crate::frame::FrameOutput {
        {
            let mut state = self.inner.state.borrow_mut();
            state.headless_requested = false;
            state.timing = Some(FrameTiming {
                callback_time: time,
                last_presented: None,
                target_time: time,
            });
        }
        let output = {
            // `frame_pass` without a renderer.
            let (target, previous) = {
                let mut state = self.inner.state.borrow_mut();
                let previous = state.previous_target;
                state.previous_target = time;
                state.timing = None;
                state.phase = Phase::Handlers;
                state.animate = false;
                (time, previous)
            };
            let handlers: Vec<FrameHandler> = self
                .inner
                .handlers
                .borrow()
                .frame
                .iter()
                .map(|(_, h)| h.clone())
                .collect();
            batch(|| {
                for handler in handlers {
                    handler(self, FrameTime { target, previous });
                }
            });
            self.inner.state.borrow_mut().phase = Phase::Tree;
            let output = {
                let mut host = self.inner.host.borrow_mut();
                let mut scene = self.inner.scene.borrow_mut();
                let fonts = self.inner.fonts.borrow();
                host.frame(FrameInput {
                    scene: &mut scene,
                    renderer: None,
                    fonts: &fonts,
                    images: None,
                    scale: self.inner.tracked.scale.get_untracked() as f32,
                    time: target,
                })
            };
            let mut state = self.inner.state.borrow_mut();
            state.phase = Phase::Idle;
            if state.animate || output.animating {
                state.headless_requested = true;
            }
            output
        };
        if std::mem::take(&mut self.inner.state.borrow_mut().detach_pending) {
            self.detach_tree();
            self.destroy_content();
        }
        output
    }

    /// Delivers a seat event as the app does (state, then
    /// `WindowInput::handle_event` inside a batch, then `on_input`).
    pub(crate) fn headless_input(&self, event: &InputEvent) {
        self.deliver_input(event);
    }

    /// Whether a frame was requested (`request_frame`, `tree_changed`, a
    /// clock with tickers) since the last `headless_frame`.
    pub(crate) fn headless_frame_requested(&self) -> bool {
        self.inner.state.borrow().headless_requested
    }
}
