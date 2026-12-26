// HyperTK, no upstream counterpart: the protocol side of a layer window.
//
// A `zwlr_layer_surface_v1` on a `wl_surface`: the initial state sent before
// the first commit, the setters, `configure` (acknowledged before the owner
// sees the size) and `closed`; and the input region of any window's surface
// through `wl_region`.
// No Vulkan here, so the protocol flow is testable against HyperWM's server
// core on its own.

use std::cell::RefCell;
use std::rc::Rc;

use hypertk_core::geom::{Insets, Rect, Size};
use hypertk_protocols::wayland::{CcWlCompositor, CcWlOutput, CcWlRegion, CcWlSurface};
use hypertk_protocols::wlr_layer_shell_unstable_v1::{
    CcZwlrLayerShellV1, CcZwlrLayerSurfaceV1, ZwlrLayerShellV1Layer, ZwlrLayerSurfaceV1Anchor,
    ZwlrLayerSurfaceV1KeyboardInteractivity,
};
use hypertk_wayland_client::Sp;

use crate::{Anchors, KeyboardInteractivity, Layer, LayerWindowOptions};

/// The protocol value of a layer.
pub(crate) fn layer_value(layer: Layer) -> ZwlrLayerShellV1Layer {
    ZwlrLayerShellV1Layer(match layer {
        Layer::Background => 0,
        Layer::Bottom => 1,
        Layer::Top => 2,
        Layer::Overlay => 3,
    })
}

/// The protocol value of a keyboard interactivity.
pub(crate) fn keyboard_value(
    keyboard: KeyboardInteractivity,
) -> ZwlrLayerSurfaceV1KeyboardInteractivity {
    ZwlrLayerSurfaceV1KeyboardInteractivity(match keyboard {
        KeyboardInteractivity::None => 0,
        KeyboardInteractivity::Exclusive => 1,
        KeyboardInteractivity::OnDemand => 2,
    })
}

/// A logical length as the protocol's unsigned size (negative and NaN → 0).
fn protocol_size(value: f32) -> u32 {
    if value.is_finite() && value > 0.0 {
        value.round() as u32
    } else {
        0
    }
}

fn round(value: f32) -> i32 {
    if value.is_finite() {
        value.round() as i32
    } else {
        0
    }
}

type ConfigureHandler = Rc<dyn Fn(u32, Size)>;
type ClosedHandler = Rc<dyn Fn()>;

#[derive(Default)]
struct Handlers {
    configure: Option<ConfigureHandler>,
    closed: Option<ClosedHandler>,
}

/// Sets `surface`'s input region in logical pixels (`None`: the whole
/// surface; an empty slice: no input), each rectangle rounded outwards.
/// Double-buffered: it applies with the next commit.
pub(crate) fn send_input_region(
    compositor: &Sp<CcWlCompositor>,
    surface: &Sp<CcWlSurface>,
    region: Option<&[Rect]>,
) {
    match region {
        None => surface.send_set_input_region(None),
        Some(rects) => {
            let Some(proxy) = compositor.send_create_region() else {
                return;
            };
            let wl_region = CcWlRegion::new(proxy);
            for r in rects {
                let x0 = r.x.floor();
                let y0 = r.y.floor();
                let x1 = (r.x + r.width).ceil();
                let y1 = (r.y + r.height).ceil();
                if x1 > x0 && y1 > y0 {
                    wl_region.send_add(round(x0), round(y0), round(x1 - x0), round(y1 - y0));
                }
            }
            surface.send_set_input_region(Some(&wl_region));
            wl_region.send_destroy();
        }
    }
}

/// A layer surface.
pub(crate) struct LayerShellSurface {
    layer_surface: Sp<CcZwlrLayerSurfaceV1>,
    /// The size asked for, used for dimensions the compositor leaves to the
    /// client (configure with 0).
    requested: Rc<RefCell<Size>>,
    handlers: Rc<RefCell<Handlers>>,
}

impl LayerShellSurface {
    /// Creates the layer surface on `surface` and sends the initial state
    /// (without committing).
    pub(crate) fn new(
        shell: &Sp<CcZwlrLayerShellV1>,
        surface: &Sp<CcWlSurface>,
        output: Option<&Sp<CcWlOutput>>,
        options: &LayerWindowOptions,
    ) -> Option<LayerShellSurface> {
        let proxy = shell.send_get_layer_surface(
            surface,
            output.map(|o| &**o),
            layer_value(options.layer),
            &options.namespace,
        )?;
        let layer_surface = CcZwlrLayerSurfaceV1::new(proxy);
        let handlers: Rc<RefCell<Handlers>> = Rc::default();
        let this = LayerShellSurface {
            layer_surface,
            requested: Rc::new(RefCell::new(options.size)),
            handlers,
        };
        {
            let handlers = this.handlers.clone();
            let requested = this.requested.clone();
            this.layer_surface
                .set_configure(move |layer_surface, serial, width, height| {
                    layer_surface.send_ack_configure(serial);
                    let asked = *requested.borrow();
                    let size = Size::new(
                        if width == 0 {
                            asked.width
                        } else {
                            width as f32
                        },
                        if height == 0 {
                            asked.height
                        } else {
                            height as f32
                        },
                    );
                    let handler = handlers.borrow().configure.clone();
                    if let Some(handler) = handler {
                        handler(serial, size);
                    }
                });
        }
        {
            let handlers = this.handlers.clone();
            this.layer_surface.set_closed(move |_| {
                let handler = handlers.borrow().closed.clone();
                if let Some(handler) = handler {
                    handler();
                }
            });
        }
        this.set_size(options.size);
        this.set_anchors(options.anchors);
        this.set_exclusive_zone(options.exclusive_zone);
        if let Some(edge) = options.exclusive_edge {
            this.set_exclusive_edge(edge);
        }
        this.set_margins(options.margins);
        this.set_keyboard_interactivity(options.keyboard);
        Some(this)
    }

    /// Called on every configure (after `ack_configure`) with the serial
    /// and the logical size.
    pub(crate) fn set_configure_handler(&self, handler: impl Fn(u32, Size) + 'static) {
        self.handlers.borrow_mut().configure = Some(Rc::new(handler));
    }

    /// Called when the compositor closes the layer surface.
    pub(crate) fn set_closed_handler(&self, handler: impl Fn() + 'static) {
        self.handlers.borrow_mut().closed = Some(Rc::new(handler));
    }

    pub(crate) fn set_layer(&self, layer: Layer) {
        if self.layer_surface.version() >= 2 {
            self.layer_surface.send_set_layer(layer_value(layer));
        } else {
            log::warn!("zwlr_layer_surface_v1 v1 cannot change its layer");
        }
    }

    pub(crate) fn set_size(&self, size: Size) {
        *self.requested.borrow_mut() = size;
        self.layer_surface
            .send_set_size(protocol_size(size.width), protocol_size(size.height));
    }

    pub(crate) fn set_anchors(&self, anchors: Anchors) {
        self.layer_surface
            .send_set_anchor(ZwlrLayerSurfaceV1Anchor(anchors.0 & Anchors::ALL.0));
    }

    pub(crate) fn set_exclusive_zone(&self, zone: i32) {
        self.layer_surface.send_set_exclusive_zone(zone);
    }

    pub(crate) fn set_exclusive_edge(&self, edge: Anchors) {
        if self.layer_surface.version() >= 5 {
            self.layer_surface
                .send_set_exclusive_edge(ZwlrLayerSurfaceV1Anchor(edge.0 & Anchors::ALL.0));
        } else {
            log::debug!("set_exclusive_edge needs zwlr_layer_surface_v1 v5");
        }
    }

    pub(crate) fn set_margins(&self, margins: Insets) {
        self.layer_surface.send_set_margin(
            round(margins.top),
            round(margins.right),
            round(margins.bottom),
            round(margins.left),
        );
    }

    pub(crate) fn set_keyboard_interactivity(&self, keyboard: KeyboardInteractivity) {
        let keyboard =
            if keyboard == KeyboardInteractivity::OnDemand && self.layer_surface.version() < 4 {
                log::warn!("on-demand keyboard interactivity needs zwlr_layer_surface_v1 v4");
                KeyboardInteractivity::Exclusive
            } else {
                keyboard
            };
        self.layer_surface
            .send_set_keyboard_interactivity(keyboard_value(keyboard));
    }

    /// The `zwlr_layer_surface_v1` (popups attach to it).
    pub(crate) fn layer_surface(&self) -> &Sp<CcZwlrLayerSurfaceV1> {
        &self.layer_surface
    }

    /// Destroys the layer surface (the wl_surface stays with its owner).
    pub(crate) fn destroy(&self) {
        self.layer_surface.send_destroy();
    }
}
