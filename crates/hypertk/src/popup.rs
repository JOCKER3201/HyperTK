//! HyperTK, no upstream counterpart: popups (`xdg_popup`). Group C
//! (tk-windows).
//!
//! A [`PopupWindow`] is an `xdg_surface` with the `xdg_popup` role, placed
//! by an `xdg_positioner` relative to a parent window:
//! - parent a `LayerWindow`: `xdg_wm_base.get_xdg_surface`, then
//!   `xdg_surface.get_popup(None, positioner)` and
//!   `zwlr_layer_surface_v1.get_popup(popup)` before the first commit;
//! - parent a `ToplevelWindow` or another `PopupWindow`:
//!   `xdg_surface.get_popup(parent's xdg_surface, positioner)`.
//!
//! The positioner gets `size`, `anchor_rect` (in the parent's surface
//! coordinates, logical px, rounded outwards), `anchor`, `gravity`,
//! `constraint_adjustment`, `offset`, and with `reactive` (v3)
//! `set_reactive`. With `grab`, `xdg_popup.grab(seat, serial)` is sent
//! before the first commit with the seat's last input serial (an explicit
//! grab: the compositor dismisses the popup on a click outside, sending
//! `popup_done`). Each `xdg_popup.configure` + `xdg_surface.configure`
//! updates `geometry` and the window's size, acked before the next commit.
//! `popup_done` emits `dismissed` and closes the window. `reposition`
//! uses `xdg_popup.reposition` (v3, with a token) or, without v3, closes
//! and re-creates the popup with the new options (the item tree stays).
//! Closing the parent closes its popups first (xdg-shell requires popups to
//! be destroyed top-down).
//!
//! In embedded mode (docs/EMBEDDED.md section 5.4) a popup is a scene
//! element in its parent's layer just above it, placed by the same
//! positioner rules against its output (`crate::embedded`); `grab` takes the
//! compositor's popup grab, whose end dismisses it like `popup_done`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::io;
use std::ops::{BitOr, Deref};
use std::rc::Rc;

use hypertk_core::geom::{Point, Rect, Size};
use hypertk_protocols::wayland::{CcWlSeat, CcWlSurface};
use hypertk_protocols::wlr_layer_shell_unstable_v1::CcZwlrLayerSurfaceV1;
use hypertk_protocols::xdg_shell::{
    CcXdgPopup, CcXdgPositioner, CcXdgSurface, CcXdgWmBase, XdgPositionerAnchor,
    XdgPositionerConstraintAdjustment, XdgPositionerGravity,
};
use hypertk_wayland_client::Sp;

use crate::Error;
use crate::layer_window::LayerRole;
use crate::reactive::{Prop, Signal};
use crate::repeater::Dispose;
use crate::toplevel::ToplevelRole;
use crate::window::{WeakWindow, Window, WindowKind, WindowRole};

/// `xdg_positioner.anchor` and `gravity` values.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PopupEdge {
    /// The centre (`none`).
    #[default]
    None,
    /// `top`.
    Top,
    /// `bottom`.
    Bottom,
    /// `left`.
    Left,
    /// `right`.
    Right,
    /// `top_left`.
    TopLeft,
    /// `bottom_left`.
    BottomLeft,
    /// `top_right`.
    TopRight,
    /// `bottom_right`.
    BottomRight,
}

/// `xdg_positioner.constraint_adjustment` bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ConstraintAdjustment(pub u32);

impl ConstraintAdjustment {
    /// None.
    pub const NONE: ConstraintAdjustment = ConstraintAdjustment(0);
    /// `slide_x`.
    pub const SLIDE_X: ConstraintAdjustment = ConstraintAdjustment(1);
    /// `slide_y`.
    pub const SLIDE_Y: ConstraintAdjustment = ConstraintAdjustment(2);
    /// `flip_x`.
    pub const FLIP_X: ConstraintAdjustment = ConstraintAdjustment(4);
    /// `flip_y`.
    pub const FLIP_Y: ConstraintAdjustment = ConstraintAdjustment(8);
    /// `resize_x`.
    pub const RESIZE_X: ConstraintAdjustment = ConstraintAdjustment(16);
    /// `resize_y`.
    pub const RESIZE_Y: ConstraintAdjustment = ConstraintAdjustment(32);
}

impl BitOr for ConstraintAdjustment {
    type Output = ConstraintAdjustment;
    fn bitor(self, rhs: ConstraintAdjustment) -> ConstraintAdjustment {
        ConstraintAdjustment(self.0 | rhs.0)
    }
}

/// Where and how a popup appears.
#[derive(Clone, Debug, PartialEq)]
pub struct PopupOptions {
    /// The rectangle of the parent it is placed against (parent surface
    /// coordinates, logical px; non-empty).
    pub anchor_rect: Rect,
    /// The point of `anchor_rect` it attaches to.
    pub anchor: PopupEdge,
    /// The direction it extends from that point.
    pub gravity: PopupEdge,
    /// What the compositor may do when it does not fit.
    pub constraint_adjustment: ConstraintAdjustment,
    /// An offset from the attachment point.
    pub offset: Point,
    /// The popup's logical size (non-empty).
    pub size: Size,
    /// Take an explicit grab (dismissed by clicks outside; keyboard focus).
    pub grab: bool,
    /// Follow the parent when it moves or resizes (`set_reactive`, v3).
    pub reactive: bool,
}

impl Default for PopupOptions {
    fn default() -> Self {
        PopupOptions {
            anchor_rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            anchor: PopupEdge::None,
            gravity: PopupEdge::None,
            constraint_adjustment: ConstraintAdjustment::SLIDE_X
                | ConstraintAdjustment::SLIDE_Y
                | ConstraintAdjustment::FLIP_X
                | ConstraintAdjustment::FLIP_Y,
            offset: Point::ZERO,
            size: Size::new(1.0, 1.0),
            grab: false,
            reactive: true,
        }
    }
}

impl PopupEdge {
    /// The `xdg_positioner` value (anchor and gravity share them).
    fn value(self) -> u32 {
        match self {
            PopupEdge::None => 0,
            PopupEdge::Top => 1,
            PopupEdge::Bottom => 2,
            PopupEdge::Left => 3,
            PopupEdge::Right => 4,
            PopupEdge::TopLeft => 5,
            PopupEdge::BottomLeft => 6,
            PopupEdge::TopRight => 7,
            PopupEdge::BottomRight => 8,
        }
    }
}

/// A logical rectangle rounded outwards to whole pixels, at least 1×1
/// (`set_anchor_rect` needs a positive size).
fn anchor_rect_px(rect: Rect) -> (i32, i32, i32, i32) {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let x0 = finite(rect.x).floor();
    let y0 = finite(rect.y).floor();
    let x1 = finite(rect.x + rect.width).ceil();
    let y1 = finite(rect.y + rect.height).ceil();
    (
        x0 as i32,
        y0 as i32,
        ((x1 - x0) as i32).max(1),
        ((y1 - y0) as i32).max(1),
    )
}

/// A positive popup size in whole logical pixels.
fn popup_size_px(size: Size) -> (i32, i32) {
    let px = |v: f32| {
        if v.is_finite() && v >= 1.0 {
            v.round() as i32
        } else {
            1
        }
    };
    (px(size.width), px(size.height))
}

/// Creates an `xdg_positioner` for `options` (the caller destroys it).
pub(crate) fn make_positioner(
    wm_base: &Sp<CcXdgWmBase>,
    options: &PopupOptions,
) -> Option<Sp<CcXdgPositioner>> {
    let positioner = CcXdgPositioner::new(wm_base.send_create_positioner()?);
    let (width, height) = popup_size_px(options.size);
    positioner.send_set_size(width, height);
    let (x, y, w, h) = anchor_rect_px(options.anchor_rect);
    positioner.send_set_anchor_rect(x, y, w, h);
    positioner.send_set_anchor(XdgPositionerAnchor(options.anchor.value()));
    positioner.send_set_gravity(XdgPositionerGravity(options.gravity.value()));
    positioner.send_set_constraint_adjustment(XdgPositionerConstraintAdjustment(
        options.constraint_adjustment.0 & 63,
    ));
    let round = |v: f32| if v.is_finite() { v.round() as i32 } else { 0 };
    positioner.send_set_offset(round(options.offset.x), round(options.offset.y));
    if options.reactive && positioner.version() >= 3 {
        positioner.send_set_reactive();
    }
    Some(positioner)
}

/// The parent of a popup on the protocol level.
#[derive(Clone)]
pub(crate) enum PopupParent {
    /// A layer surface: `get_popup(None)`, then
    /// `zwlr_layer_surface_v1.get_popup`.
    Layer(Sp<CcZwlrLayerSurfaceV1>),
    /// A toplevel's or popup's `xdg_surface`.
    Xdg(Sp<CcXdgSurface>),
}

type PopupConfigureHandler = Rc<dyn Fn(u32, Rect)>;
type PopupDoneHandler = Rc<dyn Fn()>;

#[derive(Default)]
struct PopupHandlers {
    configure: Option<PopupConfigureHandler>,
    done: Option<PopupDoneHandler>,
}

/// The protocol side of a popup: its `xdg_surface` and `xdg_popup`. No
/// Vulkan here, so the flow is testable against HyperWM's server core.
pub(crate) struct PopupProtocol {
    wm_base: Sp<CcXdgWmBase>,
    xdg_surface: Sp<CcXdgSurface>,
    popup: Sp<CcXdgPopup>,
    handlers: Rc<RefCell<PopupHandlers>>,
}

impl PopupProtocol {
    /// Creates the popup on `surface` (no commit): positioner, `xdg_surface`,
    /// `get_popup`, the layer parent's `get_popup`, and the grab when
    /// `grab` names a seat and serial.
    pub(crate) fn new(
        wm_base: &Sp<CcXdgWmBase>,
        surface: &Sp<CcWlSurface>,
        parent: &PopupParent,
        options: &PopupOptions,
        grab: Option<(&Sp<CcWlSeat>, u32)>,
    ) -> Option<PopupProtocol> {
        let positioner = make_positioner(wm_base, options)?;
        let xdg_surface = CcXdgSurface::new(wm_base.send_get_xdg_surface(surface)?);
        let xdg_parent = match parent {
            PopupParent::Layer(_) => None,
            PopupParent::Xdg(parent) => Some(&**parent),
        };
        let popup = CcXdgPopup::new(xdg_surface.send_get_popup(xdg_parent, &positioner)?);
        positioner.send_destroy();
        if let PopupParent::Layer(layer) = parent {
            layer.send_get_popup(&popup);
        }
        if let Some((seat, serial)) = grab {
            popup.send_grab(seat, serial);
        }
        let handlers: Rc<RefCell<PopupHandlers>> = Rc::default();
        let geometry = Rc::new(Cell::new(Rect::ZERO));
        {
            let geometry = geometry.clone();
            popup.set_configure(move |_, x, y, width, height| {
                geometry.set(Rect::new(x as f32, y as f32, width as f32, height as f32));
            });
        }
        {
            let handlers = handlers.clone();
            popup.set_popup_done(move |_| {
                let handler = handlers.borrow().done.clone();
                if let Some(handler) = handler {
                    handler();
                }
            });
        }
        {
            let handlers = handlers.clone();
            xdg_surface.set_configure(move |xdg_surface, serial| {
                xdg_surface.send_ack_configure(serial);
                let handler = handlers.borrow().configure.clone();
                if let Some(handler) = handler {
                    handler(serial, geometry.get());
                }
            });
        }
        Some(PopupProtocol {
            wm_base: wm_base.clone(),
            xdg_surface,
            popup,
            handlers,
        })
    }

    /// Called on every `xdg_surface.configure` (after the ack) with the
    /// serial and the geometry of the preceding `xdg_popup.configure`.
    pub(crate) fn set_configure_handler(&self, handler: impl Fn(u32, Rect) + 'static) {
        self.handlers.borrow_mut().configure = Some(Rc::new(handler));
    }

    /// Called on `popup_done`.
    pub(crate) fn set_done_handler(&self, handler: impl Fn() + 'static) {
        self.handlers.borrow_mut().done = Some(Rc::new(handler));
    }

    /// The `xdg_surface` (popups of this popup attach to it).
    pub(crate) fn xdg_surface(&self) -> &Sp<CcXdgSurface> {
        &self.xdg_surface
    }

    /// Whether `xdg_popup.reposition` exists (v3).
    pub(crate) fn can_reposition(&self) -> bool {
        self.popup.version() >= 3
    }

    /// `xdg_popup.reposition` with a new positioner.
    pub(crate) fn reposition(&self, options: &PopupOptions, token: u32) {
        if let Some(positioner) = make_positioner(&self.wm_base, options) {
            self.popup.send_reposition(&positioner, token);
            positioner.send_destroy();
        }
    }

    /// Destroys the popup and its `xdg_surface`.
    pub(crate) fn destroy(&self) {
        self.popup.send_destroy();
        self.xdg_surface.send_destroy();
    }
}

/// The popup role of a window.
pub(crate) struct PopupRole {
    parent: WeakWindow,
    options: RefCell<PopupOptions>,
    protocol: RefCell<Option<PopupProtocol>>,
    geometry: Prop<Rect>,
    dismissed: Signal<()>,
    next_token: Cell<u32>,
}

impl PopupRole {
    /// The parent window.
    pub(crate) fn parent(&self) -> Option<Window> {
        self.parent.upgrade()
    }

    /// The current options.
    pub(crate) fn options(&self) -> PopupOptions {
        self.options.borrow().clone()
    }

    /// Embedded: the backend placed the popup (relative to its parent).
    pub(crate) fn set_geometry(&self, geometry: Rect) {
        self.geometry.set(geometry);
    }

    /// Embedded: the compositor ended the popup's grab (a press outside):
    /// emits `dismissed`, then the window closes.
    pub(crate) fn dismiss(&self, window: &Window) {
        self.dismissed.emit(());
        window.role_closed();
    }

    /// The `xdg_surface` while mapped (popups of this popup).
    pub(crate) fn xdg_surface(&self) -> Option<Sp<CcXdgSurface>> {
        self.protocol
            .borrow()
            .as_ref()
            .map(|p| p.xdg_surface().clone())
    }
}

/// The protocol parent of `parent` (it must be mapped).
fn protocol_parent(parent: &Window) -> Option<PopupParent> {
    if let Some(layer) = parent.typed_role::<LayerRole>() {
        return layer.layer_surface().map(PopupParent::Layer);
    }
    if let Some(popup) = parent.typed_role::<PopupRole>() {
        return popup.xdg_surface().map(PopupParent::Xdg);
    }
    if let Some(toplevel) = parent.typed_role::<ToplevelRole>() {
        return toplevel.xdg_surface().map(PopupParent::Xdg);
    }
    None
}

impl WindowRole for PopupRole {
    fn attach(&self, window: &Window, surface: &Sp<CcWlSurface>) -> Result<(), Error> {
        let Some(app) = window.inner.app.upgrade() else {
            return Err(Error::Io(io::Error::from(io::ErrorKind::NotConnected)));
        };
        let wm_base = app.xdg_wm_base()?;
        let parent = self
            .parent
            .upgrade()
            .filter(|p| !p.is_closed())
            .and_then(|p| protocol_parent(&p))
            .ok_or_else(|| {
                Error::Io(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "the popup's parent is not mapped",
                ))
            })?;
        let options = self.options.borrow().clone();
        let seat = app.seat.wl_seat();
        let grab = match (&seat, options.grab) {
            (Some(seat), true) => Some((seat, app.seat.last_serial())),
            (None, true) => {
                log::warn!("a popup grab without a seat");
                None
            }
            _ => None,
        };
        let protocol = PopupProtocol::new(&wm_base, surface, &parent, &options, grab)
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::BrokenPipe)))?;
        let weak = window.downgrade();
        protocol.set_configure_handler(move |_serial, geometry| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(role) = window.typed_role::<PopupRole>() {
                role.geometry.set(geometry);
            }
            window.configured(geometry.size());
        });
        let weak = window.downgrade();
        protocol.set_done_handler(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(role) = window.typed_role::<PopupRole>() {
                role.dismissed.emit(());
            }
            window.role_closed();
        });
        *self.protocol.borrow_mut() = Some(protocol);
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

/// A popup window. Cheap to clone; derefs to its [`Window`].
#[derive(Clone)]
pub struct PopupWindow {
    window: Window,
    role: Rc<PopupRole>,
}

impl PopupWindow {
    /// Creates the popup of `parent` (a layer, toplevel or popup window
    /// that is mapped; `Error::Bind` without `xdg_wm_base`).
    pub fn new(parent: &Window, options: PopupOptions) -> Result<PopupWindow, Error> {
        let Some(app) = parent.app() else {
            return Err(Error::Io(io::Error::from(io::ErrorKind::NotConnected)));
        };
        // Fail early without the global (embedded popups are scene
        // elements over their parent, docs/EMBEDDED.md section 5.4).
        if !app.is_embedded() {
            app.inner.xdg_wm_base()?;
        }
        let title = format!("{} popup", parent.title());
        let window = Window::new_window(&app, WindowKind::Popup, &title);
        let role = Rc::new(PopupRole {
            parent: parent.downgrade(),
            options: RefCell::new(options),
            protocol: RefCell::new(None),
            geometry: Prop::new(Rect::ZERO),
            dismissed: Signal::new(),
            next_token: Cell::new(0),
        });
        window.set_role(role.clone());
        {
            let parent = parent.downgrade();
            window
                .screen_prop()
                .bind(move || parent.upgrade().and_then(|p| p.screen()));
        }
        {
            let parent_dp = parent.dp();
            window.dp().bind(move || parent_dp.get());
        }
        parent.add_popup(&window);
        if let Err(e) = window.map() {
            window.close();
            return Err(e);
        }
        Ok(PopupWindow { window, role })
    }

    /// Moves or resizes it (see the module documentation).
    pub fn reposition(&self, options: &PopupOptions) {
        *self.role.options.borrow_mut() = options.clone();
        if self.window.is_closed() {
            return;
        }
        if self.window.is_embedded() {
            crate::embedded::window_changed(&self.window);
            return;
        }
        let repositioned = {
            let protocol = self.role.protocol.borrow();
            match protocol.as_ref() {
                Some(protocol) if protocol.can_reposition() => {
                    let token = self.role.next_token.get().wrapping_add(1);
                    self.role.next_token.set(token);
                    protocol.reposition(options, token);
                    true
                }
                _ => false,
            }
        };
        if repositioned {
            self.window.request_commit();
        } else {
            // Without v3: a new popup with the new options.
            self.window.remap();
        }
    }

    /// Its position and size relative to the parent's surface, from the
    /// last configure (tracked).
    pub fn geometry(&self) -> Rect {
        self.role.geometry.get()
    }

    /// The parent.
    pub fn parent(&self) -> Option<Window> {
        self.role.parent.upgrade()
    }

    /// Emitted when the compositor dismissed it (`popup_done`).
    pub fn dismissed(&self) -> Signal<()> {
        self.role.dismissed.clone()
    }

    /// The window.
    pub fn window(&self) -> &Window {
        &self.window
    }
}

impl Deref for PopupWindow {
    type Target = Window;
    fn deref(&self) -> &Window {
        &self.window
    }
}

impl PartialEq for PopupWindow {
    fn eq(&self, other: &Self) -> bool {
        self.window == other.window
    }
}

impl std::fmt::Debug for PopupWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PopupWindow")
            .field(&self.role.geometry.get_untracked())
            .finish()
    }
}

impl Dispose for PopupWindow {
    fn dispose(&self) {
        self.window.close();
    }
}
