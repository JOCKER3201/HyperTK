//! HyperTK, no upstream counterpart: the application object. Group C
//! (tk-windows).
//!
//! [`App`] owns the process-wide toolkit state: the event loop (created
//! first), the Wayland connection plugged into it with [`WaylandSource`],
//! the globals, presentation, Vulkan, the renderer, fonts, the seat and,
//! from batch 2 on, the clipboard (`hypertk_input::Clipboard`), the screens
//! model, the image loader and icon theme, the settings sources (the Lua
//! settings of [`App::lua_settings`]; dconf with feature `dconf`), and the
//! windows. Batch 1's code below is kept working; group C extends it.
//!
//! Batch 2 additions to `App::new` (in this order after the seat): the
//! clipboard; the screens (`crate::screens`: every `wl_output` bound with
//! its `zxdg_output_v1`, one round trip so their names and geometry are
//! known before `new` returns); the icon theme
//! (`AppOptions::icon_theme`, else `hicolor`) and the image loader; then
//! `crate::elements::set_font_db` and `set_image_loader`; the thread's
//! current app (`App::current`). Seat events are routed as in batch 1, to
//! the window whose surface they name (popups and lock surfaces
//! included), which forwards them to `crate::dispatch::WindowInput` inside
//! a batch.
//!
//! Fleet 4 adds the embedded mode (`App::new_embedded`, docs/EMBEDDED.md
//! section 5.1): the app of HyperTK's embedded backend inside the HyperWM
//! compositor. It has the event loop (without signals: the compositor's own),
//! the fonts, the screens (from the compositor's outputs), the image loader,
//! the settings sources and the windows, but no Wayland compositor: what only the client
//! backend has (presentation, its Vulkan device and renderer, the shell
//! globals) lives in [`ClientState`], which the embedded app lacks. The
//! connection, the globals, the seat and the clipboard exist in both modes;
//! in embedded mode they are inert: a connection without a server that
//! offers no globals, a seat without devices and a clipboard local to the
//! process, so that code written for the client backend degrades instead of
//! failing (it should still not use them when embedded).

#[cfg(feature = "dconf")]
use std::cell::Cell;
use std::cell::{OnceCell, RefCell};
use std::io;
use std::io::Write;
use std::ops::Deref;
use std::os::unix::net::UnixStream;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Interest, Readiness, Registration, Source, Timer, XdgDirs};
#[cfg(feature = "dconf")]
use hypertk_dconf::{Change, Client, ClientOptions, SchemaSource, Settings, SettingsError};
use hypertk_image::{IconTheme, ImageLoader};
use hypertk_input::{Clipboard, InputEvent, MotionAction, Seat};
use hypertk_present::PresentContext;
use hypertk_protocols::ext_session_lock_v1::{
    CcExtSessionLockManagerV1, EXT_SESSION_LOCK_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::wlr_layer_shell_unstable_v1::{
    CcZwlrLayerShellV1, ZWLR_LAYER_SHELL_V1_INTERFACE,
};
use hypertk_protocols::xdg_activation_v1::{CcXdgActivationV1, XDG_ACTIVATION_V1_INTERFACE};
use hypertk_protocols::xdg_shell::{CcXdgWmBase, XDG_WM_BASE_INTERFACE};
use hypertk_protocols::{BindError, GlobalList};
use hypertk_render::{Renderer, RendererOptions};
use hypertk_text::FontDb;
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::animation::FrameClock;
#[cfg(feature = "dconf")]
use crate::reactive::{Subscription, batch};
use crate::screens::Screens;
use crate::window::Window;
use crate::{Error, VERSION};

/// Plugs a Wayland connection into a `hypertk_core::EventLoop`: before each
/// wait `dispatch_pending` until `prepare_read` succeeds, then `flush`
/// (while the socket is full, [`Source::interest`] adds `WRITABLE`); after
/// the wait `read_events` when readable, else `cancel_read`; then
/// `dispatch_pending`.
pub struct WaylandSource {
    conn: Connection,
    /// `prepare_read` succeeded and neither `read_events` nor `cancel_read`
    /// followed yet.
    reading: bool,
    /// The last flush hit a full socket.
    want_write: bool,
    /// A fatal error was reported; the source stays quiet.
    dead: bool,
}

impl WaylandSource {
    /// A source for `conn`; register it with
    /// `event_loop.add_source(conn.get_fd(), Interest::READABLE, source)`.
    pub fn new(conn: Connection) -> WaylandSource {
        WaylandSource {
            conn,
            reading: false,
            want_write: false,
            dead: false,
        }
    }

    /// Logs a fatal connection error and quits the loop with exit code 1.
    fn fatal(&mut self, error: &io::Error) {
        if self.dead {
            return;
        }
        self.dead = true;
        match self.conn.protocol_error() {
            Some(protocol) => log::error!("Wayland protocol error: {protocol}"),
            None => log::error!("Wayland connection failed: {error}"),
        }
        if let Some(event_loop) = EventLoop::current() {
            event_loop.quit(1);
        }
    }
}

impl Source for WaylandSource {
    fn prepare(&mut self) -> bool {
        if self.dead {
            return false;
        }
        if self.reading {
            // A previous iteration did not dispatch us; start over.
            self.conn.cancel_read();
            self.reading = false;
        }
        loop {
            match self.conn.prepare_read() {
                Ok(()) => {
                    self.reading = true;
                    break;
                }
                Err(_) => {
                    if let Err(e) = self.conn.dispatch_pending() {
                        self.fatal(&e);
                        return false;
                    }
                    if let Some(e) = self.conn.get_error() {
                        self.fatal(&e);
                        return false;
                    }
                }
            }
        }
        match self.conn.flush() {
            Ok(_) => self.want_write = false,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.want_write = true,
            Err(e) => {
                self.conn.cancel_read();
                self.reading = false;
                self.fatal(&e);
            }
        }
        false
    }

    fn interest(&self) -> Option<Interest> {
        if self.dead {
            Some(Interest::NONE)
        } else if self.want_write {
            Some(Interest::READABLE | Interest::WRITABLE)
        } else {
            Some(Interest::READABLE)
        }
    }

    fn dispatch(&mut self, readiness: Readiness) {
        if self.dead {
            return;
        }
        if self.reading {
            self.reading = false;
            let readable = readiness.contains(Readiness::READABLE)
                || readiness.contains(Readiness::HANGUP)
                || readiness.contains(Readiness::ERROR);
            if readable {
                if let Err(e) = self.conn.read_events()
                    && e.kind() != io::ErrorKind::WouldBlock
                {
                    self.fatal(&e);
                    return;
                }
            } else {
                self.conn.cancel_read();
            }
        }
        if let Err(e) = self.conn.dispatch_pending() {
            self.fatal(&e);
        }
    }
}

/// How to start an [`App`].
#[derive(Clone, Debug, Default)]
pub struct AppOptions {
    /// The application id (logs, Vulkan application name, AT-SPI name,
    /// the IPC socket's default name).
    pub app_id: String,
    /// The Wayland display; `None`: `$WAYLAND_DISPLAY`.
    pub wayland_display: Option<String>,
    /// Vulkan validation layers.
    pub validation: bool,
    /// Present through `wl_shm` even when dmabuf works.
    pub force_shm: bool,
    /// The freedesktop icon theme (`None`: `hicolor`; the shell passes its
    /// setting).
    pub icon_theme: Option<String>,
    /// No accessibility adapters for the windows (tests without a bus).
    pub disable_accessibility: bool,
}

#[cfg(feature = "dconf")]
type DconfHandler = Rc<dyn Fn(&Change)>;

/// A watcher of a dconf directory.
#[cfg(feature = "dconf")]
struct DconfWatcher {
    id: u64,
    dir: String,
    handler: DconfHandler,
}

/// The app's dconf client and its watchers.
#[cfg(feature = "dconf")]
struct DconfState {
    client: Rc<Client>,
    _registration: Registration,
    watchers: RefCell<Vec<DconfWatcher>>,
    next_id: Cell<u64>,
}

#[cfg(feature = "dconf")]
impl DconfState {
    /// Passes the client's pending changes to the watchers of their paths.
    fn dispatch(&self) {
        let changes = self.client.dispatch();
        if let Some(error) = self.client.take_error() {
            log::warn!("dconf: {error}");
        }
        if changes.is_empty() {
            return;
        }
        batch(|| {
            for change in &changes {
                let paths = change.full_paths();
                let handlers: Vec<DconfHandler> = self
                    .watchers
                    .borrow()
                    .iter()
                    .filter(|w| {
                        paths
                            .iter()
                            .any(|p| p.starts_with(&w.dir) || w.dir.starts_with(p.as_str()))
                    })
                    .map(|w| w.handler.clone())
                    .collect();
                for handler in handlers {
                    handler(change);
                }
            }
        });
    }
}

thread_local! {
    /// The thread's app (`App::current`).
    static CURRENT: RefCell<Weak<AppInner>> = const { RefCell::new(Weak::new()) };
}

/// What only the client backend has: presentation, its own Vulkan device
/// and renderer, and the shell globals bound on first use. The embedded app
/// has none of it ([`AppInner`] derefs to it and panics there; the embedded
/// paths never reach it).
pub(crate) struct ClientState {
    pub(crate) present: PresentContext,
    pub(crate) vulkan: crate::gpu::Context,
    pub(crate) renderer: Rc<RefCell<Renderer>>,
    /// Trims the renderer once no window drew for a while
    /// ([`AppInner::schedule_renderer_trim`]).
    renderer_trim: Timer,
    pub(crate) force_shm: bool,
    pub(crate) _wayland: Registration,
    pub(crate) layer_shell: OnceCell<Result<Sp<CcZwlrLayerShellV1>, BindError>>,
    pub(crate) xdg_wm_base: OnceCell<Result<Sp<CcXdgWmBase>, BindError>>,
    pub(crate) lock_manager: OnceCell<Result<Sp<CcExtSessionLockManagerV1>, BindError>>,
}

pub(crate) struct AppInner {
    pub(crate) event_loop: EventLoop,
    /// The client backend's state; `None` in embedded mode.
    client: Option<ClientState>,
    /// The embedded backend that owns this app; `None` with the client
    /// backend.
    pub(crate) embedded: Option<Weak<crate::embedded::Backend>>,
    /// The compositor's connection; in embedded mode an inert one (module
    /// documentation).
    pub(crate) conn: Connection,
    pub(crate) globals: Rc<GlobalList>,
    pub(crate) fonts: Rc<RefCell<FontDb>>,
    pub(crate) seat: Rc<Seat>,
    pub(crate) clipboard: Rc<Clipboard>,
    pub(crate) screens: Screens,
    pub(crate) icon_theme: RefCell<IconTheme>,
    pub(crate) image_loader: RefCell<Rc<ImageLoader>>,
    #[cfg(feature = "dconf")]
    dconf: OnceCell<Rc<DconfState>>,
    /// The programs' Lua settings sources ([`App::lua_settings`]).
    lua_settings: RefCell<Vec<crate::settings::LuaSettings>>,
    pub(crate) app_id: String,
    pub(crate) disable_accessibility: bool,
    startup_token: Option<String>,
    pub(crate) activation: OnceCell<Option<Sp<CcXdgActivationV1>>>,
    /// Embedded mode: the other end of the inert connection, open while the
    /// app lives so that writes on the connection never fail (nothing reads
    /// them).
    _inert_peer: Option<UnixStream>,
    /// The open windows, in creation order.
    pub(crate) windows: RefCell<Vec<Window>>,
    pub(crate) keyboard_focus: RefCell<Option<Proxy>>,
    pub(crate) pointer_focus: RefCell<Option<Proxy>>,
}

impl Deref for AppInner {
    type Target = ClientState;

    /// The client backend's state.
    ///
    /// # Panics
    ///
    /// In embedded mode, which has no Wayland compositor (the embedded paths
    /// never get here).
    fn deref(&self) -> &ClientState {
        match &self.client {
            Some(client) => client,
            None => panic!("a Wayland-only part of the app was used in embedded mode"),
        }
    }
}

impl Drop for AppInner {
    fn drop(&mut self) {
        if self.client.is_some() {
            return;
        }
        // An embedded app leaves no thread-local behind (docs/EMBEDDED.md
        // section 7.4): the next shell object on this thread starts clean.
        CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            if std::ptr::eq(current.as_ptr(), self) {
                *current = Weak::new();
            }
        });
        // The duration scale returns to its default, the fonts are released,
        // the image loader (which holds the app's loop) and the windows'
        // queued scene removals go (section 7.4 lists what stays).
        crate::animation::set_duration_scale(1.0);
        crate::elements::set_font_db(Rc::new(RefCell::new(FontDb::new())));
        crate::elements::clear_image_loader();
        crate::frame::clear_removals();
        self.event_loop.release_current();
    }
}

/// The inert compositor connection of an embedded app: a connection over one
/// end of a socket pair whose other end answers the first round trip (an
/// empty registry) and then stays silent; nothing sent on it is read.
pub(crate) struct InertConnection {
    pub(crate) conn: Connection,
    pub(crate) globals: Rc<GlobalList>,
    _peer: UnixStream,
}

impl InertConnection {
    pub(crate) fn new() -> Result<InertConnection, Error> {
        let (end, mut peer) = UnixStream::pair()?;
        // The answer to `GlobalList::new`'s round trip: the registry is
        // object 2 and the round trip's callback object 3 of the fresh
        // connection; `wl_callback.done` (opcode 0) on 3, then
        // `wl_display.delete_id(3)` (object 1, opcode 1). Each message is a
        // header of the object id and `size << 16 | opcode`, then one u32.
        let mut answer = Vec::with_capacity(24);
        for (object, opcode, argument) in [(3u32, 0u32, 0u32), (1, 1, 3)] {
            answer.extend_from_slice(&object.to_ne_bytes());
            answer.extend_from_slice(&((12u32 << 16) | opcode).to_ne_bytes());
            answer.extend_from_slice(&argument.to_ne_bytes());
        }
        peer.write_all(&answer)?;
        let conn = Connection::connect_to_fd(end.into())?;
        let globals = Rc::new(GlobalList::new(&conn)?);
        Ok(InertConnection {
            conn,
            globals,
            _peer: peer,
        })
    }
}

/// The process-wide toolkit state. Cheap to clone (a handle); `!Send`.
#[derive(Clone)]
pub struct App {
    pub(crate) inner: Rc<AppInner>,
}

impl App {
    /// Creates the event loop (call first in `main`), connects, binds the
    /// globals, reads the dmabuf feedback, creates the Vulkan context on the
    /// compositor's device (pipeline cache in `$XDG_CACHE_HOME/hypertk/`),
    /// the renderer, the font database (system fonts) and the seat; then
    /// the batch 2 state (see the module documentation).
    pub fn new(options: AppOptions) -> Result<App, Error> {
        let event_loop = EventLoop::new()?;
        let conn = Connection::connect(options.wayland_display.as_deref())?;
        let globals = Rc::new(GlobalList::new(&conn)?);
        let wayland = event_loop.add_source(
            conn.get_fd(),
            Interest::READABLE,
            WaylandSource::new(conn.clone()),
        )?;
        let present = PresentContext::new(&conn, &globals, &event_loop)?;
        let mut vk_options = present.vulkan_options();
        vk_options.application_name = options.app_id.clone();
        vk_options.validation = options.validation;
        vk_options.allow_software = true;
        vk_options.pipeline_cache_path = XdgDirs::from_env()
            .cache_home
            .map(|dir| dir.join("hypertk").join("pipeline-cache.bin"));
        let vulkan = crate::gpu::Context::new(&vk_options)?;
        let renderer = Rc::new(RefCell::new(Renderer::new(
            &vulkan,
            RendererOptions::default(),
        )?));
        // Frames trim the renderer's pools themselves; when the windows
        // stop drawing, this timer frees what the last frames kept.
        let renderer_trim = {
            let renderer = Rc::downgrade(&renderer);
            Timer::new(&event_loop, move || {
                if let Some(renderer) = renderer.upgrade()
                    && let Ok(mut renderer) = renderer.try_borrow_mut()
                {
                    renderer.trim();
                }
            })?
        };
        let mut fonts = FontDb::new();
        if let Err(e) = fonts.load_system_fonts() {
            log::warn!("system fonts: {e}");
        }
        let fonts = Rc::new(RefCell::new(fonts));
        let seat = Rc::new(Seat::new(&conn, &globals, &event_loop)?);
        // Batch 2, in the contract's order.
        let clipboard = Rc::new(Clipboard::new(&conn, &globals, &seat, &event_loop)?);
        let screens = Screens::new(&conn, &globals);
        if let Err(e) = conn.roundtrip() {
            log::warn!("outputs: {e}");
        }
        let icon_theme = IconTheme::from_name(options.icon_theme.as_deref().unwrap_or("hicolor"));
        let image_loader = Rc::new(ImageLoader::new(&event_loop, icon_theme.clone())?);
        crate::elements::set_font_db(fonts.clone());
        crate::elements::set_image_loader(image_loader.clone());
        let startup_token = std::env::var("XDG_ACTIVATION_TOKEN")
            .ok()
            .filter(|t| !t.is_empty());
        let inner = Rc::new(AppInner {
            event_loop,
            client: Some(ClientState {
                present,
                vulkan,
                renderer,
                renderer_trim,
                force_shm: options.force_shm,
                _wayland: wayland,
                layer_shell: OnceCell::new(),
                xdg_wm_base: OnceCell::new(),
                lock_manager: OnceCell::new(),
            }),
            embedded: None,
            conn,
            globals,
            fonts,
            seat,
            clipboard,
            screens,
            icon_theme: RefCell::new(icon_theme),
            image_loader: RefCell::new(image_loader),
            #[cfg(feature = "dconf")]
            dconf: OnceCell::new(),
            lua_settings: RefCell::new(Vec::new()),
            app_id: options.app_id.clone(),
            disable_accessibility: options.disable_accessibility,
            startup_token,
            activation: OnceCell::new(),
            _inert_peer: None,
            windows: RefCell::new(Vec::new()),
            keyboard_focus: RefCell::new(None),
            pointer_focus: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        inner.seat.set_handler(move |event| {
            if let Some(inner) = weak.upgrade() {
                AppInner::route_input(&inner, &event);
            }
        });
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&inner));
        log::info!(
            "{} on {} (HyperTK {VERSION})",
            if options.app_id.is_empty() {
                "app"
            } else {
                &options.app_id
            },
            inner.vulkan.info().name
        );
        Ok(App { inner })
    }

    /// The app of HyperTK's embedded backend (docs/EMBEDDED.md section 5.1):
    /// a loop without signals, the inert connection (module documentation),
    /// the fonts, the screens of `outputs`, the icon theme and image loader,
    /// and the thread's current app. No renderer: the backend draws on the
    /// compositor's device once it has one.
    pub(crate) fn new_embedded(
        options: &AppOptions,
        backend: Weak<crate::embedded::Backend>,
        outputs: &[hyperwm_embed::output::OutputInfo],
    ) -> Result<App, Error> {
        let event_loop = EventLoop::new_without_signals()?;
        let inert = InertConnection::new()?;
        let mut fonts = FontDb::new();
        if let Err(e) = fonts.load_system_fonts() {
            log::warn!("system fonts: {e}");
        }
        let fonts = Rc::new(RefCell::new(fonts));
        let seat = Rc::new(Seat::new(&inert.conn, &inert.globals, &event_loop)?);
        let clipboard = Rc::new(Clipboard::new(
            &inert.conn,
            &inert.globals,
            &seat,
            &event_loop,
        )?);
        let screens = Screens::new_embedded(outputs);
        let icon_theme = IconTheme::from_name(options.icon_theme.as_deref().unwrap_or("hicolor"));
        let image_loader = Rc::new(ImageLoader::new(&event_loop, icon_theme.clone())?);
        crate::elements::set_font_db(fonts.clone());
        crate::elements::set_image_loader(image_loader.clone());
        let InertConnection {
            conn,
            globals,
            _peer: peer,
        } = inert;
        let inner = Rc::new(AppInner {
            event_loop,
            client: None,
            embedded: Some(backend),
            conn,
            globals,
            fonts,
            seat,
            clipboard,
            screens,
            icon_theme: RefCell::new(icon_theme),
            image_loader: RefCell::new(image_loader),
            #[cfg(feature = "dconf")]
            dconf: OnceCell::new(),
            lua_settings: RefCell::new(Vec::new()),
            app_id: options.app_id.clone(),
            disable_accessibility: options.disable_accessibility,
            startup_token: None,
            activation: OnceCell::new(),
            _inert_peer: Some(peer),
            windows: RefCell::new(Vec::new()),
            keyboard_focus: RefCell::new(None),
            pointer_focus: RefCell::new(None),
        });
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&inner));
        log::info!(
            "{} embedded in the compositor (HyperTK {VERSION})",
            if options.app_id.is_empty() {
                "app"
            } else {
                &options.app_id
            },
        );
        Ok(App { inner })
    }

    /// Whether the app runs inside the compositor (HyperTK's embedded
    /// backend) instead of as a Wayland client.
    pub fn is_embedded(&self) -> bool {
        self.inner.client.is_none()
    }

    /// The event loop.
    pub fn event_loop(&self) -> EventLoop {
        self.inner.event_loop.clone()
    }

    /// The Wayland connection (inert in embedded mode: no server, no
    /// globals).
    pub fn connection(&self) -> Connection {
        self.inner.conn.clone()
    }

    /// The globals.
    pub fn globals(&self) -> Rc<GlobalList> {
        self.inner.globals.clone()
    }

    /// The Vulkan context.
    ///
    /// # Panics
    ///
    /// In embedded mode while the compositor has no device for the shell yet
    /// ([`App::try_vulkan`] answers `None` then).
    pub fn vulkan(&self) -> crate::gpu::Context {
        match self.try_vulkan() {
            Some(vulkan) => vulkan,
            None => panic!("no Vulkan device: the compositor cannot take images yet"),
        }
    }

    /// The Vulkan context: the client's own device, or in embedded mode the
    /// compositor's shared device once it exists (`None` before).
    pub fn try_vulkan(&self) -> Option<crate::gpu::Context> {
        match &self.inner.client {
            Some(client) => Some(client.vulkan.clone()),
            None => crate::embedded::gpu_of(&self.inner).map(|(vulkan, _)| vulkan),
        }
    }

    /// The fonts.
    pub fn fonts(&self) -> Rc<RefCell<FontDb>> {
        self.inner.fonts.clone()
    }

    /// The renderer shared by the windows.
    ///
    /// # Panics
    ///
    /// In embedded mode while the compositor has no device for the shell yet
    /// ([`App::try_renderer`] answers `None` then).
    pub fn renderer(&self) -> Rc<RefCell<Renderer>> {
        match self.try_renderer() {
            Some(renderer) => renderer,
            None => panic!("no renderer: the compositor cannot take images yet"),
        }
    }

    /// The renderer shared by the windows (embedded: on the compositor's
    /// device, once it exists).
    pub fn try_renderer(&self) -> Option<Rc<RefCell<Renderer>>> {
        match &self.inner.client {
            Some(client) => Some(client.renderer.clone()),
            None => crate::embedded::gpu_of(&self.inner).map(|(_, renderer)| renderer),
        }
    }

    /// The seat.
    pub fn seat(&self) -> Rc<Seat> {
        self.inner.seat.clone()
    }

    /// Runs the loop until [`App::quit`] or SIGTERM/SIGINT; saves the
    /// pipeline cache; returns the exit code. In embedded mode the
    /// compositor runs the loop: this fails with an `Unsupported` I/O error.
    pub fn run(&self) -> Result<i32, Error> {
        if self.is_embedded() {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::Unsupported,
                "the compositor runs the loop of an embedded app",
            )));
        }
        let code = self.inner.event_loop.run()?;
        if let Err(e) = self.inner.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            log::debug!("final flush: {e}");
        }
        if let Err(e) = self.inner.vulkan.save_pipeline_cache() {
            log::warn!("pipeline cache not saved: {e}");
        }
        Ok(code)
    }

    /// Ends [`App::run`] with `code`.
    pub fn quit(&self, code: i32) {
        self.inner.event_loop.quit(code);
    }
}

impl AppInner {
    /// (Re)starts the idle trim of the renderer: it runs
    /// [`Renderer::trim`] a little more than [`Renderer::IDLE_TRIM_AFTER`]
    /// after the last call, which frees the offscreen images (layers, blur
    /// levels) the last frames used. Windows call it after each frame and
    /// when their surface goes away.
    pub(crate) fn schedule_renderer_trim(&self) {
        if let Some(client) = &self.client {
            client
                .renderer_trim
                .start(Renderer::IDLE_TRIM_AFTER + Duration::from_millis(100));
        }
    }

    /// The error of a Wayland-only part requested in embedded mode.
    fn embedded_unsupported(what: &str) -> Error {
        Error::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{what} is not available inside the compositor"),
        ))
    }

    /// `zwlr_layer_shell_v1` (v4+, v5 when offered), bound on first use.
    pub(crate) fn layer_shell(&self) -> Result<Sp<CcZwlrLayerShellV1>, Error> {
        if self.client.is_none() {
            return Err(AppInner::embedded_unsupported("the layer shell"));
        }
        self.layer_shell
            .get_or_init(|| {
                self.globals
                    .bind(&ZWLR_LAYER_SHELL_V1_INTERFACE, 4..=5)
                    .map(CcZwlrLayerShellV1::new)
            })
            .clone()
            .map_err(Error::Bind)
    }

    /// `xdg_wm_base` (v1..=6, `ping` answered), bound on first use.
    pub(crate) fn xdg_wm_base(&self) -> Result<Sp<CcXdgWmBase>, Error> {
        if self.client.is_none() {
            return Err(AppInner::embedded_unsupported("an xdg toplevel or popup"));
        }
        self.xdg_wm_base
            .get_or_init(|| {
                self.globals
                    .bind(&XDG_WM_BASE_INTERFACE, 1..=6)
                    .map(CcXdgWmBase::new)
                    .inspect(|base| base.set_ping(|base, serial| base.send_pong(serial)))
            })
            .clone()
            .map_err(Error::Bind)
    }

    /// `ext_session_lock_manager_v1`, bound on first use.
    pub(crate) fn lock_manager(&self) -> Result<Sp<CcExtSessionLockManagerV1>, Error> {
        if self.client.is_none() {
            return Err(AppInner::embedded_unsupported("ext-session-lock"));
        }
        self.lock_manager
            .get_or_init(|| {
                self.globals
                    .bind(&EXT_SESSION_LOCK_MANAGER_V1_INTERFACE, 1..=1)
                    .map(CcExtSessionLockManagerV1::new)
            })
            .clone()
            .map_err(Error::Bind)
    }

    /// `xdg_activation_v1`, bound on first use (`None` when not offered).
    pub(crate) fn activation(&self) -> Option<Sp<CcXdgActivationV1>> {
        // Launches run without a token inside the compositor
        // (docs/EMBEDDED.md section 2.3, request 3).
        self.client.as_ref()?;
        self.activation
            .get_or_init(
                || match self.globals.bind(&XDG_ACTIVATION_V1_INTERFACE, 1..=1) {
                    Ok(proxy) => Some(CcXdgActivationV1::new(proxy)),
                    Err(e) => {
                        log::info!("no activation tokens: {e}");
                        None
                    }
                },
            )
            .clone()
    }

    pub(crate) fn window_for(&self, surface: &Proxy) -> Option<Window> {
        self.windows
            .borrow()
            .iter()
            .find(|w| w.inner.surface_proxy.borrow().as_ref() == Some(surface))
            .cloned()
    }

    /// Hands a seat event to the window whose surface it names; modifier
    /// changes go to the window with keyboard focus.
    fn route_input(this: &Rc<AppInner>, event: &InputEvent) {
        let target = match event {
            InputEvent::Motion(motion) => {
                match motion.action {
                    MotionAction::HoverEnter
                        if matches!(
                            motion.device,
                            hypertk_input::DeviceClass::Mouse
                                | hypertk_input::DeviceClass::TouchPad
                        ) =>
                    {
                        *this.pointer_focus.borrow_mut() = Some(motion.surface.clone());
                    }
                    MotionAction::HoverExit
                        if this.pointer_focus.borrow().as_ref() == Some(&motion.surface) =>
                    {
                        *this.pointer_focus.borrow_mut() = None;
                    }
                    _ => {}
                }
                this.window_for(&motion.surface)
            }
            InputEvent::Key(key) => this.window_for(&key.surface),
            InputEvent::KeyboardEnter { surface, .. } => {
                *this.keyboard_focus.borrow_mut() = Some(surface.clone());
                this.window_for(surface)
            }
            InputEvent::KeyboardLeave { surface } => {
                let mut focus = this.keyboard_focus.borrow_mut();
                if focus.as_ref() == Some(surface) {
                    *focus = None;
                }
                drop(focus);
                this.window_for(surface)
            }
            InputEvent::Gesture { surface, .. } => this.window_for(surface),
            InputEvent::Modifiers(_) => {
                let focus = this.keyboard_focus.borrow().clone();
                focus.and_then(|surface| this.window_for(&surface))
            }
        };
        if let Some(window) = target {
            if let InputEvent::Motion(motion) = event
                && motion.action == MotionAction::HoverEnter
                && let Some(shape) = window.inner.state.borrow().cursor
            {
                this.seat.set_cursor(shape);
            }
            window.deliver_input(event);
        }
    }

    /// The dconf state, created on first use.
    #[cfg(feature = "dconf")]
    fn dconf(this: &Rc<AppInner>) -> Result<Rc<DconfState>, Error> {
        if let Some(state) = this.dconf.get() {
            return Ok(state.clone());
        }
        let client = Rc::new(Client::new(ClientOptions::default())?);
        let weak = Rc::downgrade(this);
        let registration = this
            .event_loop
            .add_fd(client.fd(), Interest::READABLE, move |_| {
                if let Some(inner) = weak.upgrade()
                    && let Some(state) = inner.dconf.get().cloned()
                {
                    state.dispatch();
                }
            })?;
        let state = Rc::new(DconfState {
            client,
            _registration: registration,
            watchers: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
        });
        let _ = this.dconf.set(state.clone());
        Ok(state)
    }
}

/// Batch 2 additions to the application object (group C).
impl App {
    /// The thread's app (set by [`App::new`]; `None` before, or after every
    /// handle was dropped).
    pub fn current() -> Option<App> {
        CURRENT
            .with(|current| current.borrow().upgrade())
            .map(|inner| App { inner })
    }

    /// The clipboard and primary selection.
    pub fn clipboard(&self) -> Rc<Clipboard> {
        self.inner.clipboard.clone()
    }

    /// The screens.
    pub fn screens(&self) -> Screens {
        self.inner.screens.clone()
    }

    /// The image loader (callbacks on the app's loop).
    pub fn image_loader(&self) -> Rc<ImageLoader> {
        self.inner.image_loader.borrow().clone()
    }

    /// The icon theme.
    pub fn icon_theme(&self) -> IconTheme {
        self.inner.icon_theme.borrow().clone()
    }

    /// Switches the icon theme (new loads use it; a new loader replaces the
    /// old one in `crate::elements::set_image_loader`, so images reload as
    /// their sources are set again).
    pub fn set_icon_theme(&self, name: &str) {
        if self.inner.icon_theme.borrow().name() == name {
            return;
        }
        let theme = IconTheme::from_name(name);
        let loader = match ImageLoader::new(&self.inner.event_loop, theme.clone()) {
            Ok(loader) => Rc::new(loader),
            Err(e) => {
                log::warn!("icon theme {name}: {e}");
                return;
            }
        };
        *self.inner.icon_theme.borrow_mut() = theme;
        *self.inner.image_loader.borrow_mut() = loader.clone();
        crate::elements::set_image_loader(loader);
    }

    /// The dconf client, created on first use with the default options;
    /// its fd is registered with the loop and every change is passed to the
    /// watchers of [`App::watch_dconf`] inside a batch (feature `dconf`).
    #[cfg(feature = "dconf")]
    pub fn dconf(&self) -> Result<Rc<Client>, Error> {
        Ok(AppInner::dconf(&self.inner)?.client.clone())
    }

    /// Calls `handler` for every dconf change under `dir` (a dconf path
    /// ending in `/`); the client watches `dir` while a subscription for it
    /// exists (feature `dconf`).
    #[cfg(feature = "dconf")]
    pub fn watch_dconf(
        &self,
        dir: &str,
        handler: impl Fn(&Change) + 'static,
    ) -> Result<Subscription, Error> {
        if !hypertk_dconf::is_dir(dir) {
            return Err(SettingsError::Path(dir.to_owned()).into());
        }
        let state = AppInner::dconf(&self.inner)?;
        let id = state.next_id.get() + 1;
        state.next_id.set(id);
        let first = !state.watchers.borrow().iter().any(|w| w.dir == dir);
        state.watchers.borrow_mut().push(DconfWatcher {
            id,
            dir: dir.to_owned(),
            handler: Rc::new(handler),
        });
        if first {
            state.client.watch(dir);
        }
        let weak = Rc::downgrade(&state);
        let dir = dir.to_owned();
        Ok(Subscription::new(move || {
            let Some(state) = weak.upgrade() else {
                return;
            };
            state.watchers.borrow_mut().retain(|w| w.id != id);
            let last = !state.watchers.borrow().iter().any(|w| w.dir == dir);
            if last {
                state.client.unwatch(&dir);
            }
        }))
    }

    /// The settings of a GSettings schema (looked up with
    /// `hypertk_dconf::SchemaSource::from_env`) on the app's dconf client;
    /// `path` for relocatable schemas (feature `dconf`).
    #[cfg(feature = "dconf")]
    pub fn settings(&self, schema_id: &str, path: Option<&str>) -> Result<Rc<Settings>, Error> {
        let Some(schema) = SchemaSource::from_env().lookup(schema_id) else {
            return Err(SettingsError::Invalid(format!("no schema {schema_id}")).into());
        };
        let client = self.dconf()?;
        Ok(Rc::new(Settings::new(client, schema, path)?))
    }

    /// The shared Lua settings source of `api.program`
    /// (`crate::settings::LuaSettings`), created on first use with
    /// `Locations::from_env` and the program's override from the
    /// environment (`crate::settings::main_override_from_env`), and attached
    /// to the app's event loop. Later calls for the same program return the
    /// same source (their `api` is not used).
    pub fn lua_settings(
        &self,
        api: hypertk_luaconf::data::DataApi,
    ) -> Result<crate::settings::LuaSettings, Error> {
        if let Some(existing) = self.existing_lua_settings(api.program) {
            return Ok(existing);
        }
        let locations = hypertk_luaconf::paths::Locations::from_env()
            .map_err(|e| crate::settings::SettingError::Unavailable(e.to_string()))?;
        let mut options = crate::settings::LuaSettingsOptions::new(api, locations);
        options.main_override = crate::settings::main_override_from_env(options.api.program);
        self.lua_settings_with(options)
    }

    /// [`App::lua_settings`] with explicit options (locations with safe mode
    /// from a command-line flag, a file override, tests). Returns the
    /// existing source when the program already has one (`options` is then
    /// not used).
    pub fn lua_settings_with(
        &self,
        options: crate::settings::LuaSettingsOptions,
    ) -> Result<crate::settings::LuaSettings, Error> {
        if let Some(existing) = self.existing_lua_settings(options.api.program) {
            return Ok(existing);
        }
        let settings = crate::settings::LuaSettings::new(options);
        if let Err(e) = settings.attach(&self.inner.event_loop) {
            // The values still load; only external changes are missed.
            log::warn!(
                "{}: cannot watch the settings files: {e}",
                settings.program().file_name()
            );
        }
        self.inner.lua_settings.borrow_mut().push(settings.clone());
        Ok(settings)
    }

    fn existing_lua_settings(
        &self,
        program: hypertk_luaconf::paths::Program,
    ) -> Option<crate::settings::LuaSettings> {
        self.inner
            .lua_settings
            .borrow()
            .iter()
            .find(|settings| settings.program() == program)
            .cloned()
    }

    /// The app clock (`FrameClock::app`).
    pub fn clock(&self) -> FrameClock {
        FrameClock::app()
    }

    /// The open windows (all kinds), in creation order.
    pub fn windows(&self) -> Vec<Window> {
        self.inner.windows.borrow().clone()
    }

    /// The activation token the app was started with
    /// (`$XDG_ACTIVATION_TOKEN`, read once by `App::new`).
    pub fn startup_activation_token(&self) -> Option<String> {
        self.inner.startup_token.clone()
    }
}
