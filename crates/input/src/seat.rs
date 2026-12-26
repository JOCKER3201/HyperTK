//! HyperTK, no upstream counterpart: the seat.
//!
//! The seat binds `wl_seat` and the input protocols, collects the events of
//! one protocol frame (`wl_pointer.frame`, `wl_touch.frame`, the tablet
//! tool's `frame`) and turns them into [`InputEvent`]s:
//!
//! - pointer: `HoverEnter`/`HoverExit` for enter and leave (a leave with
//!   buttons held first cancels the press), `Move` or `HoverMove` for
//!   motion, `Down`/`ButtonPress`/`ButtonRelease`/`Up` for buttons, and one
//!   `Scroll` per frame with pixels and 120ths kept apart. The class is
//!   `TouchPad` while the current axis sequence has a finger or continuous
//!   source (until `axis_stop` or another source), `Mouse` otherwise.
//! - touch: `Down`/`PointerDown`, one `Move` per run of motions,
//!   `PointerUp`/`Up`, `Cancel`; the pointers of an event are the touches
//!   on the same surface.
//! - tablet tools: proximity as hover, tip as `Down`/`Up`, axes on the
//!   pointer coordinates, barrel buttons as button actions.
//! - keyboard: keys with evdev codes, modifier masks, keysyms and text
//!   (the compositor's keymap compiled by HyperWM's libxkbcommon port,
//!   compose sequences from the locale's compose table; docs/API.md
//!   section 10.2), key repeat on a timer of the loop for the keys the
//!   keymap marks as repeating.
//! - pointer gestures: delivered as they arrive.
//!
//! Events are queued and handed to the handler outside every internal
//! borrow, so the handler may call back into the seat.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::geom::Point;
use hypertk_core::{EventLoop, Timer};
use hypertk_protocols::GlobalList;
use hypertk_protocols::cursor_shape_v1::{
    CcWpCursorShapeDeviceV1, CcWpCursorShapeManagerV1, WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
    WpCursorShapeDeviceV1Shape,
};
use hypertk_protocols::pointer_gestures_unstable_v1::{
    CcZwpPointerGestureHoldV1, CcZwpPointerGesturePinchV1, CcZwpPointerGestureSwipeV1,
    CcZwpPointerGesturesV1, ZWP_POINTER_GESTURES_V1_INTERFACE,
};
use hypertk_protocols::tablet_v2::{
    CcZwpTabletManagerV2, CcZwpTabletPadV2, CcZwpTabletSeatV2, CcZwpTabletToolV2, CcZwpTabletV2,
    ZWP_TABLET_MANAGER_V2_INTERFACE, ZwpTabletToolV2ButtonState, ZwpTabletToolV2Type,
};
use hypertk_protocols::wayland::{
    CcWlKeyboard, CcWlPointer, CcWlSeat, CcWlTouch, WL_SEAT_INTERFACE, WlKeyboardKeyState,
    WlKeyboardKeymapFormat, WlPointerAxis, WlPointerAxisRelativeDirection, WlPointerAxisSource,
    WlPointerButtonState, WlSeatCapability,
};
use hypertk_wayland_client::{Connection, Fixed, Proxy, Sp};

use crate::events::{
    Button, Buttons, DeviceClass, GestureEvent, InputEvent, KeyEvent, KeyState, Modifiers,
    MotionAction, MotionEvent, PointerCoords, Scroll, ScrollSource,
};
use crate::keys::{KeyText, KeyboardText, locale_from_env};

/// A cursor shape (`wp_cursor_shape_device_v1.shape`; the discriminants are
/// the protocol's values).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u32)]
pub enum CursorShape {
    /// `default`.
    Default = 1,
    /// `context-menu`.
    ContextMenu = 2,
    /// `help`.
    Help = 3,
    /// `pointer`.
    Pointer = 4,
    /// `progress`.
    Progress = 5,
    /// `wait`.
    Wait = 6,
    /// `cell`.
    Cell = 7,
    /// `crosshair`.
    Crosshair = 8,
    /// `text`.
    Text = 9,
    /// `vertical-text`.
    VerticalText = 10,
    /// `alias`.
    Alias = 11,
    /// `copy`.
    Copy = 12,
    /// `move`.
    Move = 13,
    /// `no-drop`.
    NoDrop = 14,
    /// `not-allowed`.
    NotAllowed = 15,
    /// `grab`.
    Grab = 16,
    /// `grabbing`.
    Grabbing = 17,
    /// `e-resize`.
    EResize = 18,
    /// `n-resize`.
    NResize = 19,
    /// `ne-resize`.
    NeResize = 20,
    /// `nw-resize`.
    NwResize = 21,
    /// `s-resize`.
    SResize = 22,
    /// `se-resize`.
    SeResize = 23,
    /// `sw-resize`.
    SwResize = 24,
    /// `w-resize`.
    WResize = 25,
    /// `ew-resize`.
    EwResize = 26,
    /// `ns-resize`.
    NsResize = 27,
    /// `nesw-resize`.
    NeswResize = 28,
    /// `nwse-resize`.
    NwseResize = 29,
    /// `col-resize`.
    ColResize = 30,
    /// `row-resize`.
    RowResize = 31,
    /// `all-scroll`.
    AllScroll = 32,
    /// `zoom-in`.
    ZoomIn = 33,
    /// `zoom-out`.
    ZoomOut = 34,
    /// `dnd-ask` (version 2).
    DndAsk = 35,
    /// `all-resize` (version 2).
    AllResize = 36,
}

impl CursorShape {
    /// The CSS / Xcursor name (`default`, `pointer`, `ew-resize`).
    pub fn name(self) -> &'static str {
        CURSOR_NAMES[self as usize - 1].1
    }

    /// The shape of a CSS name.
    pub fn from_name(name: &str) -> Option<CursorShape> {
        CURSOR_NAMES
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(shape, _)| *shape)
    }
}

/// The shapes in protocol order with their CSS names.
const CURSOR_NAMES: [(CursorShape, &str); 36] = [
    (CursorShape::Default, "default"),
    (CursorShape::ContextMenu, "context-menu"),
    (CursorShape::Help, "help"),
    (CursorShape::Pointer, "pointer"),
    (CursorShape::Progress, "progress"),
    (CursorShape::Wait, "wait"),
    (CursorShape::Cell, "cell"),
    (CursorShape::Crosshair, "crosshair"),
    (CursorShape::Text, "text"),
    (CursorShape::VerticalText, "vertical-text"),
    (CursorShape::Alias, "alias"),
    (CursorShape::Copy, "copy"),
    (CursorShape::Move, "move"),
    (CursorShape::NoDrop, "no-drop"),
    (CursorShape::NotAllowed, "not-allowed"),
    (CursorShape::Grab, "grab"),
    (CursorShape::Grabbing, "grabbing"),
    (CursorShape::EResize, "e-resize"),
    (CursorShape::NResize, "n-resize"),
    (CursorShape::NeResize, "ne-resize"),
    (CursorShape::NwResize, "nw-resize"),
    (CursorShape::SResize, "s-resize"),
    (CursorShape::SeResize, "se-resize"),
    (CursorShape::SwResize, "sw-resize"),
    (CursorShape::WResize, "w-resize"),
    (CursorShape::EwResize, "ew-resize"),
    (CursorShape::NsResize, "ns-resize"),
    (CursorShape::NeswResize, "nesw-resize"),
    (CursorShape::NwseResize, "nwse-resize"),
    (CursorShape::ColResize, "col-resize"),
    (CursorShape::RowResize, "row-resize"),
    (CursorShape::AllScroll, "all-scroll"),
    (CursorShape::ZoomIn, "zoom-in"),
    (CursorShape::ZoomOut, "zoom-out"),
    (CursorShape::DndAsk, "dnd-ask"),
    (CursorShape::AllResize, "all-resize"),
];

/// Which devices the seat has.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct SeatCapabilities {
    /// `wl_pointer`.
    pub pointer: bool,
    /// `wl_keyboard`.
    pub keyboard: bool,
    /// `wl_touch`.
    pub touch: bool,
    /// At least one tablet tool.
    pub tablet: bool,
}

/// Key repeat (`wl_keyboard.repeat_info`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RepeatInfo {
    /// Repeats per second; 0 disables repeat.
    pub rate: u32,
    /// Delay before the first repeat.
    pub delay: Duration,
}

/// Evdev codes of modifier keys, which do not repeat (KEY_LEFTCTRL,
/// KEY_LEFTSHIFT, KEY_RIGHTSHIFT, KEY_LEFTALT, KEY_RIGHTCTRL, KEY_RIGHTALT,
/// KEY_LEFTMETA, KEY_RIGHTMETA).
const NON_REPEATING_KEYS: [u32; 8] = [29, 42, 54, 56, 97, 100, 125, 126];

/// Repeat settings until the compositor sends `repeat_info`.
const DEFAULT_REPEAT: RepeatInfo = RepeatInfo {
    rate: 25,
    delay: Duration::from_millis(600),
};

/// The full scale of tablet pressure and distance (`zwp_tablet_tool_v2`).
const TABLET_AXIS_MAX: f32 = 65535.0;

fn fixed(value: Fixed) -> f32 {
    value.to_f64() as f32
}

fn millis(time: u32) -> Duration {
    Duration::from_millis(u64::from(time))
}

/// The cursor the client asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CursorRequest {
    Shape(CursorShape),
    Hidden,
}

/// The events of one `wl_pointer.frame`.
#[derive(Default)]
struct PointerFrame {
    leave: Option<Proxy>,
    enter: Option<(Proxy, Point, u32)>,
    motion: Option<(Duration, Point)>,
    /// (time, serial, code, pressed)
    buttons: Vec<(Duration, u32, u32, bool)>,
    axis_time: Option<Duration>,
    axis_delta: [f32; 2],
    axis_value120: [i32; 2],
    axis_discrete: [i32; 2],
    axis_any: bool,
    axis_source: Option<ScrollSource>,
    axis_stop: bool,
    inverted: bool,
}

/// The swipe, pinch and hold gesture objects of a pointer.
type GestureObjects = (
    Option<Sp<CcZwpPointerGestureSwipeV1>>,
    Option<Sp<CcZwpPointerGesturePinchV1>>,
    Option<Sp<CcZwpPointerGestureHoldV1>>,
);

struct PointerState {
    pointer: Sp<CcWlPointer>,
    shape_device: Option<Sp<CcWpCursorShapeDeviceV1>>,
    /// The gesture objects, kept alive for their events.
    _gestures: GestureObjects,
    focus: Option<Proxy>,
    enter_serial: u32,
    position: Point,
    buttons: Buttons,
    /// Held evdev codes.
    held: Vec<u32>,
    down_time: Duration,
    time: Duration,
    /// The source of the current axis sequence.
    sequence_source: Option<ScrollSource>,
    gesture_surface: Option<Proxy>,
    frame: PointerFrame,
}

struct KeyboardState {
    /// Kept alive for its events.
    _keyboard: Sp<CcWlKeyboard>,
    keymap: Option<(OwnedFd, u32)>,
    focus: Option<Proxy>,
}

/// The largest keymap read from `wl_keyboard.keymap` (16 MiB; real ones
/// are under 100 KiB).
const MAX_KEYMAP_SIZE: u32 = 16 << 20;

/// The key that repeats.
struct RepeatKey {
    keycode: u32,
    /// The press's keysym, text and compose flag, which every repeat
    /// carries.
    text: KeyText,
    surface: Proxy,
    serial: u32,
    /// The time of the next repeat on the compositor's clock.
    next: Duration,
    interval: Duration,
}

#[derive(Clone)]
struct TouchPoint {
    /// The pointer id of the events: the smallest id no other point of
    /// the gesture has (Android's InputReader assigns ids the same way), so
    /// dispatch's 64-bit pointer-id sets never alias.
    id: i32,
    /// The compositor's touch id (any `i32`).
    wl_id: i32,
    surface: Proxy,
    position: Point,
    size: f32,
    orientation: f32,
}

enum TouchChange {
    Down {
        id: i32,
        time: Duration,
        serial: u32,
        surface: Proxy,
        position: Point,
    },
    Up {
        id: i32,
        time: Duration,
        serial: u32,
    },
    Motion {
        id: i32,
        time: Duration,
        position: Point,
    },
    Shape {
        id: i32,
        major: f32,
    },
    Orientation {
        id: i32,
        degrees: f32,
    },
}

struct TouchState {
    /// Kept alive for its events.
    _touch: Sp<CcWlTouch>,
    points: Vec<TouchPoint>,
    frame: Vec<TouchChange>,
    down_time: Duration,
    time: Duration,
    serial: u32,
}

/// What happened to a tablet tool in the current frame.
#[derive(Default)]
struct ToolFrame {
    proximity_in: Option<(Proxy, u32)>,
    proximity_out: bool,
    down: Option<u32>,
    up: bool,
    moved: bool,
    /// (serial, code, pressed)
    buttons: Vec<(u32, u32, bool)>,
}

struct ToolState {
    tool: Sp<CcZwpTabletToolV2>,
    class: DeviceClass,
    shape_device: Option<Sp<CcWpCursorShapeDeviceV1>>,
    focus: Option<Proxy>,
    proximity_serial: u32,
    down: bool,
    coords: PointerCoords,
    buttons: Buttons,
    down_time: Duration,
    frame: ToolFrame,
}

#[derive(Default)]
struct State {
    name: Option<String>,
    capabilities: SeatCapabilities,
    modifiers: Modifiers,
    last_serial: u32,
    repeat: Option<RepeatInfo>,
    pointer: Option<PointerState>,
    keyboard: Option<KeyboardState>,
    touch: Option<TouchState>,
    tablet_seat: Option<Sp<CcZwpTabletSeatV2>>,
    tablets: Vec<Sp<CcZwpTabletV2>>,
    pads: Vec<Sp<CcZwpTabletPadV2>>,
    tools: Vec<ToolState>,
    cursor: Option<CursorRequest>,
    repeat_key: Option<RepeatKey>,
    /// The last press (for compositor-side repeats, `wl_keyboard` v10).
    last_press: Option<(u32, KeyText)>,
}

type Handler = Rc<RefCell<Box<dyn FnMut(InputEvent)>>>;

struct SeatInner {
    event_loop: EventLoop,
    seat: Option<Sp<CcWlSeat>>,
    gestures: Option<Sp<CcZwpPointerGesturesV1>>,
    cursor_shape: Option<Sp<CcWpCursorShapeManagerV1>>,
    tablet_manager: Option<Sp<CcZwpTabletManagerV2>>,
    state: RefCell<State>,
    handler: RefCell<Option<Handler>>,
    queue: RefCell<VecDeque<InputEvent>>,
    delivering: Cell<bool>,
    repeat_timer: OnceCell<Option<Timer>>,
    /// Keymap, xkb state and compose.
    keyboard_text: RefCell<KeyboardText>,
}

/// The seat's last input serial, read when needed (the clipboard's
/// `set_selection`).
#[derive(Clone)]
pub(crate) struct SerialSource(Weak<SeatInner>);

impl SerialSource {
    /// [`Seat::last_serial`] (0 once the seat is gone).
    pub(crate) fn get(&self) -> u32 {
        self.0
            .upgrade()
            .map_or(0, |inner| inner.state.borrow().last_serial)
    }
}

/// The seat: binds the first `wl_seat` (v9), its pointer, keyboard and
/// touch as they appear, `zwp_tablet_manager_v2`, `zwp_pointer_gestures_v1`
/// (v3) and `wp_cursor_shape_manager_v1`, and delivers [`InputEvent`]s.
pub struct Seat {
    inner: Rc<SeatInner>,
}

impl Seat {
    /// Binds the globals; key repeat runs on a timer of `event_loop`.
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        event_loop: &EventLoop,
    ) -> io::Result<Seat> {
        if let Some(error) = conn.get_error() {
            return Err(error);
        }
        let seat = match globals.bind(&WL_SEAT_INTERFACE, 5..=9) {
            Ok(proxy) => Some(CcWlSeat::new(proxy)),
            Err(e) => {
                log::info!("no usable wl_seat: {e}");
                None
            }
        };
        let gestures = globals
            .bind(&ZWP_POINTER_GESTURES_V1_INTERFACE, 1..=3)
            .ok()
            .map(CcZwpPointerGesturesV1::new);
        let cursor_shape = globals
            .bind(&WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE, 1..=2)
            .ok()
            .map(CcWpCursorShapeManagerV1::new);
        let tablet_manager = globals
            .bind(&ZWP_TABLET_MANAGER_V2_INTERFACE, 1..=2)
            .ok()
            .map(CcZwpTabletManagerV2::new);
        let inner = Rc::new(SeatInner {
            event_loop: event_loop.clone(),
            seat,
            gestures,
            cursor_shape,
            tablet_manager,
            state: RefCell::new(State::default()),
            handler: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            delivering: Cell::new(false),
            repeat_timer: OnceCell::new(),
            keyboard_text: RefCell::new(KeyboardText::new(locale_from_env(|name| {
                std::env::var(name).ok()
            }))),
        });
        SeatInner::setup(&inner);
        Ok(Seat { inner })
    }

    /// Where events go (replaces the previous handler). Events of one
    /// `wl_pointer.frame` / `wl_touch.frame` / tablet `frame` are delivered
    /// together after the frame event.
    pub fn set_handler(&self, handler: impl FnMut(InputEvent) + 'static) {
        *self.inner.handler.borrow_mut() = Some(Rc::new(RefCell::new(Box::new(handler))));
    }

    /// The seat's name.
    pub fn name(&self) -> Option<String> {
        self.inner.state.borrow().name.clone()
    }

    /// The devices it has.
    pub fn capabilities(&self) -> SeatCapabilities {
        self.inner.state.borrow().capabilities
    }

    /// The keyboard's repeat settings.
    pub fn repeat_info(&self) -> RepeatInfo {
        self.inner.state.borrow().repeat.unwrap_or(DEFAULT_REPEAT)
    }

    /// Sets the pointer's cursor (and that of the tablet tool in
    /// proximity) with the last enter serial; does nothing without
    /// `wp_cursor_shape_manager_v1` (Xcursor themes come in batch 2).
    pub fn set_cursor(&self, shape: CursorShape) {
        self.inner.state.borrow_mut().cursor = Some(CursorRequest::Shape(shape));
        self.inner.apply_cursor(true, true);
    }

    /// Hides the pointer's cursor (`wl_pointer.set_cursor` with no surface).
    pub fn hide_cursor(&self) {
        self.inner.state.borrow_mut().cursor = Some(CursorRequest::Hidden);
        self.inner.apply_cursor(true, true);
    }

    /// The serial of the last button, key or touch down (for popups and
    /// activation tokens).
    pub fn last_serial(&self) -> u32 {
        self.inner.state.borrow().last_serial
    }

    /// The bound `wl_seat` (for `xdg_popup.grab`, activation tokens and the
    /// clipboard's devices); `None` without a usable seat.
    pub fn wl_seat(&self) -> Option<Sp<CcWlSeat>> {
        self.inner.seat.clone()
    }

    /// The name of the keyboard's active layout
    /// (`xkb_keymap_layout_get_name` of the effective layout), once a
    /// keymap was compiled.
    pub fn keyboard_layout(&self) -> Option<String> {
        self.inner.keyboard_text.borrow().layout_name()
    }

    /// The locale the compose table was loaded for (the first non-empty of
    /// `LC_ALL`, `LC_CTYPE`, `LANG`, read once in [`Seat::new`], else `"C"`);
    /// `None` when no compose table could be loaded (keys then never
    /// compose) and before it was loaded (lazily, at the first key press
    /// after a keymap was compiled).
    pub fn compose_locale(&self) -> Option<String> {
        self.inner.keyboard_text.borrow().compose_locale()
    }

    /// A handle reading [`Seat::last_serial`] later.
    pub(crate) fn serial_source(&self) -> SerialSource {
        SerialSource(Rc::downgrade(&self.inner))
    }

    /// The keymap the compositor sent (`wl_keyboard.keymap`): a duplicate of
    /// its fd and its size, kept unparsed for HyperWM's xkb port.
    pub fn keymap(&self) -> Option<(OwnedFd, u32)> {
        let state = self.inner.state.borrow();
        let (fd, size) = state.keyboard.as_ref()?.keymap.as_ref()?;
        fd.try_clone().ok().map(|fd| (fd, *size))
    }
}

impl SeatInner {
    fn setup(this: &Rc<SeatInner>) {
        let Some(seat) = &this.seat else {
            return;
        };
        let weak = Rc::downgrade(this);
        seat.set_name(move |_, name| {
            if let Some(inner) = weak.upgrade() {
                inner.state.borrow_mut().name = Some(name.to_owned());
            }
        });
        let weak = Rc::downgrade(this);
        seat.set_capabilities(move |_, caps| {
            if let Some(inner) = weak.upgrade() {
                SeatInner::on_capabilities(&inner, caps);
            }
        });
        if let Some(manager) = &this.tablet_manager
            && let Some(proxy) = manager.send_get_tablet_seat(seat)
        {
            let tablet_seat = CcZwpTabletSeatV2::new(proxy);
            let weak = Rc::downgrade(this);
            tablet_seat.set_tablet_added(move |_, proxy| {
                if let Some(inner) = weak.upgrade() {
                    let tablet = CcZwpTabletV2::new(proxy.clone());
                    let weak = Rc::downgrade(&inner);
                    let id = proxy.clone();
                    tablet.set_removed(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner
                                .state
                                .borrow_mut()
                                .tablets
                                .retain(|t| t.proxy().as_ref() != Some(&id));
                        }
                    });
                    inner.state.borrow_mut().tablets.push(tablet);
                }
            });
            let weak = Rc::downgrade(this);
            tablet_seat.set_pad_added(move |_, proxy| {
                if let Some(inner) = weak.upgrade() {
                    let pad = CcZwpTabletPadV2::new(proxy.clone());
                    let weak = Rc::downgrade(&inner);
                    let id = proxy.clone();
                    pad.set_removed(move |_| {
                        if let Some(inner) = weak.upgrade() {
                            inner
                                .state
                                .borrow_mut()
                                .pads
                                .retain(|p| p.proxy().as_ref() != Some(&id));
                        }
                    });
                    inner.state.borrow_mut().pads.push(pad);
                }
            });
            let weak = Rc::downgrade(this);
            tablet_seat.set_tool_added(move |_, proxy| {
                if let Some(inner) = weak.upgrade() {
                    SeatInner::add_tool(&inner, proxy.clone());
                }
            });
            this.state.borrow_mut().tablet_seat = Some(tablet_seat);
        }
    }

    // ------------------------------------------------------------------
    // Delivery
    // ------------------------------------------------------------------

    fn push(&self, events: impl IntoIterator<Item = InputEvent>) {
        self.queue.borrow_mut().extend(events);
        self.deliver();
    }

    /// Hands queued events to the handler, outside every borrow. A nested
    /// call (the handler dispatched the connection) leaves the draining to
    /// the outer one.
    fn deliver(&self) {
        if self.delivering.replace(true) {
            return;
        }
        loop {
            let Some(event) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            let handler = self.handler.borrow().clone();
            if let Some(handler) = handler
                && let Ok(mut f) = handler.try_borrow_mut()
            {
                f(event);
            }
        }
        self.delivering.set(false);
    }

    // ------------------------------------------------------------------
    // Capabilities
    // ------------------------------------------------------------------

    fn on_capabilities(this: &Rc<SeatInner>, caps: WlSeatCapability) {
        let Some(seat) = &this.seat else {
            return;
        };
        let has_pointer = caps.contains(WlSeatCapability::POINTER);
        let has_keyboard = caps.contains(WlSeatCapability::KEYBOARD);
        let has_touch = caps.contains(WlSeatCapability::TOUCH);

        // Devices that went away are released outside the borrow (their
        // destructors send requests).
        let mut released_pointer = None;
        let mut released_keyboard = None;
        let mut released_touch = None;
        let mut stop_repeat = false;
        {
            let mut state = this.state.borrow_mut();
            state.capabilities.pointer = has_pointer;
            state.capabilities.keyboard = has_keyboard;
            state.capabilities.touch = has_touch;
            if !has_pointer {
                released_pointer = state.pointer.take();
            }
            if !has_keyboard {
                released_keyboard = state.keyboard.take();
                stop_repeat = state.repeat_key.take().is_some();
            }
            if !has_touch {
                released_touch = state.touch.take();
            }
        }
        drop((released_pointer, released_keyboard, released_touch));
        if stop_repeat {
            this.stop_repeat_timer();
        }

        if has_pointer
            && this.state.borrow().pointer.is_none()
            && let Some(proxy) = seat.send_get_pointer()
        {
            let pointer = SeatInner::make_pointer(this, proxy);
            this.state.borrow_mut().pointer = Some(pointer);
        }
        if has_keyboard
            && this.state.borrow().keyboard.is_none()
            && let Some(proxy) = seat.send_get_keyboard()
        {
            let keyboard = SeatInner::make_keyboard(this, proxy);
            this.state.borrow_mut().keyboard = Some(keyboard);
        }
        if has_touch
            && this.state.borrow().touch.is_none()
            && let Some(proxy) = seat.send_get_touch()
        {
            let touch = SeatInner::make_touch(this, proxy);
            this.state.borrow_mut().touch = Some(touch);
        }
    }

    // ------------------------------------------------------------------
    // Pointer
    // ------------------------------------------------------------------

    fn with_pointer(this: &Weak<SeatInner>, f: impl FnOnce(&mut PointerState)) {
        if let Some(inner) = this.upgrade()
            && let Some(pointer) = inner.state.borrow_mut().pointer.as_mut()
        {
            f(pointer);
        }
    }

    fn make_pointer(this: &Rc<SeatInner>, proxy: Proxy) -> PointerState {
        let pointer = CcWlPointer::new(proxy);
        let version = pointer.version();
        let weak = Rc::downgrade(this);
        pointer.set_enter(move |_, serial, surface, x, y| {
            if let Some(surface) = surface {
                let surface = surface.clone();
                SeatInner::with_pointer(&weak, |p| {
                    p.frame.enter = Some((surface, Point::new(fixed(x), fixed(y)), serial));
                });
            }
        });
        let weak = Rc::downgrade(this);
        pointer.set_leave(move |_, _serial, surface| {
            let surface = surface.cloned();
            SeatInner::with_pointer(&weak, |p| {
                p.frame.leave = surface.or_else(|| p.focus.clone());
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_motion(move |_, time, x, y| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.motion = Some((millis(time), Point::new(fixed(x), fixed(y))));
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_button(move |_, serial, time, button, state| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.buttons.push((
                    millis(time),
                    serial,
                    button,
                    state == WlPointerButtonState::PRESSED,
                ));
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis(move |_, time, axis, value| {
            SeatInner::with_pointer(&weak, |p| {
                let index = axis_index(axis);
                p.frame.axis_time = Some(millis(time));
                p.frame.axis_delta[index] += fixed(value);
                p.frame.axis_any = true;
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis_source(move |_, source| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.axis_source = Some(match source {
                    WlPointerAxisSource::FINGER => ScrollSource::Finger,
                    WlPointerAxisSource::CONTINUOUS => ScrollSource::Continuous,
                    WlPointerAxisSource::WHEEL_TILT => ScrollSource::WheelTilt,
                    _ => ScrollSource::Wheel,
                });
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis_stop(move |_, time, _axis| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.axis_time = Some(millis(time));
                p.frame.axis_stop = true;
                p.frame.axis_any = true;
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis_discrete(move |_, axis, discrete| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.axis_discrete[axis_index(axis)] += discrete;
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis_value120(move |_, axis, value120| {
            SeatInner::with_pointer(&weak, |p| {
                p.frame.axis_value120[axis_index(axis)] += value120;
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_axis_relative_direction(move |_, _axis, direction| {
            SeatInner::with_pointer(&weak, |p| {
                if direction == WlPointerAxisRelativeDirection::INVERTED {
                    p.frame.inverted = true;
                }
            });
        });
        let weak = Rc::downgrade(this);
        pointer.set_frame(move |_| {
            if let Some(inner) = weak.upgrade() {
                SeatInner::pointer_frame(&inner, version);
            }
        });

        let gestures = match &this.gestures {
            Some(gestures) => SeatInner::make_gestures(this, gestures, &pointer),
            None => (None, None, None),
        };
        PointerState {
            pointer,
            shape_device: None,
            _gestures: gestures,
            focus: None,
            enter_serial: 0,
            position: Point::ZERO,
            buttons: Buttons::default(),
            held: Vec::new(),
            down_time: Duration::ZERO,
            time: Duration::ZERO,
            sequence_source: None,
            gesture_surface: None,
            frame: PointerFrame::default(),
        }
    }

    /// Turns the collected pointer frame into events.
    fn pointer_frame(this: &Rc<SeatInner>, version: u32) {
        let mut events = Vec::new();
        let mut entered = false;
        {
            let mut state = this.state.borrow_mut();
            let modifiers = state.modifiers;
            let mut last_serial = None;
            let Some(p) = state.pointer.as_mut() else {
                return;
            };
            let frame = std::mem::take(&mut p.frame);

            // The device class of this frame.
            if let Some(source) = frame.axis_source {
                p.sequence_source = Some(source);
            }
            let device = match p.sequence_source {
                Some(ScrollSource::Finger | ScrollSource::Continuous) => DeviceClass::TouchPad,
                _ => DeviceClass::Mouse,
            };

            let base = |p: &PointerState,
                        action: MotionAction,
                        time: Duration,
                        surface: Proxy,
                        serial: u32| MotionEvent {
                action,
                action_index: 0,
                device,
                time,
                down_time: if p.held.is_empty() && action != MotionAction::Up {
                    time
                } else {
                    p.down_time
                },
                pointers: vec![PointerCoords {
                    id: 0,
                    position: p.position,
                    pressure: 1.0,
                    ..PointerCoords::default()
                }],
                buttons: p.buttons,
                action_button: None,
                modifiers,
                surface,
                scroll: None,
                serial,
            };

            if let Some(left) = frame.leave {
                if !p.held.is_empty() {
                    let mut cancel = base(p, MotionAction::Cancel, p.time, left.clone(), 0);
                    cancel.buttons = Buttons::default();
                    events.push(cancel);
                    p.held.clear();
                    p.buttons = Buttons::default();
                }
                events.push(base(p, MotionAction::HoverExit, p.time, left.clone(), 0));
                if p.focus.as_ref() == Some(&left) {
                    p.focus = None;
                }
            }
            if let Some((surface, position, serial)) = frame.enter {
                p.focus = Some(surface.clone());
                p.position = position;
                p.enter_serial = serial;
                entered = true;
                events.push(base(p, MotionAction::HoverEnter, p.time, surface, serial));
            }
            if let Some((time, position)) = frame.motion {
                p.position = position;
                p.time = time;
                if let Some(surface) = p.focus.clone() {
                    let action = if p.held.is_empty() {
                        MotionAction::HoverMove
                    } else {
                        MotionAction::Move
                    };
                    events.push(base(p, action, time, surface, 0));
                }
            }
            for (time, serial, code, pressed) in frame.buttons {
                p.time = time;
                let button = Button::from_evdev(code);
                let action = if pressed {
                    let first = p.held.is_empty();
                    if !p.held.contains(&code) {
                        p.held.push(code);
                    }
                    p.buttons = p.buttons.with(button);
                    last_serial = Some(serial);
                    if first {
                        p.down_time = time;
                        MotionAction::Down
                    } else {
                        MotionAction::ButtonPress
                    }
                } else {
                    if !p.held.contains(&code) {
                        continue;
                    }
                    p.held.retain(|&c| c != code);
                    p.buttons = p.buttons.without(button);
                    if p.held.is_empty() {
                        MotionAction::Up
                    } else {
                        MotionAction::ButtonRelease
                    }
                };
                if let Some(surface) = p.focus.clone() {
                    let mut event = base(p, action, time, surface, serial);
                    event.action_button = Some(button);
                    events.push(event);
                }
            }
            if frame.axis_any {
                let time = frame.axis_time.unwrap_or(p.time);
                p.time = time;
                let value120 = if version >= 8 {
                    frame.axis_value120
                } else {
                    [frame.axis_discrete[0] * 120, frame.axis_discrete[1] * 120]
                };
                let source =
                    frame
                        .axis_source
                        .or(p.sequence_source)
                        .unwrap_or(if value120 != [0, 0] {
                            ScrollSource::Wheel
                        } else {
                            ScrollSource::Continuous
                        });
                let value120 = match source {
                    ScrollSource::Finger | ScrollSource::Continuous => (0, 0),
                    _ => (value120[0], value120[1]),
                };
                if let Some(surface) = p.focus.clone() {
                    let mut event = base(p, MotionAction::Scroll, time, surface, 0);
                    event.scroll = Some(Scroll {
                        source,
                        delta: Point::new(frame.axis_delta[0], frame.axis_delta[1]),
                        value120,
                        stop: frame.axis_stop,
                        inverted: frame.inverted,
                    });
                    events.push(event);
                }
                if frame.axis_stop {
                    p.sequence_source = None;
                }
            }
            if let Some(serial) = last_serial {
                state.last_serial = serial;
            }
        }
        if entered {
            this.apply_cursor(true, false);
        }
        this.push(events.into_iter().map(InputEvent::Motion));
    }

    fn make_gestures(
        this: &Rc<SeatInner>,
        gestures: &Sp<CcZwpPointerGesturesV1>,
        pointer: &Sp<CcWlPointer>,
    ) -> GestureObjects {
        let swipe = gestures
            .send_get_swipe_gesture(pointer)
            .map(CcZwpPointerGestureSwipeV1::new);
        if let Some(swipe) = &swipe {
            let weak = Rc::downgrade(this);
            swipe.set_begin(move |_, _serial, time, surface, fingers| {
                if let Some(inner) = weak.upgrade() {
                    inner.gesture_begin(surface, time, GestureEvent::SwipeBegin { fingers });
                }
            });
            let weak = Rc::downgrade(this);
            swipe.set_update(move |_, time, dx, dy| {
                if let Some(inner) = weak.upgrade() {
                    let delta = Point::new(fixed(dx), fixed(dy));
                    inner.gesture(time, GestureEvent::SwipeUpdate { delta }, false);
                }
            });
            let weak = Rc::downgrade(this);
            swipe.set_end(move |_, _serial, time, cancelled| {
                if let Some(inner) = weak.upgrade() {
                    let cancelled = cancelled != 0;
                    inner.gesture(time, GestureEvent::SwipeEnd { cancelled }, true);
                }
            });
        }
        let pinch = gestures
            .send_get_pinch_gesture(pointer)
            .map(CcZwpPointerGesturePinchV1::new);
        if let Some(pinch) = &pinch {
            let weak = Rc::downgrade(this);
            pinch.set_begin(move |_, _serial, time, surface, fingers| {
                if let Some(inner) = weak.upgrade() {
                    inner.gesture_begin(surface, time, GestureEvent::PinchBegin { fingers });
                }
            });
            let weak = Rc::downgrade(this);
            pinch.set_update(move |_, time, dx, dy, scale, rotation| {
                if let Some(inner) = weak.upgrade() {
                    let gesture = GestureEvent::PinchUpdate {
                        delta: Point::new(fixed(dx), fixed(dy)),
                        scale: fixed(scale),
                        rotation: fixed(rotation),
                    };
                    inner.gesture(time, gesture, false);
                }
            });
            let weak = Rc::downgrade(this);
            pinch.set_end(move |_, _serial, time, cancelled| {
                if let Some(inner) = weak.upgrade() {
                    let cancelled = cancelled != 0;
                    inner.gesture(time, GestureEvent::PinchEnd { cancelled }, true);
                }
            });
        }
        let hold = if gestures.version() >= 3 {
            gestures
                .send_get_hold_gesture(pointer)
                .map(CcZwpPointerGestureHoldV1::new)
        } else {
            None
        };
        if let Some(hold) = &hold {
            let weak = Rc::downgrade(this);
            hold.set_begin(move |_, _serial, time, surface, fingers| {
                if let Some(inner) = weak.upgrade() {
                    inner.gesture_begin(surface, time, GestureEvent::HoldBegin { fingers });
                }
            });
            let weak = Rc::downgrade(this);
            hold.set_end(move |_, _serial, time, cancelled| {
                if let Some(inner) = weak.upgrade() {
                    let cancelled = cancelled != 0;
                    inner.gesture(time, GestureEvent::HoldEnd { cancelled }, true);
                }
            });
        }
        (swipe, pinch, hold)
    }

    fn gesture_begin(&self, surface: Option<&Proxy>, time: u32, gesture: GestureEvent) {
        if let Some(p) = self.state.borrow_mut().pointer.as_mut() {
            p.gesture_surface = surface.cloned().or_else(|| p.focus.clone());
        }
        self.gesture(time, gesture, false);
    }

    fn gesture(&self, time: u32, gesture: GestureEvent, end: bool) {
        let surface = {
            let mut state = self.state.borrow_mut();
            let Some(p) = state.pointer.as_mut() else {
                return;
            };
            let surface = p.gesture_surface.clone();
            if end {
                p.gesture_surface = None;
            }
            surface
        };
        if let Some(surface) = surface {
            self.push([InputEvent::Gesture {
                surface,
                time: millis(time),
                gesture,
            }]);
        }
    }

    // ------------------------------------------------------------------
    // Cursor
    // ------------------------------------------------------------------

    /// Sends the requested cursor to the pointer and/or the tools in
    /// proximity.
    fn apply_cursor(&self, pointer: bool, tools: bool) {
        let mut state = self.state.borrow_mut();
        let request = state
            .cursor
            .unwrap_or(CursorRequest::Shape(CursorShape::Default));
        let manager = self.cursor_shape.as_ref();
        let shape_value = |device: &Sp<CcWpCursorShapeDeviceV1>, shape: CursorShape| {
            // Shapes of version 2 fall back to the default on version 1.
            if (shape as u32) > CursorShape::AllScroll as u32 && device.version() < 2 {
                WpCursorShapeDeviceV1Shape(CursorShape::Default as u32)
            } else {
                WpCursorShapeDeviceV1Shape(shape as u32)
            }
        };
        if pointer
            && let Some(p) = state.pointer.as_mut()
            && p.focus.is_some()
        {
            match request {
                CursorRequest::Hidden => {
                    p.pointer.send_set_cursor(p.enter_serial, None, 0, 0);
                }
                CursorRequest::Shape(shape) => {
                    if let Some(manager) = manager {
                        if p.shape_device.is_none() {
                            p.shape_device = manager
                                .send_get_pointer(&p.pointer)
                                .map(CcWpCursorShapeDeviceV1::new);
                        }
                        if let Some(device) = &p.shape_device {
                            device.send_set_shape(p.enter_serial, shape_value(device, shape));
                        }
                    }
                }
            }
        }
        if tools {
            for tool in state.tools.iter_mut().filter(|t| t.focus.is_some()) {
                match request {
                    CursorRequest::Hidden => {
                        tool.tool.send_set_cursor(tool.proximity_serial, None, 0, 0);
                    }
                    CursorRequest::Shape(shape) => {
                        if let Some(manager) = manager {
                            if tool.shape_device.is_none() {
                                tool.shape_device = manager
                                    .send_get_tablet_tool_v2(&tool.tool)
                                    .map(CcWpCursorShapeDeviceV1::new);
                            }
                            if let Some(device) = &tool.shape_device {
                                device.send_set_shape(
                                    tool.proximity_serial,
                                    shape_value(device, shape),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------

    fn make_keyboard(this: &Rc<SeatInner>, proxy: Proxy) -> KeyboardState {
        let keyboard = CcWlKeyboard::new(proxy);
        let weak = Rc::downgrade(this);
        keyboard.set_keymap(move |_, format, fd, size| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            {
                let mut text = inner.keyboard_text.borrow_mut();
                if format == WlKeyboardKeymapFormat::XKB_V1 {
                    match read_keymap(&fd, size) {
                        Ok(bytes) => {
                            text.set_keymap(&bytes);
                        }
                        Err(e) => {
                            log::warn!("cannot read the keymap: {e}");
                            text.clear_keymap();
                        }
                    }
                } else {
                    text.clear_keymap();
                }
            }
            if let Some(k) = inner.state.borrow_mut().keyboard.as_mut() {
                k.keymap = Some((fd, size));
            }
        });
        let weak = Rc::downgrade(this);
        keyboard.set_enter(move |_, serial, surface, keys| {
            let (Some(inner), Some(surface)) = (weak.upgrade(), surface) else {
                return;
            };
            if let Some(k) = inner.state.borrow_mut().keyboard.as_mut() {
                k.focus = Some(surface.clone());
            }
            let keys = keys
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_ne_bytes(*c))
                .collect();
            inner.push([InputEvent::KeyboardEnter {
                surface: surface.clone(),
                keys,
                serial,
            }]);
        });
        let weak = Rc::downgrade(this);
        keyboard.set_leave(move |_, _serial, surface| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let surface = {
                let mut state = inner.state.borrow_mut();
                state.repeat_key = None;
                state
                    .keyboard
                    .as_mut()
                    .and_then(|k| k.focus.take())
                    .or_else(|| surface.cloned())
            };
            inner.stop_repeat_timer();
            inner.keyboard_text.borrow().reset_compose();
            if let Some(surface) = surface {
                inner.push([InputEvent::KeyboardLeave { surface }]);
            }
        });
        let weak = Rc::downgrade(this);
        keyboard.set_key(move |_, serial, time, key, key_state| {
            if let Some(inner) = weak.upgrade() {
                SeatInner::on_key(&inner, serial, time, key, key_state);
            }
        });
        let weak = Rc::downgrade(this);
        keyboard.set_modifiers(move |_, _serial, depressed, latched, locked, group| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let modifiers = Modifiers {
                depressed,
                latched,
                locked,
                group,
            };
            inner.state.borrow_mut().modifiers = modifiers;
            inner
                .keyboard_text
                .borrow_mut()
                .update_mask(depressed, latched, locked, group);
            inner.push([InputEvent::Modifiers(modifiers)]);
        });
        let weak = Rc::downgrade(this);
        keyboard.set_repeat_info(move |_, rate, delay| {
            if let Some(inner) = weak.upgrade() {
                inner.state.borrow_mut().repeat = Some(RepeatInfo {
                    rate: rate.max(0) as u32,
                    delay: Duration::from_millis(delay.max(0) as u64),
                });
            }
        });
        KeyboardState {
            _keyboard: keyboard,
            keymap: None,
            focus: None,
        }
    }

    fn on_key(
        this: &Rc<SeatInner>,
        serial: u32,
        time: u32,
        key: u32,
        key_state: WlKeyboardKeyState,
    ) {
        let time = millis(time);
        let mut start_timer = None;
        let mut stop_timer = false;
        let event = {
            let mut state = this.state.borrow_mut();
            let modifiers = state.modifiers;
            let repeat = state.repeat.unwrap_or(DEFAULT_REPEAT);
            let Some(surface) = state.keyboard.as_ref().and_then(|k| k.focus.clone()) else {
                return;
            };
            let (state_out, text) = match key_state {
                WlKeyboardKeyState::PRESSED => {
                    state.last_serial = serial;
                    let (text, repeats) = {
                        let mut kt = this.keyboard_text.borrow_mut();
                        let repeats = kt
                            .repeats(key)
                            .unwrap_or(!NON_REPEATING_KEYS.contains(&key));
                        (kt.press(key), repeats)
                    };
                    state.last_press = Some((key, text.clone()));
                    // Another press stops the previous repeat.
                    stop_timer = state.repeat_key.take().is_some();
                    if repeat.rate > 0 && repeats {
                        let interval = Duration::from_secs_f64(1.0 / f64::from(repeat.rate));
                        state.repeat_key = Some(RepeatKey {
                            keycode: key,
                            text: text.clone(),
                            surface: surface.clone(),
                            serial,
                            next: time + repeat.delay,
                            interval,
                        });
                        start_timer = Some(repeat.delay);
                    }
                    (KeyState::Pressed, text)
                }
                WlKeyboardKeyState::RELEASED => {
                    if state.repeat_key.as_ref().is_some_and(|r| r.keycode == key) {
                        state.repeat_key = None;
                        stop_timer = true;
                    }
                    let keysym = this.keyboard_text.borrow().keysym(key);
                    let text = KeyText {
                        keysym,
                        text: None,
                        composing: false,
                    };
                    (KeyState::Released, text)
                }
                // `repeated` (wl_keyboard v10): the compositor repeats; the
                // event carries the press's text.
                _ => {
                    let text = match &state.last_press {
                        Some((k, text)) if *k == key => text.clone(),
                        _ => this.keyboard_text.borrow().repeat(key),
                    };
                    (KeyState::Repeated, text)
                }
            };
            KeyEvent {
                time,
                keycode: key,
                state: state_out,
                modifiers,
                keysym: text.keysym,
                text: text.text,
                composing: text.composing,
                surface,
                serial,
            }
        };
        if stop_timer && start_timer.is_none() {
            this.stop_repeat_timer();
        }
        if let Some(delay) = start_timer {
            match SeatInner::repeat_timer(this) {
                Some(timer) => timer.start(delay),
                None => this.state.borrow_mut().repeat_key = None,
            }
        }
        this.push([InputEvent::Key(event)]);
    }

    /// The key-repeat timer, created on first use.
    fn repeat_timer(this: &Rc<SeatInner>) -> Option<&Timer> {
        this.repeat_timer
            .get_or_init(|| {
                let weak = Rc::downgrade(this);
                match Timer::new(&this.event_loop, move || {
                    if let Some(inner) = weak.upgrade() {
                        SeatInner::on_repeat(&inner);
                    }
                }) {
                    Ok(timer) => Some(timer),
                    Err(e) => {
                        log::warn!("key repeat disabled: {e}");
                        None
                    }
                }
            })
            .as_ref()
    }

    fn stop_repeat_timer(&self) {
        if let Some(Some(timer)) = self.repeat_timer.get() {
            timer.stop();
        }
    }

    fn on_repeat(this: &Rc<SeatInner>) {
        let (event, interval) = {
            let mut state = this.state.borrow_mut();
            let modifiers = state.modifiers;
            let Some(key) = state.repeat_key.as_mut() else {
                return;
            };
            let event = KeyEvent {
                time: key.next,
                keycode: key.keycode,
                state: KeyState::Repeated,
                modifiers,
                keysym: key.text.keysym,
                text: key.text.text.clone(),
                composing: key.text.composing,
                surface: key.surface.clone(),
                serial: key.serial,
            };
            key.next += key.interval;
            (event, key.interval)
        };
        if let Some(timer) = SeatInner::repeat_timer(this) {
            timer.start(interval);
        }
        this.push([InputEvent::Key(event)]);
    }

    // ------------------------------------------------------------------
    // Touch
    // ------------------------------------------------------------------

    fn with_touch(this: &Weak<SeatInner>, f: impl FnOnce(&mut TouchState)) {
        if let Some(inner) = this.upgrade()
            && let Some(touch) = inner.state.borrow_mut().touch.as_mut()
        {
            f(touch);
        }
    }

    fn make_touch(this: &Rc<SeatInner>, proxy: Proxy) -> TouchState {
        let touch = CcWlTouch::new(proxy);
        let weak = Rc::downgrade(this);
        touch.set_down(move |_, serial, time, surface, id, x, y| {
            let Some(surface) = surface.cloned() else {
                return;
            };
            SeatInner::with_touch(&weak, |t| {
                t.frame.push(TouchChange::Down {
                    id,
                    time: millis(time),
                    serial,
                    surface,
                    position: Point::new(fixed(x), fixed(y)),
                });
            });
        });
        let weak = Rc::downgrade(this);
        touch.set_up(move |_, serial, time, id| {
            SeatInner::with_touch(&weak, |t| {
                t.frame.push(TouchChange::Up {
                    id,
                    time: millis(time),
                    serial,
                });
            });
        });
        let weak = Rc::downgrade(this);
        touch.set_motion(move |_, time, id, x, y| {
            SeatInner::with_touch(&weak, |t| {
                t.frame.push(TouchChange::Motion {
                    id,
                    time: millis(time),
                    position: Point::new(fixed(x), fixed(y)),
                });
            });
        });
        let weak = Rc::downgrade(this);
        touch.set_shape(move |_, id, major, _minor| {
            SeatInner::with_touch(&weak, |t| {
                t.frame.push(TouchChange::Shape {
                    id,
                    major: fixed(major),
                });
            });
        });
        let weak = Rc::downgrade(this);
        touch.set_orientation(move |_, id, orientation| {
            SeatInner::with_touch(&weak, |t| {
                t.frame.push(TouchChange::Orientation {
                    id,
                    degrees: fixed(orientation),
                });
            });
        });
        let weak = Rc::downgrade(this);
        touch.set_frame(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.touch_frame();
            }
        });
        let weak = Rc::downgrade(this);
        touch.set_cancel(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.touch_cancel();
            }
        });
        TouchState {
            _touch: touch,
            points: Vec::new(),
            frame: Vec::new(),
            down_time: Duration::ZERO,
            time: Duration::ZERO,
            serial: 0,
        }
    }

    /// A touch event of `surface` with the touches on it.
    fn touch_event(
        t: &TouchState,
        action: MotionAction,
        surface: &Proxy,
        action_id: Option<i32>,
        modifiers: Modifiers,
    ) -> MotionEvent {
        let pointers: Vec<PointerCoords> = t
            .points
            .iter()
            .filter(|p| &p.surface == surface)
            .map(|p| PointerCoords {
                id: p.id,
                position: p.position,
                pressure: 1.0,
                size: p.size,
                rotation: p.orientation,
                ..PointerCoords::default()
            })
            .collect();
        let action_index = action_id
            .and_then(|id| pointers.iter().position(|p| p.id == id))
            .unwrap_or(0);
        MotionEvent {
            action,
            action_index,
            device: DeviceClass::TouchScreen,
            time: t.time,
            down_time: t.down_time,
            pointers,
            buttons: Buttons(Button::Primary.bit()),
            action_button: None,
            modifiers,
            surface: surface.clone(),
            scroll: None,
            serial: t.serial,
        }
    }

    fn touch_frame(&self) {
        let mut events = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let modifiers = state.modifiers;
            let mut last_serial = None;
            let Some(t) = state.touch.as_mut() else {
                return;
            };
            let changes = std::mem::take(&mut t.frame);
            // Surfaces with pending motion, flushed as one Move each.
            let mut moved: Vec<Proxy> = Vec::new();
            let flush = |t: &TouchState, moved: &mut Vec<Proxy>, events: &mut Vec<MotionEvent>| {
                for surface in moved.drain(..) {
                    events.push(Self::touch_event(
                        t,
                        MotionAction::Move,
                        &surface,
                        None,
                        modifiers,
                    ));
                }
            };
            for change in changes {
                match change {
                    TouchChange::Down {
                        id,
                        time,
                        serial,
                        surface,
                        position,
                    } => {
                        flush(t, &mut moved, &mut events);
                        t.points.retain(|p| p.wl_id != id);
                        let wl_id = id;
                        let id = (0..)
                            .find(|candidate| t.points.iter().all(|p| p.id != *candidate))
                            .unwrap_or(0);
                        let first = !t.points.iter().any(|p| p.surface == surface);
                        t.time = time;
                        t.serial = serial;
                        if t.points.is_empty() {
                            t.down_time = time;
                        }
                        last_serial = Some(serial);
                        t.points.push(TouchPoint {
                            id,
                            wl_id,
                            surface: surface.clone(),
                            position,
                            size: 0.0,
                            orientation: 0.0,
                        });
                        let action = if first {
                            MotionAction::Down
                        } else {
                            MotionAction::PointerDown
                        };
                        events.push(Self::touch_event(t, action, &surface, Some(id), modifiers));
                    }
                    TouchChange::Up { id, time, serial } => {
                        flush(t, &mut moved, &mut events);
                        let Some(point) = t.points.iter().find(|p| p.wl_id == id).cloned() else {
                            continue;
                        };
                        t.time = time;
                        t.serial = serial;
                        let last = t
                            .points
                            .iter()
                            .filter(|p| p.surface == point.surface)
                            .count()
                            == 1;
                        let action = if last {
                            MotionAction::Up
                        } else {
                            MotionAction::PointerUp
                        };
                        events.push(Self::touch_event(
                            t,
                            action,
                            &point.surface,
                            Some(point.id),
                            modifiers,
                        ));
                        t.points.retain(|p| p.wl_id != id);
                    }
                    TouchChange::Motion { id, time, position } => {
                        if let Some(point) = t.points.iter_mut().find(|p| p.wl_id == id) {
                            point.position = position;
                            t.time = time;
                            if !moved.contains(&point.surface) {
                                moved.push(point.surface.clone());
                            }
                        }
                    }
                    TouchChange::Shape { id, major } => {
                        if let Some(point) = t.points.iter_mut().find(|p| p.wl_id == id) {
                            point.size = major;
                        }
                    }
                    TouchChange::Orientation { id, degrees } => {
                        if let Some(point) = t.points.iter_mut().find(|p| p.wl_id == id) {
                            point.orientation = degrees;
                        }
                    }
                }
            }
            flush(t, &mut moved, &mut events);
            if let Some(serial) = last_serial {
                state.last_serial = serial;
            }
        }
        self.push(events.into_iter().map(InputEvent::Motion));
    }

    fn touch_cancel(&self) {
        let mut events = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let modifiers = state.modifiers;
            let Some(t) = state.touch.as_mut() else {
                return;
            };
            t.frame.clear();
            let mut surfaces: Vec<Proxy> = Vec::new();
            for p in &t.points {
                if !surfaces.contains(&p.surface) {
                    surfaces.push(p.surface.clone());
                }
            }
            for surface in surfaces {
                events.push(Self::touch_event(
                    t,
                    MotionAction::Cancel,
                    &surface,
                    None,
                    modifiers,
                ));
            }
            t.points.clear();
        }
        self.push(events.into_iter().map(InputEvent::Motion));
    }

    // ------------------------------------------------------------------
    // Tablet tools
    // ------------------------------------------------------------------

    fn with_tool(this: &Weak<SeatInner>, id: &Proxy, f: impl FnOnce(&mut ToolState)) {
        if let Some(inner) = this.upgrade()
            && let Some(tool) = inner
                .state
                .borrow_mut()
                .tools
                .iter_mut()
                .find(|t| t.tool.proxy().as_ref() == Some(id))
        {
            f(tool);
        }
    }

    fn add_tool(this: &Rc<SeatInner>, proxy: Proxy) {
        let tool = CcZwpTabletToolV2::new(proxy.clone());
        let id = proxy;
        macro_rules! on {
            ($setter:ident, |$t:ident $(, $arg:ident)*| $body:block) => {{
                let weak = Rc::downgrade(this);
                let id = id.clone();
                tool.$setter(move |_ $(, $arg)*| {
                    SeatInner::with_tool(&weak, &id, |$t| $body);
                });
            }};
        }
        on!(set_type, |t, kind| {
            t.class = match kind {
                ZwpTabletToolV2Type::ERASER => DeviceClass::Eraser,
                ZwpTabletToolV2Type::MOUSE | ZwpTabletToolV2Type::LENS => DeviceClass::Mouse,
                _ => DeviceClass::Stylus,
            };
        });
        on!(set_proximity_in, |t, serial, _tablet, surface| {
            if let Some(surface) = surface {
                t.frame.proximity_in = Some((surface.clone(), serial));
            }
        });
        on!(set_proximity_out, |t| {
            t.frame.proximity_out = true;
        });
        on!(set_down, |t, serial| {
            t.frame.down = Some(serial);
        });
        on!(set_up, |t| {
            t.frame.up = true;
        });
        on!(set_motion, |t, x, y| {
            t.coords.position = Point::new(fixed(x), fixed(y));
            t.frame.moved = true;
        });
        on!(set_pressure, |t, pressure| {
            t.coords.pressure = pressure as f32 / TABLET_AXIS_MAX;
            t.frame.moved = true;
        });
        on!(set_distance, |t, distance| {
            t.coords.distance = distance as f32 / TABLET_AXIS_MAX;
            t.frame.moved = true;
        });
        on!(set_tilt, |t, x, y| {
            t.coords.tilt = (fixed(x), fixed(y));
            t.frame.moved = true;
        });
        on!(set_rotation, |t, degrees| {
            t.coords.rotation = fixed(degrees);
            t.frame.moved = true;
        });
        on!(set_button, |t, serial, button, state| {
            t.frame
                .buttons
                .push((serial, button, state == ZwpTabletToolV2ButtonState::PRESSED));
        });
        {
            let weak = Rc::downgrade(this);
            let id = id.clone();
            tool.set_frame(move |_, time| {
                if let Some(inner) = weak.upgrade() {
                    inner.tool_frame(&id, millis(time));
                }
            });
        }
        {
            let weak = Rc::downgrade(this);
            let id = id.clone();
            tool.set_removed(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let removed = {
                        let mut state = inner.state.borrow_mut();
                        let index = state
                            .tools
                            .iter()
                            .position(|t| t.tool.proxy().as_ref() == Some(&id));
                        let removed = index.map(|i| state.tools.remove(i));
                        state.capabilities.tablet = !state.tools.is_empty();
                        removed
                    };
                    drop(removed);
                }
            });
        }
        this.state.borrow_mut().tools.push(ToolState {
            tool,
            class: DeviceClass::Stylus,
            shape_device: None,
            focus: None,
            proximity_serial: 0,
            down: false,
            coords: PointerCoords {
                pressure: 0.0,
                ..PointerCoords::default()
            },
            buttons: Buttons::default(),
            down_time: Duration::ZERO,
            frame: ToolFrame::default(),
        });
        this.state.borrow_mut().capabilities.tablet = true;
    }

    fn tool_frame(&self, id: &Proxy, time: Duration) {
        let mut events = Vec::new();
        let mut entered = false;
        {
            let mut state = self.state.borrow_mut();
            let modifiers = state.modifiers;
            let mut last_serial = None;
            let Some(t) = state
                .tools
                .iter_mut()
                .find(|t| t.tool.proxy().as_ref() == Some(id))
            else {
                return;
            };
            let frame = std::mem::take(&mut t.frame);
            let event =
                |t: &ToolState, action: MotionAction, surface: Proxy, serial: u32| MotionEvent {
                    action,
                    action_index: 0,
                    device: t.class,
                    time,
                    down_time: if t.down { t.down_time } else { time },
                    pointers: vec![t.coords],
                    buttons: t.buttons,
                    action_button: None,
                    modifiers,
                    surface,
                    scroll: None,
                    serial,
                };
            if let Some((surface, serial)) = frame.proximity_in {
                t.focus = Some(surface.clone());
                t.proximity_serial = serial;
                entered = true;
                events.push(event(t, MotionAction::HoverEnter, surface, serial));
            }
            let mut acted = entered;
            if let (Some(serial), Some(surface)) = (frame.down, t.focus.clone()) {
                t.down = true;
                t.down_time = time;
                t.buttons = t.buttons.with(Button::Primary);
                last_serial = Some(serial);
                acted = true;
                let mut down = event(t, MotionAction::Down, surface, serial);
                down.action_button = Some(Button::Primary);
                events.push(down);
            }
            if frame.moved
                && !acted
                && let Some(surface) = t.focus.clone()
            {
                let action = if t.down {
                    MotionAction::Move
                } else {
                    MotionAction::HoverMove
                };
                events.push(event(t, action, surface, 0));
            }
            for (serial, code, pressed) in frame.buttons {
                let button = Button::from_evdev(code);
                t.buttons = if pressed {
                    t.buttons.with(button)
                } else {
                    t.buttons.without(button)
                };
                if let Some(surface) = t.focus.clone() {
                    let action = if pressed {
                        MotionAction::ButtonPress
                    } else {
                        MotionAction::ButtonRelease
                    };
                    let mut e = event(t, action, surface, serial);
                    e.action_button = Some(button);
                    events.push(e);
                }
            }
            let lift = frame.up || (frame.proximity_out && t.down);
            if lift && t.down {
                t.down = false;
                t.buttons = t.buttons.without(Button::Primary);
                if let Some(surface) = t.focus.clone() {
                    let mut up = event(t, MotionAction::Up, surface, 0);
                    up.action_button = Some(Button::Primary);
                    up.down_time = t.down_time;
                    events.push(up);
                }
            }
            if frame.proximity_out
                && let Some(surface) = t.focus.take()
            {
                events.push(event(t, MotionAction::HoverExit, surface, 0));
            }
            if let Some(serial) = last_serial {
                state.last_serial = serial;
            }
        }
        if entered {
            self.apply_cursor(false, true);
        }
        self.push(events.into_iter().map(InputEvent::Motion));
    }
}

/// The index of a scroll axis in (x, y).
/// Reads a keymap fd from offset 0 (`pread`; the fd is not mapped, so the
/// crate stays free of `unsafe`).
fn read_keymap(fd: &OwnedFd, size: u32) -> io::Result<Vec<u8>> {
    if size > MAX_KEYMAP_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("keymap of {size} bytes is too large"),
        ));
    }
    let mut buf = vec![0u8; size as usize];
    let mut filled = 0;
    while filled < buf.len() {
        match rustix::io::pread(fd, &mut buf[filled..], filled as u64) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

fn axis_index(axis: WlPointerAxis) -> usize {
    if axis == WlPointerAxis::HORIZONTAL_SCROLL {
        0
    } else {
        1
    }
}
