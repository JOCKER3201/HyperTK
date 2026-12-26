//! HyperTK, no upstream counterpart: a minimal `xdg_toplevel` window. Group
//! C (tk-windows).
//!
//! For later HyperDE programs and tests: `xdg_wm_base` (v1..=6; `ping`
//! answered with `pong`), `get_xdg_surface`, `get_toplevel`, `set_title`,
//! `set_app_id`, `set_min_size`, `set_max_size`, then the initial commit
//! without a buffer. `xdg_toplevel.configure(width, height, states)`
//! followed by `xdg_surface.configure(serial)`: the size (0 keeps the
//! current or initial size) and the states are applied, the serial acked
//! before the next commit. `close` emits `close_requested` (the program
//! decides; nothing closes by itself). No decorations are drawn
//! (client-side decorations are the program's business).

use std::any::Any;
use std::cell::RefCell;
use std::io;
use std::ops::Deref;
use std::rc::Rc;

use hypertk_core::geom::Size;
use hypertk_protocols::wayland::CcWlSurface;
use hypertk_protocols::xdg_shell::{CcXdgSurface, CcXdgToplevel, CcXdgWmBase};
use hypertk_wayland_client::Sp;

use crate::Error;
use crate::app::App;
use crate::reactive::{Memo, Prop, Signal};
use crate::repeater::Dispose;
use crate::screens::Screen;
use crate::window::{WeakWindow, Window, WindowKind, WindowRole};

/// The size of a toplevel whose options and configures give none.
const FALLBACK_SIZE: Size = Size::new(640.0, 480.0);

/// How to create a [`ToplevelWindow`].
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ToplevelOptions {
    /// The title.
    pub title: String,
    /// The app id (the desktop entry's name).
    pub app_id: String,
    /// The size until the compositor chooses one.
    pub size: Size,
    /// The minimum size (0: none).
    pub min_size: Size,
    /// The maximum size (0: none).
    pub max_size: Size,
}

/// `xdg_toplevel.configure` states.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ToplevelStates {
    /// `maximized`.
    pub maximized: bool,
    /// `fullscreen`.
    pub fullscreen: bool,
    /// `resizing`.
    pub resizing: bool,
    /// `activated`.
    pub activated: bool,
    /// Any of the `tiled_*` states.
    pub tiled: bool,
    /// `suspended` (v6).
    pub suspended: bool,
}

impl ToplevelStates {
    /// The states of an `xdg_toplevel.configure` array (native-endian
    /// `u32`s).
    pub(crate) fn from_array(array: &[u8]) -> ToplevelStates {
        let mut states = ToplevelStates::default();
        let (values, _) = array.as_chunks::<4>();
        for value in values {
            match u32::from_ne_bytes(*value) {
                1 => states.maximized = true,
                2 => states.fullscreen = true,
                3 => states.resizing = true,
                4 => states.activated = true,
                5..=8 => states.tiled = true,
                9 => states.suspended = true,
                _ => {}
            }
        }
        states
    }
}

/// A logical length as a protocol size (0 for none).
fn protocol_length(value: f32) -> i32 {
    if value.is_finite() && value > 0.0 {
        value.round() as i32
    } else {
        0
    }
}

type ToplevelConfigureHandler = Rc<dyn Fn(u32, (i32, i32), ToplevelStates)>;
type ToplevelCloseHandler = Rc<dyn Fn()>;

#[derive(Default)]
struct ToplevelHandlers {
    configure: Option<ToplevelConfigureHandler>,
    close: Option<ToplevelCloseHandler>,
}

/// The protocol side of a toplevel. No Vulkan here, so the flow is
/// testable against HyperWM's server core.
pub(crate) struct ToplevelProtocol {
    xdg_surface: Sp<CcXdgSurface>,
    toplevel: Sp<CcXdgToplevel>,
    handlers: Rc<RefCell<ToplevelHandlers>>,
}

impl ToplevelProtocol {
    /// `get_xdg_surface`, `get_toplevel`, title, app id and size limits
    /// (no commit).
    pub(crate) fn new(
        wm_base: &Sp<CcXdgWmBase>,
        surface: &Sp<CcWlSurface>,
        options: &ToplevelOptions,
    ) -> Option<ToplevelProtocol> {
        let xdg_surface = CcXdgSurface::new(wm_base.send_get_xdg_surface(surface)?);
        let toplevel = CcXdgToplevel::new(xdg_surface.send_get_toplevel()?);
        let handlers: Rc<RefCell<ToplevelHandlers>> = Rc::default();
        let pending: Rc<RefCell<((i32, i32), ToplevelStates)>> = Rc::default();
        {
            let pending = pending.clone();
            toplevel.set_configure(move |_, width, height, states| {
                *pending.borrow_mut() = ((width, height), ToplevelStates::from_array(states));
            });
        }
        {
            let handlers = handlers.clone();
            toplevel.set_close(move |_| {
                let handler = handlers.borrow().close.clone();
                if let Some(handler) = handler {
                    handler();
                }
            });
        }
        {
            let handlers = handlers.clone();
            xdg_surface.set_configure(move |xdg_surface, serial| {
                xdg_surface.send_ack_configure(serial);
                let (size, states) = *pending.borrow();
                let handler = handlers.borrow().configure.clone();
                if let Some(handler) = handler {
                    handler(serial, size, states);
                }
            });
        }
        let this = ToplevelProtocol {
            xdg_surface,
            toplevel,
            handlers,
        };
        if !options.title.is_empty() {
            this.toplevel.send_set_title(&options.title);
        }
        if !options.app_id.is_empty() {
            this.toplevel.send_set_app_id(&options.app_id);
        }
        this.set_min_size(options.min_size);
        this.set_max_size(options.max_size);
        Some(this)
    }

    /// Called on every `xdg_surface.configure` (after the ack) with the
    /// serial and the preceding `xdg_toplevel.configure`'s size and states.
    pub(crate) fn set_configure_handler(
        &self,
        handler: impl Fn(u32, (i32, i32), ToplevelStates) + 'static,
    ) {
        self.handlers.borrow_mut().configure = Some(Rc::new(handler));
    }

    /// Called on `xdg_toplevel.close`.
    pub(crate) fn set_close_handler(&self, handler: impl Fn() + 'static) {
        self.handlers.borrow_mut().close = Some(Rc::new(handler));
    }

    pub(crate) fn toplevel(&self) -> &Sp<CcXdgToplevel> {
        &self.toplevel
    }

    pub(crate) fn set_min_size(&self, size: Size) {
        self.toplevel
            .send_set_min_size(protocol_length(size.width), protocol_length(size.height));
    }

    pub(crate) fn set_max_size(&self, size: Size) {
        self.toplevel
            .send_set_max_size(protocol_length(size.width), protocol_length(size.height));
    }

    /// Destroys the toplevel and its `xdg_surface`.
    pub(crate) fn destroy(&self) {
        self.toplevel.send_destroy();
        self.xdg_surface.send_destroy();
    }
}

/// The toplevel role of a window.
pub(crate) struct ToplevelRole {
    window: WeakWindow,
    options: RefCell<ToplevelOptions>,
    protocol: RefCell<Option<ToplevelProtocol>>,
    states: Prop<ToplevelStates>,
    close_requested: Signal<()>,
    /// The size used when a configure leaves a dimension to the client.
    current: RefCell<Size>,
}

impl ToplevelRole {
    /// The `xdg_surface` while mapped (popups attach to it).
    pub(crate) fn xdg_surface(&self) -> Option<Sp<CcXdgSurface>> {
        self.protocol
            .borrow()
            .as_ref()
            .map(|p| p.xdg_surface.clone())
    }

    fn with_toplevel(&self, f: impl FnOnce(&ToplevelProtocol)) {
        {
            let protocol = self.protocol.borrow();
            let Some(protocol) = protocol.as_ref() else {
                return;
            };
            f(protocol);
        }
        if let Some(window) = self.window.upgrade() {
            window.request_commit();
        }
    }
}

impl WindowRole for ToplevelRole {
    fn attach(&self, window: &Window, surface: &Sp<CcWlSurface>) -> Result<(), Error> {
        let Some(app) = window.inner.app.upgrade() else {
            return Err(Error::Io(io::Error::from(io::ErrorKind::NotConnected)));
        };
        let wm_base = app.xdg_wm_base()?;
        let options = self.options.borrow().clone();
        let protocol = ToplevelProtocol::new(&wm_base, surface, &options)
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::BrokenPipe)))?;
        let weak = window.downgrade();
        protocol.set_configure_handler(move |_serial, (width, height), states| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(role) = window.typed_role::<ToplevelRole>() else {
                return;
            };
            let size = {
                let mut current = role.current.borrow_mut();
                if width > 0 {
                    current.width = width as f32;
                }
                if height > 0 {
                    current.height = height as f32;
                }
                *current
            };
            role.states.set(states);
            window.configured(size);
        });
        let weak = window.downgrade();
        protocol.set_close_handler(move || {
            if let Some(role) = weak.upgrade().and_then(|w| w.typed_role::<ToplevelRole>()) {
                role.close_requested.emit(());
            }
        });
        *self.protocol.borrow_mut() = Some(protocol);
        // The initial commit without a buffer asks for the first configure.
        surface.send_commit();
        Ok(())
    }

    fn detach(&self, _window: &Window) {
        if let Some(protocol) = self.protocol.borrow_mut().take() {
            protocol.destroy();
        }
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

/// A toplevel window. Cheap to clone; derefs to its [`Window`].
#[derive(Clone)]
pub struct ToplevelWindow {
    window: Window,
    role: Rc<ToplevelRole>,
}

impl ToplevelWindow {
    /// Creates the toplevel (`Error::Bind` without `xdg_wm_base`).
    pub fn new(app: &App, options: ToplevelOptions) -> Result<ToplevelWindow, Error> {
        app.inner.xdg_wm_base()?;
        let initial = if options.size.width > 0.0 && options.size.height > 0.0 {
            options.size
        } else {
            FALLBACK_SIZE
        };
        let window = Window::new_window(app, WindowKind::Toplevel, &options.title);
        let role = Rc::new(ToplevelRole {
            window: window.downgrade(),
            options: RefCell::new(options),
            protocol: RefCell::new(None),
            states: Prop::new(ToplevelStates::default()),
            close_requested: Signal::new(),
            current: RefCell::new(initial),
        });
        window.set_role(role.clone());
        window.set_screen_follows_enter(true);
        if let Err(e) = window.map() {
            window.close();
            return Err(e);
        }
        Ok(ToplevelWindow { window, role })
    }

    /// Sets the title.
    pub fn set_title(&self, title: &str) {
        self.role.options.borrow_mut().title = title.to_owned();
        self.window.set_title(title);
        self.role
            .with_toplevel(|p| p.toplevel().send_set_title(title));
    }

    /// Sets the app id.
    pub fn set_app_id(&self, app_id: &str) {
        self.role.options.borrow_mut().app_id = app_id.to_owned();
        self.role
            .with_toplevel(|p| p.toplevel().send_set_app_id(app_id));
    }

    /// Sets the minimum size.
    pub fn set_min_size(&self, size: Size) {
        self.role.options.borrow_mut().min_size = size;
        self.role.with_toplevel(|p| p.set_min_size(size));
    }

    /// Sets the maximum size.
    pub fn set_max_size(&self, size: Size) {
        self.role.options.borrow_mut().max_size = size;
        self.role.with_toplevel(|p| p.set_max_size(size));
    }

    /// Asks to be maximized or not.
    pub fn set_maximized(&self, maximized: bool) {
        self.role.with_toplevel(|p| {
            if maximized {
                p.toplevel().send_set_maximized();
            } else {
                p.toplevel().send_unset_maximized();
            }
        });
    }

    /// Asks for fullscreen on `screen` (`None`: any), or leaves it.
    pub fn set_fullscreen(&self, fullscreen: bool, screen: Option<&Screen>) {
        let output = screen.and_then(Screen::wl_output);
        self.role.with_toplevel(|p| {
            if fullscreen {
                p.toplevel().send_set_fullscreen(output.as_deref());
            } else {
                p.toplevel().send_unset_fullscreen();
            }
        });
    }

    /// Asks to be minimized.
    pub fn set_minimized(&self) {
        self.role
            .with_toplevel(|p| p.toplevel().send_set_minimized());
    }

    /// The states of the last configure (read-only).
    pub fn states(&self) -> Memo<ToplevelStates> {
        self.role.states.read_only()
    }

    /// Emitted on `xdg_toplevel.close`.
    pub fn close_requested(&self) -> Signal<()> {
        self.role.close_requested.clone()
    }

    /// The window.
    pub fn window(&self) -> &Window {
        &self.window
    }
}

impl std::fmt::Debug for ToplevelWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ToplevelWindow")
            .field(&self.window.title())
            .finish()
    }
}

impl Deref for ToplevelWindow {
    type Target = Window;
    fn deref(&self) -> &Window {
        &self.window
    }
}

impl PartialEq for ToplevelWindow {
    fn eq(&self, other: &Self) -> bool {
        self.window == other.window
    }
}

impl Dispose for ToplevelWindow {
    fn dispose(&self) {
        self.window.close();
    }
}
