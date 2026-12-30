//! HyperTK, no upstream counterpart: the outputs as a model (Quickshell's
//! `Quickshell.screens` and `ShellScreen`). Group C (tk-windows).
//!
//! `App::new` binds every `wl_output` (v2..=4) and, when offered,
//! `zxdg_output_manager_v1` (v1..=3) with one `zxdg_output_v1` per output,
//! and round-trips so that the first screens are complete when `new`
//! returns. A [`Screen`] becomes part of [`Screens`] after its first
//! `wl_output.done` (and, with xdg-output v1/v2, its first
//! `zxdg_output_v1.done`); later `done` events update its props in one
//! batch. A removed global (`GlobalList::set_on_removed`) removes the
//! screen: it leaves the model (`ModelChange::Removed`), `removed` is
//! emitted, `connected` becomes false, and `wl_output.release` (v3+) is
//! sent.
//!
//! Values:
//! - `name`, `description`: `wl_output` v4 `name`/`description`, else
//!   xdg-output's;
//! - `make`, `model`, `physical_size_mm`, `transform`, `subpixel`:
//!   `wl_output.geometry`;
//! - `mode_size`, `refresh_mhz`: the current `wl_output.mode`;
//! - `logical_geometry`: xdg-output `logical_position` and `logical_size`;
//!   without xdg-output: position (0, 0) and the mode size (transformed)
//!   divided by the integer scale;
//! - `scale`: the mode width after the transform divided by the logical
//!   width, rounded to the nearest 1/120 (the fractional scale the
//!   compositor uses for the output); without xdg-output the integer
//!   `wl_output.scale`;
//! - `width()`/`height()`: the logical size (QML `screen.width`).
//!
//! The model's key of a screen is its `wl_output` global name. Every getter
//! is tracked.
//!
//! In embedded mode (docs/EMBEDDED.md section 5.9) the screens come from the
//! compositor's `OutputInfo`s instead: the snapshot's enabled outputs, then
//! `OutputAdded`, `OutputChanged` and `OutputRemoved`, with the same values
//! (name, description, make, model, logical geometry, scale, mode, refresh,
//! transform, physical size) plus the HDR fields
//! ([`Screen::color_description`], [`Screen::hdr`]); the model's key is the
//! output id.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use hypertk_core::geom::Rect;
use hypertk_protocols::GlobalList;
use hypertk_protocols::wayland::{CcWlOutput, WL_OUTPUT_INTERFACE, WlOutputMode};
use hypertk_protocols::xdg_output_unstable_v1::{
    CcZxdgOutputManagerV1, CcZxdgOutputV1, ZXDG_OUTPUT_MANAGER_V1_INTERFACE,
};
use hypertk_wayland_client::{Connection, Proxy, Sp};
use hyperwm_embed::OutputId;
use hyperwm_embed::color::{ColorDescription, HdrMetadata};
use hyperwm_embed::output::OutputInfo;

use crate::app::App;
use crate::model::{ListModel, Model, ModelChange, ModelKey};
use crate::reactive::{Prop, Signal, Subscription, batch};
use crate::repeater::{Dispose, Instantiator};

/// `wl_output.transform`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum OutputTransform {
    /// `normal`.
    #[default]
    Normal,
    /// `90`.
    Rotate90,
    /// `180`.
    Rotate180,
    /// `270`.
    Rotate270,
    /// `flipped`.
    Flipped,
    /// `flipped_90`.
    Flipped90,
    /// `flipped_180`.
    Flipped180,
    /// `flipped_270`.
    Flipped270,
}

impl OutputTransform {
    /// The transform of a protocol value (unknown values: `Normal`).
    fn from_protocol(value: u32) -> OutputTransform {
        match value {
            1 => OutputTransform::Rotate90,
            2 => OutputTransform::Rotate180,
            3 => OutputTransform::Rotate270,
            4 => OutputTransform::Flipped,
            5 => OutputTransform::Flipped90,
            6 => OutputTransform::Flipped180,
            7 => OutputTransform::Flipped270,
            _ => OutputTransform::Normal,
        }
    }

    /// Whether it swaps width and height.
    fn swaps_axes(self) -> bool {
        matches!(
            self,
            OutputTransform::Rotate90
                | OutputTransform::Rotate270
                | OutputTransform::Flipped90
                | OutputTransform::Flipped270
        )
    }
}

/// What the protocol told about an output.
#[derive(Clone, PartialEq, Debug, Default)]
struct ScreenData {
    wl_name: Option<String>,
    wl_description: Option<String>,
    xdg_name: Option<String>,
    xdg_description: Option<String>,
    make: String,
    model: String,
    physical_size_mm: (i32, i32),
    transform: OutputTransform,
    mode_size: (i32, i32),
    refresh_mhz: i32,
    integer_scale: i32,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    /// Embedded mode: what only the compositor's `OutputInfo` tells.
    embedded: Option<EmbeddedOutput>,
}

/// The parts of an embedded screen that the Wayland protocols do not carry.
#[derive(Clone, PartialEq, Debug)]
struct EmbeddedOutput {
    id: OutputId,
    scale: f64,
    color: ColorDescription,
    hdr: Option<HdrMetadata>,
}

impl ScreenData {
    /// The data of an embedded screen.
    fn from_output(info: &OutputInfo) -> ScreenData {
        let mode = info.mode.unwrap_or_default();
        let scale = if info.scale.is_finite() && info.scale > 0.0 {
            info.scale
        } else {
            1.0
        };
        ScreenData {
            wl_name: Some(info.name.clone()),
            wl_description: Some(info.description.clone()),
            xdg_name: None,
            xdg_description: None,
            make: info.make.clone(),
            model: info.model.clone(),
            physical_size_mm: info.physical_size_mm,
            transform: OutputTransform::from_protocol(info.transform as u32),
            mode_size: (mode.width, mode.height),
            refresh_mhz: i32::try_from(mode.refresh_mhz).unwrap_or(i32::MAX),
            integer_scale: scale.ceil() as i32,
            logical_position: Some((
                info.position.x.round() as i32,
                info.position.y.round() as i32,
            )),
            logical_size: Some((
                info.logical_size.width.round() as i32,
                info.logical_size.height.round() as i32,
            )),
            embedded: Some(EmbeddedOutput {
                id: info.id,
                scale,
                color: info.color,
                hdr: info.hdr,
            }),
        }
    }
}

/// The model key of an embedded screen (its output id).
fn embedded_key(id: OutputId) -> u32 {
    u32::try_from(id.0).unwrap_or(u32::MAX)
}

impl ScreenData {
    fn name(&self) -> String {
        self.wl_name
            .clone()
            .or_else(|| self.xdg_name.clone())
            .unwrap_or_default()
    }

    fn description(&self) -> String {
        self.wl_description
            .clone()
            .or_else(|| self.xdg_description.clone())
            .unwrap_or_default()
    }

    /// The mode size after the transform.
    fn transformed_mode(&self) -> (i32, i32) {
        let (w, h) = self.mode_size;
        if self.transform.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    fn logical_geometry(&self) -> Rect {
        match self.logical_size {
            Some((w, h)) => {
                let (x, y) = self.logical_position.unwrap_or((0, 0));
                Rect::new(x as f32, y as f32, w as f32, h as f32)
            }
            None => {
                let (w, h) = self.transformed_mode();
                let scale = self.integer_scale.max(1);
                Rect::new(0.0, 0.0, (w / scale) as f32, (h / scale) as f32)
            }
        }
    }

    fn scale(&self) -> f64 {
        if let Some(embedded) = &self.embedded {
            return embedded.scale;
        }
        match self.logical_size {
            Some((logical_width, _)) if logical_width > 0 && self.mode_size.0 > 0 => {
                fractional_scale(self.transformed_mode().0, logical_width)
            }
            _ => f64::from(self.integer_scale.max(1)),
        }
    }
}

/// `pixels / logical` rounded to the nearest 1/120 (the unit of
/// `wp_fractional_scale_v1`).
fn fractional_scale(pixels: i32, logical: i32) -> f64 {
    let ratio = f64::from(pixels) / f64::from(logical);
    (ratio * 120.0).round() / 120.0
}

struct ScreenInner {
    global_name: u32,
    output: RefCell<Option<Sp<CcWlOutput>>>,
    xdg: RefCell<Option<Sp<CcZxdgOutputV1>>>,
    /// Events since the last `done`.
    pending: RefCell<ScreenData>,
    /// The applied state (tracked).
    data: Prop<ScreenData>,
    connected: Prop<bool>,
    wl_done: Cell<bool>,
    xdg_done: Cell<bool>,
    /// xdg-output v1/v2 has its own `done`, which must arrive once too.
    needs_xdg_done: Cell<bool>,
    in_model: Cell<bool>,
}

/// An output. Cheap to clone; equality is identity.
#[derive(Clone)]
pub struct Screen {
    inner: Rc<ScreenInner>,
}

impl PartialEq for Screen {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for Screen {}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Screen")
            .field(&self.inner.data.get_untracked().name())
            .finish()
    }
}

impl Screen {
    /// The connector name (`DP-3`).
    pub fn name(&self) -> String {
        self.inner.data.with(ScreenData::name)
    }

    /// The description.
    pub fn description(&self) -> String {
        self.inner.data.with(ScreenData::description)
    }

    /// The manufacturer.
    pub fn make(&self) -> String {
        self.inner.data.with(|d| d.make.clone())
    }

    /// The model.
    pub fn model(&self) -> String {
        self.inner.data.with(|d| d.model.clone())
    }

    /// The physical size in millimetres (0 when unknown).
    pub fn physical_size_mm(&self) -> (i32, i32) {
        self.inner.data.with(|d| d.physical_size_mm)
    }

    /// Embedded only: how the output interprets pixel values (sRGB, or
    /// PQ/BT.2020 in HDR mode), from `OutputInfo::color`; `None` with the
    /// client backend (docs/EMBEDDED.md section 5.9).
    pub fn color_description(&self) -> Option<ColorDescription> {
        self.inner
            .data
            .with(|d| d.embedded.as_ref().map(|e| e.color))
    }

    /// Embedded only: the output's HDR metadata (`OutputInfo::hdr`) when it
    /// is HDR-capable; `None` otherwise and with the client backend (section
    /// 5.9).
    pub fn hdr(&self) -> Option<HdrMetadata> {
        self.inner
            .data
            .with(|d| d.embedded.as_ref().and_then(|e| e.hdr))
    }

    /// Embedded mode: the compositor's output.
    pub(crate) fn output_id(&self) -> Option<OutputId> {
        crate::reactive::untracked(|| self.inner.data.with(|d| d.embedded.as_ref().map(|e| e.id)))
    }

    /// The position and size in the compositor's logical space.
    pub fn logical_geometry(&self) -> Rect {
        self.inner.data.with(ScreenData::logical_geometry)
    }

    /// The logical width (QML `screen.width`).
    pub fn width(&self) -> f32 {
        self.logical_geometry().width
    }

    /// The logical height.
    pub fn height(&self) -> f32 {
        self.logical_geometry().height
    }

    /// The fractional scale (QML `devicePixelRatio`).
    pub fn scale(&self) -> f64 {
        self.inner.data.with(ScreenData::scale)
    }

    /// `wl_output.scale`.
    pub fn integer_scale(&self) -> i32 {
        self.inner.data.with(|d| d.integer_scale.max(1))
    }

    /// The current mode in pixels.
    pub fn mode_size(&self) -> (i32, i32) {
        self.inner.data.with(|d| d.mode_size)
    }

    /// The current mode's refresh rate in mHz.
    pub fn refresh_mhz(&self) -> i32 {
        self.inner.data.with(|d| d.refresh_mhz)
    }

    /// The transform.
    pub fn transform(&self) -> OutputTransform {
        self.inner.data.with(|d| d.transform)
    }

    /// Whether the output still exists.
    pub fn connected(&self) -> bool {
        self.inner.connected.get()
    }

    /// The bound `wl_output`.
    pub fn wl_output(&self) -> Option<Sp<CcWlOutput>> {
        self.inner.output.borrow().clone()
    }

    /// The `wl_output`'s proxy (matching `wl_surface.enter`).
    pub(crate) fn output_proxy(&self) -> Option<Proxy> {
        self.inner.output.borrow().as_ref().and_then(|o| o.proxy())
    }

    /// The global name (the model's key).
    pub(crate) fn global_name(&self) -> u32 {
        self.inner.global_name
    }
}

type Observer = Rc<dyn Fn(&ModelChange)>;

struct ScreensInner {
    /// `None` in embedded mode.
    conn: Option<Connection>,
    xdg_manager: Option<Sp<CcZxdgOutputManagerV1>>,
    /// Every bound output in announcement order, complete or not.
    all: RefCell<Vec<Screen>>,
    /// The screens in the model (tracked).
    list: Prop<Vec<Screen>>,
    observers: RefCell<Vec<(u64, Observer)>>,
    next_observer: Cell<u64>,
    model: OnceCell<Model<Screen>>,
    added: Signal<Screen>,
    removed: Signal<Screen>,
}

/// The screens of the app. Cheap to clone.
#[derive(Clone)]
pub struct Screens {
    /// A screen appeared (after it joined the model).
    pub added: Signal<Screen>,
    /// A screen went away (after it left the model).
    pub removed: Signal<Screen>,
    inner: Rc<ScreensInner>,
}

impl Screens {
    /// Binds the outputs offered now and follows the registry; the caller
    /// round-trips once so that they complete.
    pub(crate) fn new(conn: &Connection, globals: &Rc<GlobalList>) -> Screens {
        let xdg_manager = globals
            .bind(&ZXDG_OUTPUT_MANAGER_V1_INTERFACE, 1..=3)
            .ok()
            .map(CcZxdgOutputManagerV1::new);
        let added = Signal::new();
        let removed = Signal::new();
        let inner = Rc::new(ScreensInner {
            conn: Some(conn.clone()),
            xdg_manager,
            all: RefCell::new(Vec::new()),
            list: Prop::new(Vec::new()),
            observers: RefCell::new(Vec::new()),
            next_observer: Cell::new(0),
            model: OnceCell::new(),
            added: added.clone(),
            removed: removed.clone(),
        });
        for info in globals.find_all("wl_output") {
            ScreensInner::bind(&inner, globals, &info);
        }
        {
            let weak = Rc::downgrade(&inner);
            let globals_weak = Rc::downgrade(globals);
            globals.set_on_added(move |info| {
                if info.interface != "wl_output" {
                    return;
                }
                if let (Some(inner), Some(globals)) = (weak.upgrade(), globals_weak.upgrade()) {
                    ScreensInner::bind(&inner, &globals, info);
                }
            });
        }
        {
            let weak = Rc::downgrade(&inner);
            globals.set_on_removed(move |info| {
                if let Some(inner) = weak.upgrade() {
                    ScreensInner::remove(&inner, info.name);
                }
            });
        }
        Screens {
            added,
            removed,
            inner,
        }
    }

    /// The screens in the order the compositor announced them (tracked).
    pub fn list(&self) -> Vec<Screen> {
        self.inner.list.get()
    }

    /// The screens as a model (keys: global names).
    pub fn model(&self) -> Model<Screen> {
        self.inner
            .model
            .get_or_init(|| {
                Model::new(ScreensModel {
                    inner: Rc::downgrade(&self.inner),
                })
            })
            .clone()
    }

    /// The screen of that name (tracked).
    pub fn by_name(&self, name: &str) -> Option<Screen> {
        self.list().into_iter().find(|s| s.name() == name)
    }

    /// The screens of an embedded app: the enabled ones of `outputs` (the
    /// snapshot's), kept current by [`Screens::output_changed`] and
    /// [`Screens::output_removed`].
    pub(crate) fn new_embedded(outputs: &[OutputInfo]) -> Screens {
        let added = Signal::new();
        let removed = Signal::new();
        let inner = Rc::new(ScreensInner {
            conn: None,
            xdg_manager: None,
            all: RefCell::new(Vec::new()),
            list: Prop::new(Vec::new()),
            observers: RefCell::new(Vec::new()),
            next_observer: Cell::new(0),
            model: OnceCell::new(),
            added: added.clone(),
            removed: removed.clone(),
        });
        let screens = Screens {
            added,
            removed,
            inner,
        };
        for info in outputs {
            screens.output_changed(info);
        }
        screens
    }

    /// Embedded mode: an output was added or changed (`OutputAdded`,
    /// `OutputChanged`). A disabled output leaves the model.
    pub(crate) fn output_changed(&self, info: &OutputInfo) {
        if !info.enabled {
            self.output_removed(info.id);
            return;
        }
        let key = embedded_key(info.id);
        let existing = self
            .inner
            .all
            .borrow()
            .iter()
            .find(|s| s.inner.global_name == key)
            .cloned();
        let screen = existing.unwrap_or_else(|| {
            let screen = Screen {
                inner: Rc::new(ScreenInner {
                    global_name: key,
                    output: RefCell::new(None),
                    xdg: RefCell::new(None),
                    pending: RefCell::new(ScreenData::default()),
                    data: Prop::new(ScreenData::default()),
                    connected: Prop::new(true),
                    wl_done: Cell::new(true),
                    xdg_done: Cell::new(true),
                    needs_xdg_done: Cell::new(false),
                    in_model: Cell::new(false),
                }),
            };
            self.inner.all.borrow_mut().push(screen.clone());
            screen
        });
        *screen.inner.pending.borrow_mut() = ScreenData::from_output(info);
        ScreensInner::done(&self.inner, &screen.inner);
    }

    /// Embedded mode: an output went away (`OutputRemoved`).
    pub(crate) fn output_removed(&self, id: OutputId) {
        ScreensInner::remove(&self.inner, embedded_key(id));
    }

    /// Embedded mode: the screen of an output (untracked).
    pub(crate) fn by_output(&self, id: OutputId) -> Option<Screen> {
        self.inner
            .list
            .get_untracked()
            .into_iter()
            .find(|s| s.output_id() == Some(id))
    }
}

impl ScreensInner {
    /// Binds the output `info` and its xdg-output.
    fn bind(this: &Rc<ScreensInner>, globals: &GlobalList, info: &hypertk_protocols::GlobalInfo) {
        if this
            .all
            .borrow()
            .iter()
            .any(|s| s.inner.global_name == info.name)
        {
            return;
        }
        let proxy = match globals.bind_global(info, &WL_OUTPUT_INTERFACE, 2..=4) {
            Ok(proxy) => proxy,
            Err(e) => {
                log::warn!("wl_output {}: {e}", info.name);
                return;
            }
        };
        let output = CcWlOutput::new(proxy);
        let screen = Screen {
            inner: Rc::new(ScreenInner {
                global_name: info.name,
                output: RefCell::new(Some(output.clone())),
                xdg: RefCell::new(None),
                pending: RefCell::new(ScreenData {
                    integer_scale: 1,
                    ..ScreenData::default()
                }),
                data: Prop::new(ScreenData {
                    integer_scale: 1,
                    ..ScreenData::default()
                }),
                connected: Prop::new(true),
                wl_done: Cell::new(false),
                xdg_done: Cell::new(false),
                needs_xdg_done: Cell::new(false),
                in_model: Cell::new(false),
            }),
        };
        let weak = Rc::downgrade(&screen.inner);
        output.set_geometry(
            move |_, _x, _y, width_mm, height_mm, _subpixel, make, model, transform| {
                if let Some(screen) = weak.upgrade() {
                    let mut pending = screen.pending.borrow_mut();
                    pending.physical_size_mm = (width_mm, height_mm);
                    pending.make = make.to_owned();
                    pending.model = model.to_owned();
                    pending.transform = OutputTransform::from_protocol(transform.0);
                }
            },
        );
        let weak = Rc::downgrade(&screen.inner);
        output.set_mode(move |_, flags, width, height, refresh| {
            if let Some(screen) = weak.upgrade()
                && flags.contains(WlOutputMode::CURRENT)
            {
                let mut pending = screen.pending.borrow_mut();
                pending.mode_size = (width, height);
                pending.refresh_mhz = refresh;
            }
        });
        let weak = Rc::downgrade(&screen.inner);
        output.set_scale(move |_, factor| {
            if let Some(screen) = weak.upgrade() {
                screen.pending.borrow_mut().integer_scale = factor;
            }
        });
        let weak = Rc::downgrade(&screen.inner);
        output.set_name(move |_, name| {
            if let Some(screen) = weak.upgrade() {
                screen.pending.borrow_mut().wl_name = Some(name.to_owned());
            }
        });
        let weak = Rc::downgrade(&screen.inner);
        output.set_description(move |_, description| {
            if let Some(screen) = weak.upgrade() {
                screen.pending.borrow_mut().wl_description = Some(description.to_owned());
            }
        });
        let weak = Rc::downgrade(&screen.inner);
        let screens = Rc::downgrade(this);
        output.set_done(move |_| {
            if let (Some(screen), Some(screens)) = (weak.upgrade(), screens.upgrade()) {
                screen.wl_done.set(true);
                ScreensInner::done(&screens, &screen);
            }
        });

        if let Some(xdg) = this
            .xdg_manager
            .as_ref()
            .and_then(|manager| manager.send_get_xdg_output(&output))
            .map(CcZxdgOutputV1::new)
        {
            screen.inner.needs_xdg_done.set(xdg.version() < 3);
            let weak = Rc::downgrade(&screen.inner);
            xdg.set_logical_position(move |_, x, y| {
                if let Some(screen) = weak.upgrade() {
                    screen.pending.borrow_mut().logical_position = Some((x, y));
                }
            });
            let weak = Rc::downgrade(&screen.inner);
            xdg.set_logical_size(move |_, width, height| {
                if let Some(screen) = weak.upgrade() {
                    screen.pending.borrow_mut().logical_size = Some((width, height));
                }
            });
            let weak = Rc::downgrade(&screen.inner);
            xdg.set_name(move |_, name| {
                if let Some(screen) = weak.upgrade() {
                    screen.pending.borrow_mut().xdg_name = Some(name.to_owned());
                }
            });
            let weak = Rc::downgrade(&screen.inner);
            xdg.set_description(move |_, description| {
                if let Some(screen) = weak.upgrade() {
                    screen.pending.borrow_mut().xdg_description = Some(description.to_owned());
                }
            });
            let weak = Rc::downgrade(&screen.inner);
            let screens = Rc::downgrade(this);
            xdg.set_done(move |_| {
                if let (Some(screen), Some(screens)) = (weak.upgrade(), screens.upgrade()) {
                    screen.xdg_done.set(true);
                    ScreensInner::done(&screens, &screen);
                }
            });
            *screen.inner.xdg.borrow_mut() = Some(xdg);
        }
        this.all.borrow_mut().push(screen);
        if let Some(conn) = &this.conn
            && let Err(e) = conn.flush()
            && e.kind() != std::io::ErrorKind::WouldBlock
        {
            log::warn!("binding an output: {e}");
        }
    }

    /// A `done` (of `wl_output` or of xdg-output v1/v2): applies the
    /// pending state and adds the screen to the model once it is complete.
    fn done(this: &Rc<ScreensInner>, screen_inner: &Rc<ScreenInner>) {
        // With xdg-output, its logical size must have come (v3 sends it
        // before a `wl_output.done`; v1 and v2 end with their own `done`).
        let has_xdg = screen_inner.xdg.borrow().is_some();
        let complete = screen_inner.wl_done.get()
            && (!screen_inner.needs_xdg_done.get() || screen_inner.xdg_done.get())
            && (!has_xdg || screen_inner.pending.borrow().logical_size.is_some());
        if !complete || !screen_inner.connected.get_untracked() {
            return;
        }
        let screen = Screen {
            inner: screen_inner.clone(),
        };
        let data = screen_inner.pending.borrow().clone();
        batch(|| {
            screen_inner.data.set(data);
            if !screen_inner.in_model.get() {
                screen_inner.in_model.set(true);
                // Announcement order: after every earlier screen in the model.
                let index = this
                    .all
                    .borrow()
                    .iter()
                    .take_while(|s| **s != screen)
                    .filter(|s| s.inner.in_model.get())
                    .count();
                this.list.update(|list| list.insert(index, screen.clone()));
                this.notify(&ModelChange::Inserted { index, count: 1 });
                log::debug!("screen {} added", screen_inner.data.get_untracked().name());
                this.added.emit(screen.clone());
            }
        });
    }

    /// The global `global_name` went away.
    fn remove(this: &Rc<ScreensInner>, global_name: u32) {
        let screen = {
            let mut all = this.all.borrow_mut();
            let Some(position) = all.iter().position(|s| s.inner.global_name == global_name) else {
                return;
            };
            all.remove(position)
        };
        batch(|| {
            if screen.inner.in_model.replace(false) {
                let index = this.list.get_untracked().iter().position(|s| *s == screen);
                if let Some(index) = index {
                    this.list.update(|list| {
                        list.remove(index);
                    });
                    this.notify(&ModelChange::Removed { index, count: 1 });
                }
            }
            screen.inner.connected.set(false);
            log::debug!(
                "screen {} removed",
                screen.inner.data.get_untracked().name()
            );
            this.removed.emit(screen.clone());
        });
        if let Some(xdg) = screen.inner.xdg.borrow_mut().take() {
            xdg.send_destroy();
        }
        if let Some(output) = screen.inner.output.borrow_mut().take()
            && output.version() >= 3
        {
            output.send_release();
        }
    }

    fn notify(&self, change: &ModelChange) {
        let observers: Vec<Observer> = self
            .observers
            .borrow()
            .iter()
            .map(|(_, o)| o.clone())
            .collect();
        for observer in observers {
            observer(change);
        }
    }
}

/// The screens as a [`ListModel`].
struct ScreensModel {
    inner: Weak<ScreensInner>,
}

impl ListModel<Screen> for ScreensModel {
    fn row_count(&self) -> usize {
        self.inner
            .upgrade()
            .map_or(0, |inner| inner.list.get_untracked().len())
    }

    fn row(&self, index: usize) -> Option<Screen> {
        self.inner
            .upgrade()
            .and_then(|inner| inner.list.get_untracked().get(index).cloned())
    }

    fn row_key(&self, index: usize) -> Option<ModelKey> {
        self.row(index).map(|s| ModelKey::from(s.global_name()))
    }

    fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
        let Some(inner) = self.inner.upgrade() else {
            return Subscription::empty();
        };
        let id = inner.next_observer.get() + 1;
        inner.next_observer.set(id);
        inner.observers.borrow_mut().push((id, observer));
        let weak = self.inner.clone();
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.observers.borrow_mut().retain(|(i, _)| *i != id);
            }
        })
    }
}

/// One object per screen, created when a screen appears and disposed when
/// it goes (Quickshell's `Variants { model: Quickshell.screens }`).
pub fn per_screen<T: Dispose + Clone + PartialEq + 'static>(
    app: &App,
    create: impl Fn(&Screen) -> T + 'static,
) -> Instantiator<T, Screen> {
    Instantiator::new(Some(app.screens().model()), move |delegate| {
        create(&delegate.data.get_untracked())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_scales_round_to_120ths() {
        // 2560 px over 1707 logical px is 1.49971: 179.96/120 → 180/120.
        assert_eq!(fractional_scale(2560, 1707), 1.5);
        // 1920 / 1280 exactly.
        assert_eq!(fractional_scale(1920, 1280), 1.5);
        // 3840 / 2954 = 1.29993 → 155.99/120 → 156/120 = 1.3.
        assert_eq!(fractional_scale(3840, 2954), 156.0 / 120.0);
        assert_eq!(fractional_scale(1280, 1280), 1.0);
    }

    #[test]
    fn transforms_swap_axes_for_quarter_turns() {
        let data = ScreenData {
            mode_size: (1920, 1080),
            transform: OutputTransform::from_protocol(1),
            integer_scale: 2,
            ..ScreenData::default()
        };
        assert_eq!(data.transformed_mode(), (1080, 1920));
        // Without xdg-output: the transformed mode over the integer scale.
        assert_eq!(data.logical_geometry(), Rect::new(0.0, 0.0, 540.0, 960.0));
        assert_eq!(data.scale(), 2.0);
        let flipped = ScreenData {
            transform: OutputTransform::from_protocol(6),
            ..data.clone()
        };
        assert_eq!(flipped.transformed_mode(), (1920, 1080));
    }

    #[test]
    fn names_prefer_wl_output() {
        let mut data = ScreenData {
            xdg_name: Some("XDG-1".into()),
            xdg_description: Some("from xdg".into()),
            ..ScreenData::default()
        };
        assert_eq!(data.name(), "XDG-1");
        data.wl_name = Some("DP-3".into());
        data.wl_description = Some("from wl".into());
        assert_eq!(data.name(), "DP-3");
        assert_eq!(data.description(), "from wl");
    }
}
