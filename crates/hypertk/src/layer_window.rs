//! HyperTK, no upstream counterpart: layer-shell windows. Group C
//! (tk-windows).
//!
//! Batch 1's [`LayerWindow`] (a `zwlr_layer_surface_v1` presented with
//! Vulkan, drawing a scene) is kept working as it was; batch 2 turns it into
//! a [`Window`] with an item tree (`LayerWindow` derefs to its `Window`),
//! with its layer-shell state as props ([`LayerProps`]) that may change at
//! run time:
//!
//! - every change of a [`LayerProps`] prop sends the matching request
//!   (`set_layer` needs v2; `set_exclusive_edge` v5; on-demand keyboard
//!   v4) and commits it with the next frame; the batch-1 setters
//!   (`set_layer`, `set_size`, ...) write these props;
//! - `size` is the requested size (QML `implicitWidth/Height`); the
//!   configured size is `Window::size`, and the content item gets it;
//! - `Window::visible` false destroys the layer surface and its
//!   `wl_surface` (Quickshell's behaviour), true creates them again with
//!   the current props (a new configure follows);
//! - `Window::input_region` is applied with `wl_surface.set_input_region`
//!   on change;
//! - the output is chosen once, by name (`LayerWindowOptions::output`);
//!   when that screen goes away the compositor closes the surface
//!   (`closed`), and the window is closed.
//!
//! The draw of batch 1 becomes the frame pass of `crate::frame` (group A's
//! `ItemTreeHost::frame` between the `on_frame` handlers and the damage),
//! followed by group B's accessibility sync.
//!
//! In embedded mode (docs/EMBEDDED.md section 5.4) a layer window is a scene
//! element of the compositor instead of a layer surface: the props place it
//! (anchors, margins and size resolve to its rectangle on its output, the
//! exclusive zone joins the shell's reserved area, the layer picks the
//! scene layer), and three props exist for it alone: `raised` (the
//! `Raised` scene layer), `z` (the order within the scene layer) and `role`
//! (the wallpaper). The client backend ignores those three.

use std::any::Any;
use std::cell::{RefCell, RefMut};
use std::io;
use std::ops::{BitOr, Deref};
use std::rc::Rc;

use hypertk_core::geom::{Insets, Rect, Size};
use hypertk_input::{CursorShape, InputEvent};
use hypertk_protocols::wayland::{CcWlOutput, CcWlSurface};
use hypertk_protocols::wlr_layer_shell_unstable_v1::{CcZwlrLayerShellV1, CcZwlrLayerSurfaceV1};
use hypertk_scene::Scene;
use hypertk_wayland_client::Sp;

use crate::Error;
use crate::app::App;
use crate::layer_surface::LayerShellSurface;
use crate::reactive::{Prop, Subscription, untracked};
use crate::repeater::Dispose;
use crate::screens::Screen;
use crate::window::{FrameTime, WeakWindow, Window, WindowKind, WindowRole};

/// `zwlr_layer_shell_v1.layer`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Layer {
    /// Background.
    Background,
    /// Bottom.
    Bottom,
    /// Top.
    #[default]
    Top,
    /// Overlay.
    Overlay,
}

/// `zwlr_layer_surface_v1.anchor` bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Anchors(pub u32);

impl Anchors {
    /// Not anchored (centred).
    pub const NONE: Anchors = Anchors(0);
    /// Top edge.
    pub const TOP: Anchors = Anchors(1);
    /// Bottom edge.
    pub const BOTTOM: Anchors = Anchors(2);
    /// Left edge.
    pub const LEFT: Anchors = Anchors(4);
    /// Right edge.
    pub const RIGHT: Anchors = Anchors(8);
    /// All four edges.
    pub const ALL: Anchors = Anchors(15);
}

impl BitOr for Anchors {
    type Output = Anchors;
    fn bitor(self, rhs: Anchors) -> Anchors {
        Anchors(self.0 | rhs.0)
    }
}

/// `zwlr_layer_surface_v1.keyboard_interactivity`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum KeyboardInteractivity {
    /// No keyboard focus.
    #[default]
    None,
    /// Exclusive focus while mapped (on the top and overlay layers).
    Exclusive,
    /// Focus when clicked, like a normal window.
    OnDemand,
}

/// How to create a [`LayerWindow`].
#[derive(Clone, Debug, PartialEq)]
pub struct LayerWindowOptions {
    /// Layer.
    pub layer: Layer,
    /// Anchors.
    pub anchors: Anchors,
    /// Logical size; 0 in a dimension stretches between opposite anchors.
    pub size: Size,
    /// Exclusive zone (-1: ignore other zones; 0: none).
    pub exclusive_zone: i32,
    /// The edge the exclusive zone applies to (layer shell v5), when the
    /// anchors leave it ambiguous.
    pub exclusive_edge: Option<Anchors>,
    /// Margins.
    pub margins: Insets,
    /// Keyboard interactivity.
    pub keyboard: KeyboardInteractivity,
    /// The namespace (`hyper-shell:bar`).
    pub namespace: String,
    /// The output by name (`DP-3`); `None`: the compositor chooses.
    pub output: Option<String>,
    /// Embedded only: the window is part of the shell raised over every
    /// window (`SceneLayer::Raised`, docs/EMBEDDED.md section 5.4); ignored by
    /// the client backend.
    pub raised: bool,
    /// Embedded only: the order within the scene layer (higher is on top);
    /// `None` follows creation order (section 5.4). Ignored by the client
    /// backend.
    pub z: Option<i32>,
    /// Embedded only: what the window's element is to the compositor
    /// (`ElementRole::Wallpaper` for the wallpaper, section 5.4). Ignored by
    /// the client backend.
    pub role: hyperwm_embed::scene::ElementRole,
}

impl Default for LayerWindowOptions {
    fn default() -> Self {
        LayerWindowOptions {
            layer: Layer::Top,
            anchors: Anchors::NONE,
            size: Size::ZERO,
            exclusive_zone: 0,
            exclusive_edge: None,
            margins: Insets::default(),
            keyboard: KeyboardInteractivity::None,
            namespace: String::new(),
            output: None,
            raised: false,
            z: None,
            role: hyperwm_embed::scene::ElementRole::Plain,
        }
    }
}

type ConfigureHandler = Rc<dyn Fn(&LayerWindow, Size)>;
type ClosedHandler = Rc<dyn Fn(&LayerWindow)>;

/// The layer-shell role of a window.
pub(crate) struct LayerRole {
    window: WeakWindow,
    /// `None` in embedded mode.
    shell: Option<Sp<CcZwlrLayerShellV1>>,
    /// The output chosen once at creation (`None`: the compositor's
    /// choice).
    output: Option<Sp<CcWlOutput>>,
    props: LayerProps,
    surface: RefCell<Option<LayerShellSurface>>,
    namespace: String,
    output_name: Option<String>,
    configure_handlers: RefCell<Vec<ConfigureHandler>>,
    closed_handlers: RefCell<Vec<ClosedHandler>>,
}

impl LayerRole {
    /// The options for a new layer surface: the props' current values.
    fn current_options(&self) -> LayerWindowOptions {
        let props = &self.props;
        LayerWindowOptions {
            layer: props.layer.get_untracked(),
            anchors: props.anchors.get_untracked(),
            size: props.size.get_untracked(),
            exclusive_zone: props.exclusive_zone.get_untracked(),
            exclusive_edge: props.exclusive_edge.get_untracked(),
            margins: props.margins.get_untracked(),
            keyboard: props.keyboard.get_untracked(),
            namespace: self.namespace.clone(),
            output: self.output_name.clone(),
            raised: props.raised.get_untracked(),
            z: props.z.get_untracked(),
            role: props.role.get_untracked(),
        }
    }

    /// The `zwlr_layer_surface_v1` while mapped (popups attach to it).
    pub(crate) fn layer_surface(&self) -> Option<Sp<CcZwlrLayerSurfaceV1>> {
        self.surface
            .borrow()
            .as_ref()
            .map(|s| s.layer_surface().clone())
    }

    /// Sends a layer-surface request and commits it with the next frame
    /// (the compositor answers size and anchor changes with a configure).
    fn with_surface(&self, f: impl FnOnce(&LayerShellSurface)) {
        {
            let surface = self.surface.borrow();
            let Some(surface) = surface.as_ref() else {
                return;
            };
            f(surface);
        }
        if let Some(window) = self.window.upgrade() {
            window.request_commit();
        }
    }
}

impl WindowRole for LayerRole {
    fn attach(&self, window: &Window, surface: &Sp<CcWlSurface>) -> Result<(), Error> {
        let shell = self
            .shell
            .as_ref()
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::Unsupported)))?;
        let layer = LayerShellSurface::new(
            shell,
            surface,
            self.output.as_ref(),
            &self.current_options(),
        )
        .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::BrokenPipe)))?;
        let weak = window.downgrade();
        layer.set_configure_handler(move |_serial, size| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.configured(size);
            if let Some(handle) = LayerWindow::from_window(&window) {
                let handlers = handle.role.configure_handlers.borrow().clone();
                for handler in handlers {
                    handler(&handle, size);
                }
            }
        });
        let weak = window.downgrade();
        layer.set_closed_handler(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let handle = LayerWindow::from_window(&window);
            window.role_closed();
            if let Some(handle) = handle {
                let handlers = handle.role.closed_handlers.borrow().clone();
                for handler in handlers {
                    handler(&handle);
                }
            }
        });
        *self.surface.borrow_mut() = Some(layer);
        // The initial commit without a buffer asks for the first configure.
        surface.send_commit();
        Ok(())
    }

    fn detach(&self, _window: &Window) {
        if let Some(layer) = self.surface.borrow_mut().take() {
            layer.destroy();
        }
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

/// A layer-shell surface that shows an item tree and a [`Scene`]. A handle
/// (cheap to clone); the surface stays until [`LayerWindow::close`] or the
/// compositor closes it. `!Send`.
#[derive(Clone)]
pub struct LayerWindow {
    window: Window,
    role: Rc<LayerRole>,
}

impl LayerWindow {
    /// Creates the surface and the layer surface, commits, and waits for
    /// nothing: the first configure arrives through the loop and triggers
    /// the first frame.
    pub fn new(app: &App, options: LayerWindowOptions) -> Result<LayerWindow, Error> {
        let app_inner = &app.inner;
        let shell = if app.is_embedded() {
            None
        } else {
            Some(app_inner.layer_shell()?)
        };
        let screen = options.output.as_ref().and_then(|name| {
            let screen = untracked(|| app_inner.screens.by_name(name));
            if screen.is_none() {
                log::warn!("no output named {name}; the compositor chooses");
            }
            screen
        });
        let output = screen.as_ref().and_then(Screen::wl_output);
        let window = Window::new_window(app, WindowKind::Layer, &options.namespace);
        let role = Rc::new(LayerRole {
            window: window.downgrade(),
            shell,
            output,
            props: LayerProps::from_options(&options),
            surface: RefCell::new(None),
            namespace: options.namespace.clone(),
            output_name: options.output.clone(),
            configure_handlers: RefCell::new(Vec::new()),
            closed_handlers: RefCell::new(Vec::new()),
        });
        window.set_role(role.clone());
        match screen {
            Some(screen) => window.screen_prop().set(Some(screen)),
            None => window.set_screen_follows_enter(true),
        }
        let handle = LayerWindow { window, role };
        handle.watch_props();
        if let Err(e) = handle.window.map() {
            handle.window.close();
            return Err(e);
        }
        Ok(handle)
    }

    /// The handle of a window whose role is a layer surface.
    pub(crate) fn from_window(window: &Window) -> Option<LayerWindow> {
        Some(LayerWindow {
            window: window.clone(),
            role: window.typed_role::<LayerRole>()?,
        })
    }

    /// Sends the requests for prop changes (embedded: places the element
    /// again).
    fn watch_props(&self) {
        let props = &self.role.props;
        if self.window.is_embedded() {
            macro_rules! place_on_change {
                ($($prop:ident),*) => {
                    $(
                        let window = self.window.downgrade();
                        self.window.own(props.$prop.on_change(move |_| {
                            if let Some(window) = window.upgrade() {
                                crate::embedded::window_changed(&window);
                            }
                        }));
                    )*
                };
            }
            place_on_change!(
                layer,
                anchors,
                size,
                exclusive_zone,
                exclusive_edge,
                margins,
                keyboard,
                raised,
                z,
                role
            );
            return;
        }
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.layer.on_change(move |layer| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_layer(*layer));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.anchors.on_change(move |anchors| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_anchors(*anchors));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.size.on_change(move |size| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_size(*size));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.exclusive_zone.on_change(move |zone| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_exclusive_zone(*zone));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.exclusive_edge.on_change(move |edge| {
            if let Some(role) = weak.upgrade() {
                // No edge: let the anchors decide again.
                let edge = edge.unwrap_or(Anchors::NONE);
                role.with_surface(|s| s.set_exclusive_edge(edge));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.margins.on_change(move |margins| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_margins(*margins));
            }
        }));
        let weak = Rc::downgrade(&self.role);
        self.window.own(props.keyboard.on_change(move |keyboard| {
            if let Some(role) = weak.upgrade() {
                role.with_surface(|s| s.set_keyboard_interactivity(*keyboard));
            }
        }));
    }

    /// The scene. Changes made through it schedule a frame (the window
    /// checks the scene's damage when it draws).
    pub fn scene(&self) -> RefMut<'_, Scene> {
        self.window.scene()
    }

    /// Schedules a frame (damage elsewhere, or animation: call it from
    /// `on_frame` to keep animating).
    pub fn request_frame(&self) {
        self.window.request_frame();
    }

    /// The configured logical size.
    pub fn size(&self) -> Size {
        self.window.size()
    }

    /// The preferred scale factor.
    pub fn scale(&self) -> f64 {
        self.window.scale()
    }

    /// Changes the layer (`set_layer`, v2+).
    pub fn set_layer(&self, layer: Layer) {
        self.role.props.layer.set(layer);
    }

    /// Changes the size.
    pub fn set_size(&self, size: Size) {
        self.role.props.size.set(size);
    }

    /// Changes the anchors.
    pub fn set_anchors(&self, anchors: Anchors) {
        self.role.props.anchors.set(anchors);
    }

    /// Changes the exclusive zone.
    pub fn set_exclusive_zone(&self, zone: i32) {
        self.role.props.exclusive_zone.set(zone);
    }

    /// Changes the margins.
    pub fn set_margins(&self, margins: Insets) {
        self.role.props.margins.set(margins);
    }

    /// Changes the keyboard interactivity.
    pub fn set_keyboard_interactivity(&self, keyboard: KeyboardInteractivity) {
        self.role.props.keyboard.set(keyboard);
    }

    /// Sets the input region in logical pixels (`None`: the whole surface;
    /// empty slice: no input).
    pub fn set_input_region(&self, region: Option<&[Rect]>) {
        self.window.input_region().set(region.map(<[Rect]>::to_vec));
    }

    /// Sets the cursor shape shown over this window.
    pub fn set_cursor(&self, shape: CursorShape) {
        self.window.set_cursor(shape);
    }

    /// Called on every configure with the new logical size.
    pub fn on_configure(&self, handler: impl Fn(&LayerWindow, Size) + 'static) {
        self.role
            .configure_handlers
            .borrow_mut()
            .push(Rc::new(handler));
    }

    /// Called before each frame is drawn (update animations here). The
    /// returned [`Subscription`] works as [`Window::on_frame`]'s: dropping
    /// it removes the handler, [`Subscription::detach`] keeps it for the
    /// window's lifetime.
    pub fn on_frame(&self, handler: impl Fn(&LayerWindow, FrameTime) + 'static) -> Subscription {
        let role = Rc::downgrade(&self.role);
        self.window.on_frame(move |window, time| {
            if let Some(role) = role.upgrade() {
                handler(
                    &LayerWindow {
                        window: window.clone(),
                        role,
                    },
                    time,
                );
            }
        })
    }

    /// Called for every input event on this window's surface (after the
    /// item tree had it). The returned [`Subscription`] works as
    /// [`Window::on_input`]'s.
    pub fn on_input(&self, handler: impl Fn(&LayerWindow, &InputEvent) + 'static) -> Subscription {
        let role = Rc::downgrade(&self.role);
        self.window.on_input(move |window, event| {
            if let Some(role) = role.upgrade() {
                handler(
                    &LayerWindow {
                        window: window.clone(),
                        role,
                    },
                    event,
                );
            }
        })
    }

    /// Called when the compositor closes the layer surface.
    pub fn on_closed(&self, handler: impl Fn(&LayerWindow) + 'static) {
        self.role
            .closed_handlers
            .borrow_mut()
            .push(Rc::new(handler));
    }

    /// Destroys the layer surface and the surface.
    pub fn close(&self) {
        self.window.close();
    }

    /// Embedded: the compositor took the window's output away; it closes
    /// as when the compositor closes a layer surface.
    pub(crate) fn embedded_closed(&self) {
        self.window.role_closed();
        let handlers = self.role.closed_handlers.borrow().clone();
        for handler in handlers {
            handler(self);
        }
    }
}

/// The layer-shell state of a [`LayerWindow`] as props (see the module
/// documentation).
pub struct LayerProps {
    /// The layer.
    pub layer: Prop<Layer>,
    /// The anchors.
    pub anchors: Prop<Anchors>,
    /// The requested size (0 in a dimension stretches between opposite
    /// anchors).
    pub size: Prop<Size>,
    /// The exclusive zone (−1: ignore other zones, Quickshell's
    /// `ExclusionMode.Ignore`; 0: none).
    pub exclusive_zone: Prop<i32>,
    /// The exclusive edge (v5).
    pub exclusive_edge: Prop<Option<Anchors>>,
    /// The margins.
    pub margins: Prop<Insets>,
    /// Keyboard interactivity.
    pub keyboard: Prop<KeyboardInteractivity>,
    /// Embedded only: raised over every window (`SceneLayer::Raised`).
    pub raised: Prop<bool>,
    /// Embedded only: the order within the scene layer (`None`: creation
    /// order).
    pub z: Prop<Option<i32>>,
    /// Embedded only: what the element is to the compositor.
    pub role: Prop<hyperwm_embed::scene::ElementRole>,
}

impl LayerProps {
    fn from_options(options: &LayerWindowOptions) -> LayerProps {
        LayerProps {
            layer: Prop::new(options.layer),
            anchors: Prop::new(options.anchors),
            size: Prop::new(options.size),
            exclusive_zone: Prop::new(options.exclusive_zone),
            exclusive_edge: Prop::new(options.exclusive_edge),
            margins: Prop::new(options.margins),
            keyboard: Prop::new(options.keyboard),
            raised: Prop::new(options.raised),
            z: Prop::new(options.z),
            role: Prop::new(options.role),
        }
    }
}

/// Batch 2 additions (group C).
impl LayerWindow {
    /// The layer-shell props.
    pub fn props(&self) -> &LayerProps {
        &self.role.props
    }

    /// The common window.
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// The namespace it was created with.
    pub fn namespace(&self) -> &str {
        &self.role.namespace
    }

    /// The output name it was created for.
    pub fn output_name(&self) -> Option<&str> {
        self.role.output_name.as_deref()
    }
}

impl Deref for LayerWindow {
    type Target = Window;
    fn deref(&self) -> &Window {
        &self.window
    }
}

impl PartialEq for LayerWindow {
    fn eq(&self, other: &Self) -> bool {
        self.window == other.window
    }
}

impl std::fmt::Debug for LayerWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LayerWindow")
            .field(&self.role.namespace)
            .finish()
    }
}

impl Dispose for LayerWindow {
    fn dispose(&self) {
        self.close();
    }
}
