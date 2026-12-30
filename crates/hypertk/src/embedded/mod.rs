//! HyperTK, no upstream counterpart: the embedded backend, HyperTK inside the
//! HyperWM compositor through `hyperwm-embed` (`docs/EMBEDDED.md`, section 5).
//!
//! The client backend connects to a Wayland compositor; the embedded backend
//! is created by the compositor instead. An embedding binary passes
//! [`shell_factory`]'s factory to `hyperwm_compositor::main::main`; for every
//! shell object the compositor creates (at start and after each panic) the
//! factory builds an [`EmbeddedShell`], which at registration creates an
//! [`crate::App`] in embedded mode on the compositor's thread, the in-process
//! services ([`hypertk_svc_embed::Compositor`]) and then the application's UI
//! through the [`StartFn`]. From then on the backend:
//!
//! - turns windows into scene elements per output (layer windows by their
//!   layer, lock windows with `lock_screen`, popups over their parent), drawn
//!   into [`contract::render::ShellImage`]s on the compositor's device
//!   (section 5.4; `elements`);
//! - paces frames by the host's frame clock, with a timer fallback while
//!   `schedule_frame` answers `NotSupported` (section 5.5);
//! - routes the input the compositor offers to the windows under it, with
//!   keyboard focus, cursor shapes and popup grabs (section 5.6; `input`);
//! - runs HyperTK's event loop inside the compositor's loop through the
//!   host's `watch_fd` and `add_timer` (contract 1.5), or a [`LoopDriver`]
//!   while those answer `NotSupported` (section 5.3; `loop_driver`);
//! - locks the session through the host (section 5.7; `lock`).
//!
//! HyperWM hands over its device and draws the shell's images (section
//! 2.2). Without a Vulkan device from the host (the degraded fake host, a
//! renderer not started yet) the shell still registers and runs its
//! services, lock and dispatchers, logs once that the host cannot take
//! images yet, commits its elements without images (input regions work)
//! and draws nothing until the device appears (section 5.8).
//!
//! [`EmbeddedContext::elements`] reports the elements as committed (section
//! 5.4).
//!
//! # The pixels: the interface of `draw`, `images` and `frames`
//!
//! Unit embed-draw fills three files behind this crate-private interface;
//! the rest of the backend (unit embed-core) calls it and nothing else of
//! theirs:
//!
//! - `images::WindowImages` (`Default`): the image pool of one window on the
//!   shared device. `released(&mut self, ImageId) -> bool` takes an image
//!   back on `Event::ImageReleased` (true when it was this window's); the
//!   pool reuses an image only after that. `clear(&mut self)` drops every
//!   image when the window's element goes (the GPU is idle when a shell
//!   object drops; an unmapped window's images wait for their release).
//! - `draw::draw_window(&Gpu, &Window, &EmbeddedFrame, &mut WindowImages,
//!   ImageId) -> Option<ShellImage>`: draws the window's scene (lent by
//!   `Window::with_scene`) for one frame into a free image of its pool
//!   (premultiplied, `SHADER_READ_ONLY_OPTIMAL`, `ImageSync::QueueOrder`,
//!   always B8G8R8A8_UNORM; HDR content reaches the compositor only as an
//!   external image) with the frame's damage, and returns it under the given id (fresh for every
//!   image handed over); `None` when nothing could be drawn (it calls
//!   `Window::damage_all` when the next frame must repaint everything). It
//!   is called inside `Shell::render` only, never without a device.
//! - The external-image hook: `draw::set_external_image` (the public
//!   function re-exported here) calls [`external_image_hook`], which keeps
//!   an optional [`ExternalImage`] per layer window. While one is set, the
//!   window's frames hand that image to the compositor instead of calling
//!   `draw_window` (the backend assigns its `ImageId` and passes `color`,
//!   `format`, `layout` and `sync` through), and the backend calls its
//!   `on_released` on the matching `ImageReleased`.
//! - `frames::presented(&Presentation)`: `Event::Presented` of a frame the
//!   shell rendered (frame-time feedback; nothing else waits for it).
//!
//! `Gpu` is the shared device as this crate's Vulkan core sees it
//! (`crate::gpu::context_for_host`) with the renderer the windows share; it
//! exists once `Host::vulkan_device` answers, which is asked at
//! registration (before the application's start, so that the start already
//! finds the device when the host has one) and at the end of a shell call
//! that handled `OutputAdded` or `OutputChanged` (section 5.8). An
//! application that needs the device for more than its windows (a video
//! decoder on the compositor's device, for example) asks
//! [`EmbeddedContext::has_device`] and waits for a device that comes later
//! with [`EmbeddedContext::on_device_ready`].

mod draw;
mod elements;
mod frames;
mod images;
mod input;
pub(crate) mod lock;
mod loop_driver;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::os::fd::BorrowedFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::Timer;
use hypertk_input::CursorShape;
use hypertk_render::{Renderer, RendererOptions};
pub use hypertk_svc_embed as services;
use hypertk_wayland_client::Proxy;
pub use hyperwm_embed as contract;
use hyperwm_embed::lock::LockState;
use hyperwm_embed::output::OutputInfo;
use hyperwm_embed::render::{FrameContext, RenderOutcome};
use hyperwm_embed::scene::SceneLayer;
use hyperwm_embed::{
    Event, Host, HostError, ImageId, InputDisposition, InputEvent, OutputId, Registration,
    RestartPolicy, Shell, ShellFactory, ShellFeatures, Snapshot,
};

pub use draw::{ExternalImage, set_external_image};

use crate::app::{App, AppInner, AppOptions};
use crate::layer_window::LayerWindow;
use crate::window::Window;

/// Runs HyperTK's event loop inside the compositor's loop when the host's
/// own event-loop calls (`Host::watch_fd`, `Host::add_timer`, contract 1.5)
/// answer `NotSupported` (section 5.3).
///
/// Implemented by the embedding binary over the compositor's event loop; the
/// fake host offers one in tests. Rules for implementations:
///
/// - every wake runs as an isolated call into the shell of the host (HyperWM:
///   `hyperwm_compositor::embed::isolation::call_shell`), so a panic in it
///   restarts the shell like a panic in any shell call, events it causes are
///   queued until it returns, and it never runs while another shell call
///   runs; the backend does not catch panics itself (section 7.2);
/// - a wake is never dropped: one that would run while a shell call runs (a
///   descriptor already readable when it is armed, a deadline already past)
///   is deferred to the next iteration of the compositor's loop;
/// - `wake` may still run synchronously inside `when_readable` or `at` when
///   no shell call runs, so the backend holds no borrows while it re-arms;
/// - the driver does not take ownership of `fd` (it duplicates it when the
///   compositor's loop wants an owned descriptor);
/// - the returned guard cancels the wait when dropped; the backend drops its
///   guards in `EmbeddedShell::drop`, so nothing armed by a shell object
///   outlives it (section 7.3).
pub trait LoopDriver {
    /// Calls `wake` once when `fd` becomes readable (or on the next loop
    /// iteration when it already is); dropping the guard cancels it.
    fn when_readable(&self, fd: BorrowedFd<'_>, wake: Box<dyn FnOnce()>) -> LoopGuard;
    /// Calls `wake` once at `deadline` (or on the next loop iteration when it
    /// passed); dropping the guard cancels it.
    fn at(&self, deadline: Instant, wake: Box<dyn FnOnce()>) -> LoopGuard;
}

/// Cancels a [`LoopDriver`] wait when dropped (the driver's own value).
pub type LoopGuard = Box<dyn Any>;

/// The application's gesture handler (section 5.6): called with every
/// gesture event before windows see it; the answer at `Begin` decides
/// whether the gesture is consumed (the rest of it comes to the handler) or
/// passed to the compositor.
pub type GestureHandler =
    Box<dyn FnMut(&contract::gesture::GestureEvent) -> contract::InputDisposition>;

/// Builds the application inside a freshly registered embedded app; the
/// returned value lives as long as the shell object (dropped before the app,
/// after the GPU is idle; section 7.3).
pub type StartFn = Rc<dyn Fn(&App, &EmbeddedContext) -> Result<Box<dyn Any>, crate::Error>>;

/// How the embedded shell registers and runs (section 5.1).
#[non_exhaustive]
#[derive(Clone)]
pub struct EmbeddedOptions {
    /// The registration's name for logs (`hyper-shell`).
    pub name: String,
    /// What the shell takes over (scene, lock screen, notifications).
    pub features: ShellFeatures,
    /// The restart policy; `None` keeps the compositor's (section 7.1).
    pub restart_policy: Option<RestartPolicy>,
    /// The app's options (app id, fonts, validation); the Wayland-only
    /// fields are ignored.
    pub app: AppOptions,
    /// The compositor's loop; `None` drives HyperTK's loop only from shell
    /// calls (tests).
    pub loop_driver: Option<Rc<dyn LoopDriver>>,
}

impl EmbeddedOptions {
    /// Options for a shell called `name` that takes over the scene and the
    /// lock screen, with the compositor's restart policy and no loop driver.
    pub fn new(name: impl Into<String>, app: AppOptions) -> EmbeddedOptions {
        let mut features = ShellFeatures::default();
        features.scene = true;
        features.lock_screen = true;
        EmbeddedOptions {
            name: name.into(),
            features,
            restart_policy: None,
            app,
            loop_driver: None,
        }
    }
}

/// What the application sees of the embedding while it runs (section 5.2).
#[derive(Clone)]
pub struct EmbeddedContext {
    compositor: hypertk_svc_embed::Compositor,
    restarts: u32,
    gesture_handler: Rc<GestureSlot>,
    backend: Weak<Backend>,
}

/// One window's scene element as [`EmbeddedContext::elements`] reports it
/// (section 5.4): what the compositor was last given for it.
#[derive(Clone, Debug, PartialEq)]
pub struct ElementSnapshot {
    /// The output's connector name (`HEADLESS-1`).
    pub output: String,
    /// The element's layer.
    pub layer: SceneLayer,
    /// The window's name ([`Window::title`]: a layer window's namespace).
    pub name: String,
    /// Where the element is, in output-local logical coordinates.
    pub rect: hypertk_core::geom::Rect,
    /// Whether the element is shown: false for a window that is hidden
    /// (`Window::visible` false) or not committed yet, reported at its last
    /// placement.
    pub visible: bool,
    /// Its position within its layer on its output, back to front from 0
    /// (by the element's `z`, then creation order, as the compositor stacks
    /// them).
    pub z: u32,
    /// Whether it belongs to the lock screen.
    pub lock_screen: bool,
    /// The window's keyboard interactivity (lock windows: `Exclusive`;
    /// popups: `None`, their keyboard comes with their grab).
    pub keyboard: crate::KeyboardInteractivity,
}

/// The gesture handler, shared by the [`EmbeddedContext`] and the backend.
#[derive(Default)]
pub(crate) struct GestureSlot {
    /// Taken out while it runs (`input::run_gesture_handler`).
    pub(crate) handler: RefCell<Option<GestureHandler>>,
    /// Counts `set_gesture_handler` calls: a handler that replaced or
    /// removed itself while it ran is not put back afterwards.
    pub(crate) generation: Cell<u64>,
}

impl EmbeddedContext {
    /// The compositor's services in process.
    pub fn compositor(&self) -> &hypertk_svc_embed::Compositor {
        &self.compositor
    }

    /// How often the shell was restarted before this registration
    /// ([`Snapshot::restarts`]).
    pub fn restarts(&self) -> u32 {
        self.restarts
    }

    /// A snapshot of the shell's elements (section 5.4): the last committed
    /// scene of every output, plus the live windows that are not in it with
    /// `visible` false, ordered by output id, layer and `z`. Taken from the
    /// backend's own bookkeeping, no host call; empty once the shell object
    /// is gone.
    pub fn elements(&self) -> Vec<ElementSnapshot> {
        self.backend
            .upgrade()
            .map(|backend| elements::snapshot(&backend))
            .unwrap_or_default()
    }

    /// Whether the compositor's Vulkan device is there: `App::try_vulkan`
    /// and `App::try_renderer` answer (section 5.8). False once the shell
    /// object is gone.
    pub fn has_device(&self) -> bool {
        self.backend
            .upgrade()
            .is_some_and(|backend| backend.gpu().is_some())
    }

    /// Calls `callback` once, when the compositor's Vulkan device is there
    /// (section 5.8): at once when it already is, else at the end of the
    /// shell call in which the backend finds it (`Host::vulkan_device` is
    /// asked at registration and after `OutputAdded` or `OutputChanged`),
    /// after every window was damaged for its first image and with no state
    /// of the backend borrowed, so the callback may create windows, players
    /// or external images. The callbacks of a shell object that goes without
    /// ever finding the device are dropped uncalled (with the application's
    /// started value); a gone shell object drops `callback` at once.
    pub fn on_device_ready(&self, callback: impl FnOnce() + 'static) {
        let Some(backend) = self.backend.upgrade() else {
            return;
        };
        if backend.gpu().is_some() {
            drop(backend);
            callback();
            return;
        }
        backend.device_waiters.borrow_mut().push(Box::new(callback));
    }

    /// Sets the application's gesture handler (section 5.6), replacing the
    /// previous one; without one every gesture is passed to the compositor.
    pub fn set_gesture_handler(&self, handler: Option<GestureHandler>) {
        let slot = &self.gesture_handler;
        slot.generation.set(slot.generation.get().wrapping_add(1));
        let previous = slot.handler.replace(handler);
        // Dropped with no borrow held.
        drop(previous);
    }
}

thread_local! {
    /// The backend of the thread's running embedded app (`current`).
    static CURRENT: RefCell<Weak<Backend>> = const { RefCell::new(Weak::new()) };
}

/// The embedding of the thread's running embedded app, if any (section 5.2).
pub fn current() -> Option<EmbeddedContext> {
    CURRENT
        .with(|current| current.borrow().upgrade())
        .map(|backend| backend.context())
}

/// The factory an embedding binary hands to the compositor: one
/// [`EmbeddedShell`] per shell object (section 5.1).
pub fn shell_factory(options: EmbeddedOptions, start: StartFn) -> ShellFactory {
    Rc::new(move || Box::new(EmbeddedShell::new(options.clone(), start.clone())) as Box<dyn Shell>)
}

/// One shell object of the embedded backend (section 5.1).
pub struct EmbeddedShell {
    options: EmbeddedOptions,
    start: StartFn,
    backend: Option<Rc<Backend>>,
}

impl EmbeddedShell {
    /// A shell object that starts the application with `start` when it is
    /// registered.
    pub fn new(options: EmbeddedOptions, start: StartFn) -> EmbeddedShell {
        EmbeddedShell {
            options,
            start,
            backend: None,
        }
    }

    /// The embedding, once registered.
    pub fn context(&self) -> Option<EmbeddedContext> {
        self.backend.as_ref().map(|backend| backend.context())
    }
}

impl Shell for EmbeddedShell {
    fn registration(&self) -> Registration {
        let mut registration = Registration::new(self.options.name.clone());
        registration.features = self.options.features;
        registration.restart_policy = self.options.restart_policy;
        registration
    }

    fn registered(&mut self, host: Rc<dyn Host>, snapshot: Snapshot) {
        let backend = Backend::new(&self.options, host, snapshot);
        self.backend = Some(backend.clone());
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&backend));
        backend.start(&self.options, &self.start);
        backend.after_call();
    }

    fn event(&mut self, event: &Event) {
        if let Some(backend) = &self.backend {
            backend.handle_event(event);
            backend.after_call();
        }
    }

    fn input(&mut self, event: &InputEvent) -> InputDisposition {
        let Some(backend) = &self.backend else {
            return InputDisposition::Pass;
        };
        let disposition = input::handle(backend, event);
        backend.after_call();
        disposition
    }

    fn render(&mut self, frame: &FrameContext) -> RenderOutcome {
        let Some(backend) = &self.backend else {
            return RenderOutcome::default();
        };
        let outcome = backend.render(frame);
        backend.after_call();
        outcome
    }

    /// The compositor shuts down: the loop runs once more, so work queued
    /// for it (idle callbacks, settings written back, D-Bus replies) is
    /// done; the drop that follows cancels the rest (section 7.3).
    fn unregistering(&mut self) {
        if let Some(backend) = &self.backend {
            backend.after_call();
        }
    }
}

impl Drop for EmbeddedShell {
    /// The order of section 7.3: the loop registrations, the started value,
    /// the windows with their images and the renderer, the app, the
    /// services.
    fn drop(&mut self) {
        let Some(backend) = self.backend.take() else {
            return;
        };
        backend.loop_state.stop(&*backend.host);
        backend.stop_fallback_timer();
        let waiters = std::mem::take(&mut *backend.device_waiters.borrow_mut());
        drop(waiters);
        let started = backend.started.borrow_mut().take();
        drop(started);
        backend.close_windows();
        let gpu = backend.gpu.borrow_mut().take();
        drop(gpu);
        let app = backend.app.borrow_mut().take();
        drop(app);
        frames::forget(None);
        let locks = std::mem::take(&mut *backend.locks.borrow_mut());
        drop(locks);
        CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            if std::ptr::eq(current.as_ptr(), Rc::as_ptr(&backend)) {
                *current = Weak::new();
            }
        });
        drop(backend);
    }
}

/// The shared Vulkan device of the compositor and the renderer the windows
/// share (module documentation).
pub(crate) struct Gpu {
    /// The compositor's device in this crate's Vulkan core.
    pub(crate) context: crate::gpu::Context,
    /// The renderer on it.
    pub(crate) renderer: Rc<RefCell<Renderer>>,
}

/// How frames are paced (section 5.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FrameMode {
    /// Not tried yet.
    Unknown,
    /// `Host::schedule_frame` works: `Shell::render` draws.
    Host,
    /// `schedule_frame` answered `NotSupported`: a timer at the refresh
    /// interval runs the windows' frame passes and commits the scene.
    Timer,
}

/// Called when the compositor released an external image.
type ReleaseCallback = Box<dyn FnOnce()>;

/// The state of one registered shell object, shared with the loop wakes
/// and the windows (which hold it weakly).
pub(crate) struct Backend {
    pub(crate) host: Rc<dyn Host>,
    compositor: hypertk_svc_embed::Compositor,
    restarts: u32,
    gesture_handler: Rc<GestureSlot>,
    app: RefCell<Option<App>>,
    started: RefCell<Option<Box<dyn Any>>>,
    loop_state: loop_driver::LoopState,
    pub(crate) scene: RefCell<elements::SceneState>,
    pub(crate) input: RefCell<input::InputState>,
    gpu: RefCell<Option<Rc<Gpu>>>,
    /// Look for the device at the start of the next shell call (after an
    /// `OutputAdded` or `OutputChanged`, section 5.8).
    device_check: Cell<bool>,
    /// "The host cannot take images yet" was logged.
    no_device_logged: Cell<bool>,
    /// The callbacks of [`EmbeddedContext::on_device_ready`], called once
    /// the device is found.
    device_waiters: RefCell<Vec<Box<dyn FnOnce()>>>,
    frame_mode: Cell<FrameMode>,
    /// Outputs whose frame was asked for and not rendered yet.
    frames_requested: RefCell<BTreeSet<OutputId>>,
    /// Outputs with windows that need a frame.
    frames_wanted: RefCell<BTreeSet<OutputId>>,
    /// The frame timer of [`FrameMode::Timer`].
    fallback_timer: RefCell<Option<Timer>>,
    /// The session locks of the app (`lock`).
    locks: RefCell<Vec<Weak<crate::lock::LockInner>>>,
    lock_state: Cell<LockState>,
    pub(crate) outputs: RefCell<Vec<OutputInfo>>,
    pub(crate) focused_output: Cell<Option<OutputId>>,
    next_image: Cell<u64>,
    /// The ids of images handed over through external images, with their
    /// release callbacks.
    external_released: RefCell<Vec<(ImageId, ReleaseCallback)>>,
    /// The host methods whose `NotSupported` answer was logged (once each,
    /// section 5.8).
    unsupported_logged: RefCell<BTreeSet<&'static str>>,
}

impl Backend {
    fn new(options: &EmbeddedOptions, host: Rc<dyn Host>, snapshot: Snapshot) -> Rc<Backend> {
        let restarts = snapshot.restarts;
        let lock_state = snapshot.lock;
        let outputs: Vec<OutputInfo> = snapshot
            .outputs
            .iter()
            .filter(|o| o.enabled)
            .cloned()
            .collect();
        let focused_output = snapshot.focus.output;
        let keyboard = snapshot.keyboard.clone();
        let compositor = hypertk_svc_embed::Compositor::new(host.clone(), snapshot);
        Rc::new(Backend {
            host,
            compositor,
            restarts,
            gesture_handler: Rc::default(),
            app: RefCell::new(None),
            started: RefCell::new(None),
            loop_state: loop_driver::LoopState::new(options.loop_driver.clone()),
            scene: RefCell::new(elements::SceneState::default()),
            input: RefCell::new(input::InputState::new(keyboard.as_ref())),
            gpu: RefCell::new(None),
            device_check: Cell::new(true),
            no_device_logged: Cell::new(false),
            device_waiters: RefCell::new(Vec::new()),
            frame_mode: Cell::new(FrameMode::Unknown),
            frames_requested: RefCell::new(BTreeSet::new()),
            frames_wanted: RefCell::new(BTreeSet::new()),
            fallback_timer: RefCell::new(None),
            locks: RefCell::new(Vec::new()),
            lock_state: Cell::new(lock_state),
            outputs: RefCell::new(outputs),
            focused_output: Cell::new(focused_output),
            next_image: Cell::new(1),
            external_released: RefCell::new(Vec::new()),
            unsupported_logged: RefCell::new(BTreeSet::new()),
        })
    }

    /// Logs a host method's error: `NotSupported` once per method at `info`
    /// for the shell object's life (section 5.8), anything else at `level`
    /// on every call.
    pub(crate) fn host_error(&self, method: &'static str, error: &HostError, level: log::Level) {
        if matches!(error, HostError::NotSupported(_)) {
            if self.unsupported_logged.borrow_mut().insert(method) {
                log::info!("the compositor does not support {method} yet");
            }
        } else {
            log::log!(level, "{method}: {error}");
        }
    }

    fn context(self: &Rc<Backend>) -> EmbeddedContext {
        EmbeddedContext {
            compositor: self.compositor.clone(),
            restarts: self.restarts,
            gesture_handler: self.gesture_handler.clone(),
            backend: Rc::downgrade(self),
        }
    }

    /// Creates the app, starts the loop and runs the application's start
    /// (section 5.1). A failure is logged: the shell stays registered with
    /// its services and without a UI.
    fn start(self: &Rc<Backend>, options: &EmbeddedOptions, start: &StartFn) {
        let outputs = self.outputs.borrow().clone();
        let app = match App::new_embedded(&options.app, Rc::downgrade(self), &outputs) {
            Ok(app) => app,
            Err(e) => {
                log::error!("the embedded app could not start: {e}");
                return;
            }
        };
        *self.app.borrow_mut() = Some(app.clone());
        self.loop_state.start(self, &app.event_loop());
        // The device is looked for before the application's start, so that
        // the start finds it when the host already has one (`App::try_vulkan`).
        if self.device_check.replace(false) {
            self.look_for_device();
        }
        let context = self.context();
        match start(&app, &context) {
            Ok(value) => *self.started.borrow_mut() = Some(value),
            Err(e) => log::error!("the embedded shell did not start: {e}"),
        }
    }

    /// The app, while it runs.
    pub(crate) fn app(&self) -> Option<App> {
        self.app.borrow().clone()
    }

    /// What every shell call and every loop wake ends with: the device
    /// lookup when one is due, the loop's dispatch, the scene's commits, the
    /// frame requests, the loop re-armed (sections 5.3, 5.5, 5.8).
    pub(crate) fn after_call(self: &Rc<Backend>) {
        if self.device_check.replace(false) {
            self.look_for_device();
        }
        if let Some(app) = self.app() {
            self.loop_state.dispatch(&app.event_loop());
        }
        elements::flush(self);
        input::apply_focus(self);
        self.request_frames();
        if let Some(app) = self.app() {
            self.loop_state.rearm(self, &app.event_loop());
        }
    }

    /// One cheap `Host::vulkan_device` call; the renderer once it answers
    /// (section 5.8).
    fn look_for_device(self: &Rc<Backend>) {
        if self.gpu.borrow().is_some() {
            return;
        }
        let Some(device) = self.host.vulkan_device() else {
            if !self.no_device_logged.replace(true) {
                log::info!("the host cannot take images yet");
            }
            return;
        };
        let gpu = crate::gpu::context_for_host(&device).and_then(|context| {
            let renderer = Renderer::new(&context, RendererOptions::default())?;
            Ok(Gpu {
                context,
                renderer: Rc::new(RefCell::new(renderer)),
            })
        });
        match gpu {
            Ok(gpu) => {
                log::info!("drawing on the compositor's device");
                *self.gpu.borrow_mut() = Some(Rc::new(gpu));
                // Every window draws its first image.
                elements::damage_all(self);
                // Taken first: a callback may wait for the device again.
                let waiters = std::mem::take(&mut *self.device_waiters.borrow_mut());
                for waiter in waiters {
                    waiter();
                }
            }
            Err(e) => {
                if !self.no_device_logged.replace(true) {
                    log::info!("the host cannot take images yet ({e})");
                }
            }
        }
    }

    /// The shared device, once the host has one.
    pub(crate) fn gpu(&self) -> Option<Rc<Gpu>> {
        self.gpu.borrow().clone()
    }

    /// A fresh image id (never reused by this shell object).
    pub(crate) fn next_image_id(&self) -> ImageId {
        let id = self.next_image.get();
        self.next_image.set(id + 1);
        ImageId(id)
    }

    fn handle_event(self: &Rc<Backend>, event: &Event) {
        self.compositor.handle_event(event);
        match event {
            Event::OutputAdded(info) | Event::OutputChanged(info) => {
                {
                    let mut outputs = self.outputs.borrow_mut();
                    outputs.retain(|o| o.id != info.id);
                    if info.enabled {
                        outputs.push(info.clone());
                    }
                }
                if info.focused {
                    self.focused_output.set(Some(info.id));
                }
                if let Some(app) = self.app() {
                    app.screens().output_changed(info);
                }
                self.device_check.set(true);
                elements::outputs_changed(self);
            }
            Event::OutputRemoved(id) => {
                self.outputs.borrow_mut().retain(|o| o.id != *id);
                if let Some(app) = self.app() {
                    app.screens().output_removed(*id);
                }
                elements::output_removed(self, *id);
                frames::forget(Some(*id));
            }
            Event::OutputFocused(id) => self.focused_output.set(Some(*id)),
            Event::WindowFocused(Some(_)) => input::focus_taken(self),
            Event::KeyboardFocusLost(element) => input::focus_lost(self, *element),
            Event::KeyboardChanged(state) => self.input.borrow_mut().keyboard_changed(state),
            Event::GrabEnded(grab) => input::grab_ended(self, *grab),
            Event::LockChanged(state) => self.lock_changed(*state),
            Event::ImageReleased(image) => self.image_released(*image),
            Event::Presented(presentation) => frames::presented(presentation),
            _ => {}
        }
    }

    fn lock_changed(&self, state: LockState) {
        self.lock_state.set(state);
        let locks: Vec<crate::lock::SessionLock> = self
            .locks
            .borrow()
            .iter()
            .filter_map(crate::lock::SessionLock::upgrade)
            .collect();
        for lock in locks {
            match state {
                LockState::Locked { .. } if lock::held_by_shell(state) => lock.embedded_locked(),
                LockState::Unlocked => lock.embedded_finished(),
                _ => {}
            }
        }
    }

    /// The state of the compositor's session lock.
    pub(crate) fn lock_state(&self) -> LockState {
        self.lock_state.get()
    }

    /// Registers a session lock of the app (for `LockChanged`).
    pub(crate) fn add_lock(&self, lock: &crate::lock::SessionLock) {
        let mut locks = self.locks.borrow_mut();
        locks.retain(|weak| weak.strong_count() > 0);
        locks.push(lock.downgrade());
    }

    fn image_released(self: &Rc<Backend>, image: ImageId) {
        let callback = {
            let mut released = self.external_released.borrow_mut();
            released
                .iter()
                .position(|(id, _)| *id == image)
                .map(|index| released.remove(index).1)
        };
        if let Some(callback) = callback {
            callback();
            return;
        }
        elements::image_released(self, image);
    }

    /// Remembers the release callback of an external image handed over as
    /// `image`.
    pub(crate) fn on_external_released(&self, image: ImageId, callback: ReleaseCallback) {
        self.external_released.borrow_mut().push((image, callback));
    }

    /// A window of `output` needs a frame (section 5.5).
    pub(crate) fn want_frame(&self, output: OutputId) {
        self.frames_wanted.borrow_mut().insert(output);
    }

    /// Asks for the frames the windows want: `schedule_frame`, or the
    /// fallback timer while that answers `NotSupported` (section 5.5).
    fn request_frames(self: &Rc<Backend>) {
        let wanted = std::mem::take(&mut *self.frames_wanted.borrow_mut());
        if wanted.is_empty() {
            return;
        }
        if self.frame_mode.get() != FrameMode::Timer {
            for output in &wanted {
                if self.frames_requested.borrow().contains(output) {
                    continue;
                }
                match self.host.schedule_frame(*output) {
                    Ok(()) => {
                        self.frame_mode.set(FrameMode::Host);
                        self.frames_requested.borrow_mut().insert(*output);
                    }
                    Err(HostError::NotSupported(_)) => {
                        log::info!(
                            "the host does not schedule frames; animating on a timer instead"
                        );
                        self.frame_mode.set(FrameMode::Timer);
                        break;
                    }
                    Err(e) => log::debug!("no frame of output {}: {e}", output.0),
                }
            }
        }
        if self.frame_mode.get() == FrameMode::Timer {
            self.frames_wanted.borrow_mut().extend(wanted);
            self.start_fallback_timer();
        }
    }

    /// Starts the frame timer of [`FrameMode::Timer`] at the refresh
    /// interval of the fastest output (60 Hz when unknown).
    fn start_fallback_timer(self: &Rc<Backend>) {
        let Some(app) = self.app() else {
            return;
        };
        if self
            .fallback_timer
            .borrow()
            .as_ref()
            .is_some_and(Timer::is_active)
        {
            return;
        }
        let interval = self.refresh_interval();
        let timer = match self.fallback_timer.borrow_mut().take() {
            Some(timer) => timer,
            None => {
                let weak = Rc::downgrade(self);
                match Timer::new(&app.event_loop(), move || {
                    if let Some(backend) = weak.upgrade() {
                        backend.fallback_frame();
                    }
                }) {
                    Ok(timer) => timer,
                    Err(e) => {
                        log::warn!("no frame timer: {e}");
                        return;
                    }
                }
            }
        };
        timer.start(interval);
        *self.fallback_timer.borrow_mut() = Some(timer);
    }

    fn stop_fallback_timer(&self) {
        let timer = self.fallback_timer.borrow_mut().take();
        drop(timer);
    }

    /// The shortest refresh interval of the outputs (16.666 ms when none is
    /// known).
    fn refresh_interval(&self) -> Duration {
        self.outputs
            .borrow()
            .iter()
            .filter_map(|o| o.mode.map(|m| m.refresh_mhz))
            .filter(|&mhz| mhz > 0)
            .max()
            .map_or(Duration::from_micros(16_666), |mhz| {
                Duration::from_nanos(1_000_000_000_000 / u64::from(mhz))
            })
    }

    /// A frame of the fallback timer: the frame passes of the windows that
    /// want one (animations, layout), then the scene's commits; the timer
    /// runs again only while something animates (section 5.5).
    fn fallback_frame(self: &Rc<Backend>) {
        let outputs = std::mem::take(&mut *self.frames_wanted.borrow_mut());
        let time = crate::window::monotonic_now();
        let mut again = false;
        for output in outputs {
            again |= elements::frame_passes(self, output, time);
        }
        elements::flush(self);
        if again || !self.frames_wanted.borrow().is_empty() {
            self.start_fallback_timer();
        }
    }

    /// `Shell::render`: the dirty windows of the frame's output draw (with
    /// a device) and the scene of that output (section 5.5).
    fn render(self: &Rc<Backend>, frame: &FrameContext) -> RenderOutcome {
        self.frames_requested.borrow_mut().remove(&frame.output);
        self.frame_mode.set(FrameMode::Host);
        let outcome = elements::render(self, frame);
        if outcome.needs_frame {
            // The host schedules the next frame for `needs_frame`.
            self.frames_requested.borrow_mut().insert(frame.output);
        }
        outcome
    }

    /// Closes the app's windows (`EmbeddedShell::drop`).
    fn close_windows(&self) {
        let Some(app) = self.app() else {
            return;
        };
        for window in app.windows() {
            window.close();
        }
        self.scene.borrow_mut().clear();
    }
}

/// The backend of an embedded app's window.
fn backend_of(window: &Window) -> Option<Rc<Backend>> {
    window.inner.app.upgrade()?.embedded.as_ref()?.upgrade()
}

/// The shared device of an embedded app (`App::try_vulkan`,
/// `App::try_renderer`).
pub(crate) fn gpu_of(app: &AppInner) -> Option<(crate::gpu::Context, Rc<RefCell<Renderer>>)> {
    let gpu = app.embedded.as_ref()?.upgrade()?.gpu()?;
    Some((gpu.context.clone(), gpu.renderer.clone()))
}

/// Maps an embedded window: allocates its element (stable for the window's
/// life), places it and returns its identity proxy for input events.
pub(crate) fn map_window(window: &Window) -> Result<Proxy, crate::Error> {
    let Some(backend) = backend_of(window) else {
        return Err(crate::Error::Io(std::io::Error::from(
            std::io::ErrorKind::NotConnected,
        )));
    };
    elements::map(&backend, window)
}

/// Removes an embedded window's element.
pub(crate) fn unmap_window(window: &Window) {
    if let Some(backend) = backend_of(window) {
        elements::unmap(&backend, window);
        input::window_gone(&backend, window);
    }
}

/// Something that places an embedded window changed (props, input region,
/// a popup's options): it is placed again with the next commit.
pub(crate) fn window_changed(window: &Window) {
    if let Some(backend) = backend_of(window) {
        elements::changed(&backend);
    }
}

/// An embedded window wants a frame.
pub(crate) fn window_needs_frame(window: &Window) {
    if let Some(backend) = backend_of(window) {
        elements::needs_frame(&backend, window);
    }
}

/// An embedded window changed its cursor shape.
pub(crate) fn cursor_changed(window: &Window, shape: CursorShape) {
    if let Some(backend) = backend_of(window) {
        input::cursor_changed(&backend, window, shape);
    }
}

/// The external-image hook of `set_external_image` (module documentation):
/// shows `image` as the whole content of `window` from its next frame on,
/// or with `None` goes back to the scene. Fails with `Unsupported` without
/// the embedded backend or without a device.
pub(crate) fn external_image_hook(
    window: &LayerWindow,
    image: Option<ExternalImage>,
) -> Result<(), crate::Error> {
    let unsupported = || {
        crate::Error::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "external images need the embedded backend with a device",
        ))
    };
    let backend = backend_of(window).ok_or_else(unsupported)?;
    if backend.gpu().is_none() {
        return Err(unsupported());
    }
    elements::set_external(&backend, window, image);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use hypertk_fake_host::{FakeHost, FakeHostOptions, OutputSpec};
    use hyperwm_embed::output::OutputInfo;
    use hyperwm_embed::render::VulkanDevice;
    use hyperwm_embed::{Event, Host, OutputId, Shell, Snapshot};

    use super::{EmbeddedContext, EmbeddedOptions, EmbeddedShell};
    use crate::{App, AppOptions};

    /// A host whose device comes only once `ready` is set (a compositor whose
    /// renderer starts after the shell): the device is the fake host's.
    struct LateDevice {
        device_of: FakeHost,
        ready: Cell<bool>,
    }

    impl Host for LateDevice {
        fn outputs(&self) -> Vec<OutputInfo> {
            self.device_of.outputs()
        }

        fn output(&self, output: OutputId) -> Option<OutputInfo> {
            self.device_of.output(output)
        }

        fn vulkan_device(&self) -> Option<VulkanDevice> {
            if self.ready.get() {
                self.device_of.vulkan_device()
            } else {
                None
            }
        }
    }

    fn options() -> EmbeddedOptions {
        EmbeddedOptions::new(
            "embedded-test",
            AppOptions {
                app_id: "embedded-test".into(),
                disable_accessibility: true,
                ..AppOptions::default()
            },
        )
    }

    /// A registered shell, whether its start found the device, and how
    /// often its `on_device_ready` callback ran.
    type Registered = (EmbeddedShell, Rc<Cell<Option<bool>>>, Rc<Cell<u32>>);

    /// Registers a shell on `host` whose start records whether it found the
    /// device and counts the `on_device_ready` callbacks.
    fn register(host: &Rc<LateDevice>) -> Registered {
        let found_at_start: Rc<Cell<Option<bool>>> = Rc::default();
        let ready_calls: Rc<Cell<u32>> = Rc::default();
        let (found, calls) = (found_at_start.clone(), ready_calls.clone());
        let mut shell = EmbeddedShell::new(
            options(),
            Rc::new(move |app: &App, context: &EmbeddedContext| {
                found.set(Some(context.has_device() && app.try_vulkan().is_some()));
                let calls = calls.clone();
                context.on_device_ready(move || calls.set(calls.get() + 1));
                Ok(Box::new(()) as Box<dyn Any>)
            }),
        );
        let mut snapshot = Snapshot::default();
        snapshot.outputs = host.outputs();
        let dyn_host: Rc<dyn Host> = host.clone();
        shell.registered(dyn_host, snapshot);
        (shell, found_at_start, ready_calls)
    }

    fn late_device(ready: bool) -> Rc<LateDevice> {
        Rc::new(LateDevice {
            device_of: FakeHost::new(FakeHostOptions::with_outputs(vec![OutputSpec::new(
                "HEADLESS-1",
                800,
                600,
            )])),
            ready: Cell::new(ready),
        })
    }

    #[test]
    fn the_start_finds_a_device_the_host_already_has() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        if !hypertk_fake_host::testing::device_or_skip() {
            return;
        }
        let host = late_device(true);
        let (mut shell, found_at_start, ready_calls) = register(&host);
        assert_eq!(
            found_at_start.get(),
            Some(true),
            "looked for before the start"
        );
        assert_eq!(
            ready_calls.get(),
            1,
            "a device already there: called at once"
        );
        shell.unregistering();
        drop(shell);
    }

    #[test]
    fn a_device_that_comes_later_calls_the_waiting_callbacks_once() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        if !hypertk_fake_host::testing::device_or_skip() {
            return;
        }
        let host = late_device(false);
        let (mut shell, found_at_start, ready_calls) = register(&host);
        assert_eq!(found_at_start.get(), Some(false));
        assert_eq!(ready_calls.get(), 0, "no device yet");
        let context = shell.context().expect("registered");
        assert!(!context.has_device());
        let output = host.outputs().remove(0);
        // Without an output event the device is not asked for again.
        host.ready.set(true);
        shell.event(&Event::Submap(String::new()));
        assert_eq!(ready_calls.get(), 0);
        shell.event(&Event::OutputChanged(output.clone()));
        assert!(context.has_device());
        assert_eq!(ready_calls.get(), 1, "called when the device came");
        shell.event(&Event::OutputChanged(output));
        assert_eq!(ready_calls.get(), 1, "called once");
        // A callback added now runs at once.
        let late = Rc::new(RefCell::new(false));
        let mark = late.clone();
        context.on_device_ready(move || *mark.borrow_mut() = true);
        assert!(*late.borrow());
        shell.unregistering();
        drop(shell);
        assert!(!context.has_device(), "the shell object is gone");
    }

    #[test]
    fn the_callbacks_of_a_shell_that_never_finds_the_device_are_dropped() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let host = late_device(false);
        let (mut shell, _, ready_calls) = register(&host);
        let context = shell.context().expect("registered");
        let held = Rc::new(());
        let kept = held.clone();
        context.on_device_ready(move || drop(kept));
        assert_eq!(Rc::strong_count(&held), 2);
        shell.unregistering();
        drop(shell);
        assert_eq!(Rc::strong_count(&held), 1, "dropped with the shell object");
        assert_eq!(ready_calls.get(), 0);
        // A gone shell object drops a new callback at once.
        let kept = held.clone();
        context.on_device_ready(move || drop(kept));
        assert_eq!(Rc::strong_count(&held), 1);
    }
}
