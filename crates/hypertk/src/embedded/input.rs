//! HyperTK, no upstream counterpart: the input the compositor offers to the
//! embedded shell (docs/EMBEDDED.md section 5.6).
//!
//! Pointer and touch events are hit-tested against the committed elements
//! of the output under them (while the session is locked only the
//! `lock_screen` ones) in scene order: `Overlay`, `Raised`, `Panel`,
//! `Desktop`, then `z` descending and later commits first; the position is
//! translated to the window and delivered as the client backend's seat
//! delivers its events (hover enter and exit, down, move, up, scroll), with
//! the window's identity proxy as the surface. An event a window takes is
//! consumed, anything else passes; a press decides its release (and a touch
//! point's motions). Keys go to the window with the keyboard focus with the
//! compositor's modifiers (`KeyboardState`); their keysym and text come
//! from the compositor's keymap through [`KeyResolver`], which builds a
//! table from `hypertk_input::Keymap`'s public reverse lookup because the
//! seat's xkb state (`KeyboardText`) is crate-private in `hypertk-input`:
//! no compose, and a keysym two keys produce resolves on the first of them
//! only (docs/EMBEDDED.md section 5.6). The keyboard focus is given with
//! `Host::set_keyboard_focus` to a popup with a grab, to a lock window while
//! locked, to a layer window with exclusive keyboard interactivity (one on
//! the focused output first), or to the on-demand window last pressed while
//! it is still on-demand and visible; a window that took the keyboard
//! exclusively keeps it when it turns on demand, as a layer surface keeps
//! the keyboard until another surface takes it. A press or touch that passes on to a
//! client lets the on-demand window go, as a layer surface with on-demand
//! interactivity loses the keyboard when another surface is clicked, and
//! `WindowFocused(Some(_))` takes the focus back; the host is then told
//! with `set_keyboard_focus(None)`, so that both sides agree that the shell
//! has let go. The host hears how the element holds the keyboard with
//! `Host::set_keyboard_focus_mode` (contract 1.8): exclusively for a popup
//! with a grab, a lock window and an exclusive layer window, on demand for
//! the window last pressed, so that a client's click or the compositor's
//! focus change can take it; `KeyboardFocusLost` says one did, and the shell
//! lets go without a call. Cursor shapes of the window under the pointer go to
//! `Host::set_cursor_shape`; popups with `grab` take `Host::grab_input`, and
//! `GrabEnded` dismisses them. Gestures go to the application's gesture
//! handler first, decided at `Begin`; without one every gesture passes.
//! The compositor sends no key repeats, so a held key repeats here, as the
//! client seat repeats it: after `KeyboardState::repeat_delay`, then
//! `repeat_rate` times a second, for keys the keymap says repeat, until the
//! release, another press, a focus change or the window going.

use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::Timer;
use hypertk_core::geom::Point;
use hypertk_input::{
    Button, Buttons, CursorShape, DeviceClass, InputEvent, KeyEvent, KeyState, Keymap, Keysym,
    Modifiers, MotionAction, MotionEvent, PointerCoords, Scroll, ScrollSource,
};
use hyperwm_embed::geometry::Point as EmbedPoint;
use hyperwm_embed::gesture::{GestureEvent, GesturePhase};
use hyperwm_embed::input::{
    Axis, AxisSource, ButtonState, CursorShape as EmbedCursor, GrabKind, KeyState as EmbedKeyState,
    KeyboardFocusMode,
};
use hyperwm_embed::keyboard::KeyboardState;
use hyperwm_embed::scene::{Element, InputRegion, SceneLayer};
use hyperwm_embed::{
    ElementId, GrabId, HostError, InputDisposition, InputEvent as Offered, OutputId,
};

use super::Backend;
use crate::layer_window::{KeyboardInteractivity, LayerWindow};
use crate::popup::PopupRole;
use crate::reactive::untracked;
use crate::window::{WeakWindow, Window, WindowKind};

/// The compositor's defaults when it reports no keyboard yet: 25 repeats a
/// second after 600 ms (HyperWM's `input:repeat_rate` and `repeat_delay`).
const DEFAULT_REPEAT_RATE: i32 = 25;
const DEFAULT_REPEAT_DELAY: i32 = 600;

/// The key being repeated.
struct Repeat {
    keycode: u32,
    window: WeakWindow,
    /// Fires after the delay, then every repeat interval.
    timer: Timer,
    /// Whether the timer runs at the repeat interval already.
    repeating: bool,
}

/// A touch point the shell took.
struct Touch {
    window: WeakWindow,
    position: Point,
}

/// The input state of the embedded app.
pub(crate) struct InputState {
    modifiers: Modifiers,
    /// Keysyms and text of the compositor's keymap (`None` without one or
    /// when it does not compile).
    keys_resolver: Option<KeyResolver>,
    /// The pointer's global position.
    pointer: EmbedPoint,
    /// The window under the pointer.
    hover: Option<WeakWindow>,
    /// Pressed buttons (evdev codes) and whether the shell took the press.
    pressed: BTreeMap<u32, bool>,
    /// The window that took the first held button.
    press_target: Option<WeakWindow>,
    buttons: Buttons,
    down_time: Duration,
    /// Keys the shell took (their releases are consumed too).
    keys: Vec<u32>,
    touches: BTreeMap<i32, Touch>,
    /// Touch points passed on.
    passed_touches: Vec<i32>,
    /// The window that has the keyboard focus (shell side).
    focus: Option<WeakWindow>,
    /// The element the host was last told about, and in which mode.
    host_focus: Option<ElementId>,
    host_mode: KeyboardFocusMode,
    /// The on-demand window last pressed (or the window that kept the focus
    /// it took exclusively once it takes the keyboard on demand).
    clicked: Option<WeakWindow>,
    /// Whether the window with the focus took it exclusively (a popup with
    /// a grab, a lock window, an exclusive layer window).
    focus_exclusive: bool,
    /// The element a client took the keyboard from: not focused again
    /// until another window should have the focus.
    yielded: Option<ElementId>,
    /// Popup grabs: the grab and the popup.
    grabs: Vec<(GrabId, WeakWindow)>,
    /// The gesture being handled, and whether the handler took it.
    gesture: Option<(u64, bool)>,
    /// Key repeats a second (0: none) and the delay before the first, in ms.
    repeat_rate: i32,
    repeat_delay: i32,
    /// The held key that repeats.
    repeat: Option<Repeat>,
}

impl InputState {
    pub(crate) fn new(keyboard: Option<&KeyboardState>) -> InputState {
        let mut state = InputState {
            modifiers: Modifiers::default(),
            keys_resolver: None,
            pointer: EmbedPoint::default(),
            hover: None,
            pressed: BTreeMap::new(),
            press_target: None,
            buttons: Buttons::default(),
            down_time: Duration::ZERO,
            keys: Vec::new(),
            touches: BTreeMap::new(),
            passed_touches: Vec::new(),
            focus: None,
            host_focus: None,
            host_mode: KeyboardFocusMode::Exclusive,
            clicked: None,
            focus_exclusive: false,
            yielded: None,
            grabs: Vec::new(),
            gesture: None,
            repeat_rate: DEFAULT_REPEAT_RATE,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            repeat: None,
        };
        if let Some(keyboard) = keyboard {
            state.keyboard_changed(keyboard);
        }
        state
    }

    /// The compositor's keymap or modifiers changed.
    pub(crate) fn keyboard_changed(&mut self, keyboard: &KeyboardState) {
        let text = &keyboard.keymap.text;
        let same = self
            .keys_resolver
            .as_ref()
            .is_some_and(|resolver| resolver.text == *text);
        if !same {
            self.keys_resolver = if text.is_empty() {
                None
            } else {
                let resolver = KeyResolver::new(text.clone());
                if resolver.is_none() {
                    log::warn!("the compositor's keymap does not compile; keys carry no keysym");
                }
                resolver
            };
        }
        self.repeat_rate = keyboard.repeat_rate;
        self.repeat_delay = keyboard.repeat_delay;
        let m = keyboard.modifiers;
        self.set_modifiers(Modifiers {
            depressed: m.depressed,
            latched: m.latched,
            locked: m.locked,
            group: m.group,
        });
    }

    fn set_modifiers(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
    }
}

/// Characters whose keysyms [`KeyResolver`] looks up: ASCII, Latin-1 and
/// Latin Extended-A, Greek, Cyrillic and a few common symbols.
const RESOLVED_CHARS: &[(u32, u32)] = &[
    (0x20, 0x7e),
    (0xa0, 0x17f),
    (0x384, 0x3ce),
    (0x400, 0x45f),
    (0x2013, 0x2014),
    (0x2018, 0x201e),
    (0x2026, 0x2026),
    (0x20ac, 0x20ac),
];

/// Keysyms without a character that [`KeyResolver`] looks up.
const RESOLVED_NAMES: &[&str] = &[
    "Escape",
    "Return",
    "KP_Enter",
    "BackSpace",
    "Tab",
    "ISO_Left_Tab",
    "Delete",
    "Insert",
    "Home",
    "End",
    "Page_Up",
    "Page_Down",
    "Left",
    "Right",
    "Up",
    "Down",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "Shift_L",
    "Shift_R",
    "Control_L",
    "Control_R",
    "Alt_L",
    "Alt_R",
    "Super_L",
    "Super_R",
    "Meta_L",
    "Meta_R",
    "ISO_Level3_Shift",
    "Caps_Lock",
    "Num_Lock",
    "Scroll_Lock",
    "Menu",
    "Print",
    "Pause",
    "KP_0",
    "KP_1",
    "KP_2",
    "KP_3",
    "KP_4",
    "KP_5",
    "KP_6",
    "KP_7",
    "KP_8",
    "KP_9",
    "KP_Add",
    "KP_Subtract",
    "KP_Multiply",
    "KP_Divide",
    "KP_Decimal",
    "KP_Separator",
    "KP_Home",
    "KP_End",
    "KP_Up",
    "KP_Down",
    "KP_Left",
    "KP_Right",
    "KP_Prior",
    "KP_Next",
    "KP_Begin",
    "KP_Insert",
    "KP_Delete",
    "dead_grave",
    "dead_acute",
    "dead_circumflex",
    "dead_tilde",
    "dead_diaeresis",
    "dead_ogonek",
    "dead_caron",
    "dead_cedilla",
];

/// The keysym and text of a key under the compositor's keymap and
/// modifiers (docs/EMBEDDED.md section 5.6).
///
/// `hypertk-input` keeps the xkb state that resolves a keycode
/// (`KeyboardText`) crate-private, so the table is built from the public
/// [`Keymap::key_for`], once per layout when the layout is first used: for
/// each known keysym, the key and the smallest modifier mask that produce
/// it. A key resolves to the keysym whose mask is the largest subset of the
/// active modifiers (Caps Lock left out and applied as a case change);
/// text is the keysym's character unless Control is held, and control
/// characters carry none, as the seat's text does. Compose sequences are
/// not supported.
pub(crate) struct KeyResolver {
    /// The keymap's text, to see whether a new state changed it.
    text: Rc<str>,
    keymap: Keymap,
    layouts: u32,
    lock: u32,
    control: u32,
    /// Per layout: keycode to (modifier mask, keysym).
    tables: HashMap<u32, HashMap<u32, Vec<(u32, Keysym)>>>,
}

impl KeyResolver {
    /// Compiles `text`; `None` when it does not compile.
    pub(crate) fn new(text: Rc<str>) -> Option<KeyResolver> {
        let keymap = Keymap::from_text(&text)?;
        let layouts = (0..32)
            .take_while(|&index| keymap.layout_name(index).is_some())
            .count()
            .max(1) as u32;
        Some(KeyResolver {
            lock: keymap.modifier_mask("Lock"),
            control: keymap.modifier_mask("Control"),
            text,
            keymap,
            layouts,
            tables: HashMap::new(),
        })
    }

    /// Whether `keycode` (evdev) repeats under the keymap.
    fn repeats(&self, keycode: u32) -> bool {
        self.keymap.key_repeats(keycode)
    }

    fn table(&mut self, layout: u32) -> &HashMap<u32, Vec<(u32, Keysym)>> {
        let keymap = &self.keymap;
        self.tables.entry(layout).or_insert_with(|| {
            let chars = RESOLVED_CHARS
                .iter()
                .flat_map(|&(first, last)| first..=last)
                .filter_map(char::from_u32)
                .map(Keysym::from_char);
            let names = RESOLVED_NAMES
                .iter()
                .filter_map(|name| Keysym::from_name(name));
            let mut table: HashMap<u32, Vec<(u32, Keysym)>> = HashMap::new();
            for keysym in chars.chain(names) {
                if keysym == Keysym::NONE {
                    continue;
                }
                if let Some(stroke) = keymap.key_for(keysym, layout) {
                    let entries = table.entry(stroke.keycode).or_default();
                    if !entries.iter().any(|&(mask, _)| mask == stroke.modifiers) {
                        entries.push((stroke.modifiers, keysym));
                    }
                }
            }
            table
        })
    }

    /// The keysym and text of `keycode` under `modifiers`.
    pub(crate) fn resolve(
        &mut self,
        keycode: u32,
        modifiers: Modifiers,
    ) -> (Keysym, Option<String>) {
        let layout = modifiers.group % self.layouts;
        let active = modifiers.depressed | modifiers.latched | modifiers.locked;
        let (lock, control) = (self.lock, self.control);
        let held = active & !lock;
        let best = self.table(layout).get(&keycode).and_then(|entries| {
            entries
                .iter()
                .filter(|&&(mask, _)| mask & held == mask)
                .max_by_key(|&&(mask, _)| mask.count_ones())
                .map(|&(_, keysym)| keysym)
        });
        let Some(mut keysym) = best else {
            return (Keysym::NONE, None);
        };
        if lock != 0 && active & lock != 0 && keysym.to_lower() != keysym.to_upper() {
            keysym = if keysym == keysym.to_lower() {
                keysym.to_upper()
            } else {
                keysym.to_lower()
            };
        }
        let text = if control != 0 && active & control != 0 {
            None
        } else {
            keysym
                .to_char()
                .filter(|&c| (c as u32) >= 0x20 && c as u32 != 0x7f)
                .map(String::from)
        };
        (keysym, text)
    }
}

/// What a hit test found.
struct Hit {
    window: Window,
    /// The position in the window.
    local: Point,
}

/// `Shell::input` (module documentation).
pub(crate) fn handle(backend: &Rc<Backend>, event: &Offered) -> InputDisposition {
    match event {
        Offered::PointerMotion {
            time_ms, position, ..
        } => pointer_motion(backend, *time_ms, *position),
        Offered::PointerButton {
            time_ms,
            button,
            state,
            ..
        } => pointer_button(backend, *time_ms, *button, *state),
        Offered::PointerAxis {
            time_ms,
            source,
            axis,
            delta,
            value120,
            inverted,
            ..
        } => pointer_axis(
            backend, *time_ms, *source, *axis, *delta, *value120, *inverted,
        ),
        Offered::PointerFrame => {
            let over = backend.input.borrow().hover.is_some()
                || backend.input.borrow().press_target.is_some();
            consumed(over)
        }
        Offered::Key {
            time_ms,
            keycode,
            state,
            ..
        } => key(backend, *time_ms, *keycode, *state),
        Offered::Modifiers(m) => {
            let modifiers = Modifiers {
                depressed: m.depressed,
                latched: m.latched,
                locked: m.locked,
                group: m.group,
            };
            backend.input.borrow_mut().set_modifiers(modifiers);
            let focus = focused_window(backend);
            if let Some(window) = &focus {
                window.deliver_input(&InputEvent::Modifiers(modifiers));
            }
            consumed(focus.is_some())
        }
        Offered::TouchDown {
            time_ms,
            id,
            position,
            output,
            ..
        } => touch_down(backend, *time_ms, *id, *position, *output),
        Offered::TouchMotion {
            time_ms,
            id,
            position,
        } => touch_motion(backend, *time_ms, *id, *position),
        Offered::TouchUp { time_ms, id } => touch_up(backend, *time_ms, *id),
        Offered::TouchCancel => touch_cancel(backend),
        Offered::TouchFrame => consumed(!backend.input.borrow().touches.is_empty()),
        Offered::Gesture(gesture) => {
            let begin = gesture.phase == GesturePhase::Begin;
            if begin {
                let decision =
                    run_gesture_handler(backend, gesture).unwrap_or(InputDisposition::Pass);
                let take = decision == InputDisposition::Consume;
                backend.input.borrow_mut().gesture = Some((gesture.id, take));
                return decision;
            }
            let taken = backend
                .input
                .borrow()
                .gesture
                .is_some_and(|(id, take)| id == gesture.id && take);
            if !taken {
                return InputDisposition::Pass;
            }
            run_gesture_handler(backend, gesture);
            if matches!(gesture.phase, GesturePhase::End | GesturePhase::Cancel) {
                backend.input.borrow_mut().gesture = None;
            }
            InputDisposition::Consume
        }
        _ => InputDisposition::Pass,
    }
}

/// Runs the application's gesture handler with no borrow held, so that it
/// may replace or remove itself (`EmbeddedContext::set_gesture_handler`):
/// it is put back only when the handler was not set during the call.
/// `None` without a handler.
fn run_gesture_handler(backend: &Backend, gesture: &GestureEvent) -> Option<InputDisposition> {
    let slot = backend.gesture_handler.clone();
    let mut handler = slot.handler.borrow_mut().take()?;
    let generation = slot.generation.get();
    let decision = handler(gesture);
    if slot.generation.get() == generation {
        *slot.handler.borrow_mut() = Some(handler);
    }
    Some(decision)
}

fn consumed(taken: bool) -> InputDisposition {
    if taken {
        InputDisposition::Consume
    } else {
        InputDisposition::Pass
    }
}

/// The output under a global position and the position on it.
fn output_at(backend: &Backend, position: EmbedPoint) -> Option<(OutputId, Point)> {
    let outputs = backend.outputs.borrow();
    outputs
        .iter()
        .find(|o| {
            position.x >= o.position.x
                && position.y >= o.position.y
                && position.x < o.position.x + o.logical_size.width
                && position.y < o.position.y + o.logical_size.height
        })
        .map(|o| {
            (
                o.id,
                Point::new(
                    (position.x - o.position.x) as f32,
                    (position.y - o.position.y) as f32,
                ),
            )
        })
}

/// The scene order of a layer, top first.
fn layer_rank(layer: SceneLayer) -> u8 {
    match layer {
        SceneLayer::Overlay => 0,
        SceneLayer::Raised => 1,
        SceneLayer::Panel => 2,
        _ => 3,
    }
}

/// The topmost element of `output` whose input region holds `local`, on the
/// layers the compositor leaves to the shell at `global` (the same position
/// in global logical coordinates). `Host::input_layer_at` (contract 1.7)
/// names the lowest layer that no client's window or layer-shell surface
/// covers there, so a press over a window reaches the window although the
/// desktop lies under it. No element where the compositor's own interface
/// takes input.
fn hit(backend: &Backend, output: OutputId, local: Point, global: EmbedPoint) -> Option<Hit> {
    let floor = backend.host.input_layer_at(global)?;
    let locked = backend.lock_state().is_locked();
    let scene = backend.scene.borrow();
    let elements: Vec<(usize, &Element)> = scene.committed(output).iter().enumerate().collect();
    let point = EmbedPoint {
        x: f64::from(local.x),
        y: f64::from(local.y),
    };
    let mut candidates: Vec<(usize, &Element)> = elements
        .into_iter()
        .filter(|(_, e)| e.visible && (!locked || e.lock_screen) && e.layer >= floor)
        .filter(|(_, e)| match &e.input {
            InputRegion::Full => e.rect.contains(point),
            InputRegion::Rects(rects) => rects.iter().any(|r| r.contains(point)),
            _ => false,
        })
        .collect();
    candidates.sort_by(|(ia, a), (ib, b)| {
        layer_rank(a.layer)
            .cmp(&layer_rank(b.layer))
            .then(b.z.cmp(&a.z))
            .then(ib.cmp(ia))
    });
    let (_, element) = candidates.first()?;
    let record = scene.records.iter().find(|r| r.element == element.id)?;
    let window = record.window.upgrade()?;
    Some(Hit {
        local: Point::new(local.x - record.rect.x, local.y - record.rect.y),
        window,
    })
}

/// [`hit`] at a global position: the output under it and the element there.
fn hit_at(backend: &Backend, global: EmbedPoint) -> Option<Hit> {
    output_at(backend, global).and_then(|(output, local)| hit(backend, output, local, global))
}

/// `global` in `window`'s coordinates (its element's output and rectangle).
fn window_local(backend: &Backend, window: &Window, global: EmbedPoint) -> Point {
    let scene = backend.scene.borrow();
    let Some(record) = scene.record(window) else {
        return Point::ZERO;
    };
    let origin = record
        .output
        .and_then(|id| {
            backend
                .outputs
                .borrow()
                .iter()
                .find(|o| o.id == id)
                .map(|o| o.position)
        })
        .unwrap_or_default();
    Point::new(
        (global.x - origin.x) as f32 - record.rect.x,
        (global.y - origin.y) as f32 - record.rect.y,
    )
}

fn millis(time_ms: u32) -> Duration {
    Duration::from_millis(u64::from(time_ms))
}

/// A pointer event for `window` (as the seat builds them).
fn pointer_event(
    backend: &Backend,
    window: &Window,
    action: MotionAction,
    time: Duration,
    local: Point,
) -> Option<MotionEvent> {
    let surface = window.surface_identity()?;
    let input = backend.input.borrow();
    Some(MotionEvent {
        action,
        action_index: 0,
        device: DeviceClass::Mouse,
        time,
        down_time: if input.pressed.is_empty() && action != MotionAction::Up {
            time
        } else {
            input.down_time
        },
        pointers: vec![PointerCoords {
            id: 0,
            position: local,
            pressure: 1.0,
            ..PointerCoords::default()
        }],
        buttons: input.buttons,
        action_button: None,
        modifiers: input.modifiers,
        surface,
        scroll: None,
        serial: 0,
    })
}

fn deliver(window: &Window, event: Option<MotionEvent>) {
    if let Some(event) = event {
        window.deliver_input(&InputEvent::Motion(event));
    }
}

/// Moves the hover to `target`: exit from the old window, enter into the
/// new one with its cursor shape.
fn set_hover(backend: &Rc<Backend>, target: Option<&Hit>, time: Duration) {
    let old = backend
        .input
        .borrow()
        .hover
        .as_ref()
        .and_then(WeakWindow::upgrade);
    let new = target.map(|hit| hit.window.clone());
    if old == new {
        return;
    }
    if let Some(old) = &old {
        let pointer = backend.input.borrow().pointer;
        let local = window_local(backend, old, pointer);
        deliver(
            old,
            pointer_event(backend, old, MotionAction::HoverExit, time, local),
        );
    }
    backend.input.borrow_mut().hover = new.as_ref().map(Window::downgrade);
    if let (Some(hit), Some(new)) = (target, &new) {
        deliver(
            new,
            pointer_event(backend, new, MotionAction::HoverEnter, time, hit.local),
        );
        let shape = new.cursor().unwrap_or(CursorShape::Default);
        set_cursor_shape(backend, shape);
    }
}

fn set_cursor_shape(backend: &Backend, shape: CursorShape) {
    if let Err(e) = backend.host.set_cursor_shape(embed_cursor(shape)) {
        backend.host_error("set_cursor_shape", &e, log::Level::Debug);
    }
}

fn pointer_motion(backend: &Rc<Backend>, time_ms: u32, position: EmbedPoint) -> InputDisposition {
    let time = millis(time_ms);
    backend.input.borrow_mut().pointer = position;
    let target = backend
        .input
        .borrow()
        .press_target
        .as_ref()
        .and_then(WeakWindow::upgrade);
    if let Some(window) = target {
        let local = window_local(backend, &window, position);
        deliver(
            &window,
            pointer_event(backend, &window, MotionAction::Move, time, local),
        );
        return InputDisposition::Consume;
    }
    if !backend.input.borrow().pressed.is_empty() {
        // A press passed on: the client keeps the pointer.
        return InputDisposition::Pass;
    }
    let found = hit_at(backend, position);
    set_hover(backend, found.as_ref(), time);
    match found {
        Some(hit) => {
            deliver(
                &hit.window,
                pointer_event(
                    backend,
                    &hit.window,
                    MotionAction::HoverMove,
                    time,
                    hit.local,
                ),
            );
            InputDisposition::Consume
        }
        None => InputDisposition::Pass,
    }
}

fn pointer_button(
    backend: &Rc<Backend>,
    time_ms: u32,
    code: u32,
    state: ButtonState,
) -> InputDisposition {
    let time = millis(time_ms);
    let button = Button::from_evdev(code);
    let pressed = state == ButtonState::Pressed;
    if pressed {
        let first = backend.input.borrow().pressed.is_empty();
        let target = if first {
            // A window can open, close or move under a still pointer without
            // a motion event: hit-test again where the pointer is and move
            // the hover there, rather than trust the last motion's hover.
            let pointer = backend.input.borrow().pointer;
            let found = hit_at(backend, pointer);
            set_hover(backend, found.as_ref(), time);
            found.map(|hit| hit.window)
        } else {
            backend
                .input
                .borrow()
                .press_target
                .as_ref()
                .and_then(WeakWindow::upgrade)
        };
        let taken = target.is_some();
        {
            let mut input = backend.input.borrow_mut();
            input.pressed.insert(code, taken);
            if first {
                input.down_time = time;
                input.press_target = target.as_ref().map(Window::downgrade);
            }
            if taken {
                input.buttons = input.buttons.with(button);
            }
        }
        let Some(window) = target else {
            // The press goes to a client or to the compositor: the on-demand
            // window lets go of the keyboard. The focus moves at the end of
            // this call (`Backend::after_call`), before the compositor
            // handles the press, so that its click can focus the window.
            if first {
                backend.input.borrow_mut().clicked = None;
            }
            return InputDisposition::Pass;
        };
        if wants_keyboard_on_press(&window) {
            backend.input.borrow_mut().clicked = Some(window.downgrade());
        }
        let pointer = backend.input.borrow().pointer;
        let local = window_local(backend, &window, pointer);
        let action = if first {
            MotionAction::Down
        } else {
            MotionAction::ButtonPress
        };
        let mut event = pointer_event(backend, &window, action, time, local);
        if let Some(event) = &mut event {
            event.action_button = Some(button);
        }
        deliver(&window, event);
        return InputDisposition::Consume;
    }
    let Some(taken) = backend.input.borrow_mut().pressed.remove(&code) else {
        return InputDisposition::Pass;
    };
    let last = backend.input.borrow().pressed.is_empty();
    let target = backend
        .input
        .borrow()
        .press_target
        .as_ref()
        .and_then(WeakWindow::upgrade);
    if taken {
        let mut input = backend.input.borrow_mut();
        input.buttons = input.buttons.without(button);
    }
    if last {
        backend.input.borrow_mut().press_target = None;
    }
    if !taken {
        return InputDisposition::Pass;
    }
    if let Some(window) = target {
        let pointer = backend.input.borrow().pointer;
        let local = window_local(backend, &window, pointer);
        let action = if last {
            MotionAction::Up
        } else {
            MotionAction::ButtonRelease
        };
        let mut event = pointer_event(backend, &window, action, time, local);
        if let Some(event) = &mut event {
            event.action_button = Some(button);
        }
        deliver(&window, event);
    }
    InputDisposition::Consume
}

fn pointer_axis(
    backend: &Rc<Backend>,
    time_ms: u32,
    source: AxisSource,
    axis: Axis,
    delta: f64,
    value120: i32,
    inverted: bool,
) -> InputDisposition {
    let time = millis(time_ms);
    let pointer = backend.input.borrow().pointer;
    let window = if backend.input.borrow().pressed.is_empty() {
        // As for a press: what is under the pointer now, not at the last
        // motion.
        let found = hit_at(backend, pointer);
        set_hover(backend, found.as_ref(), time);
        found.map(|hit| hit.window)
    } else {
        backend
            .input
            .borrow()
            .hover
            .as_ref()
            .and_then(WeakWindow::upgrade)
    };
    let Some(window) = window else {
        return InputDisposition::Pass;
    };
    let local = window_local(backend, &window, pointer);
    let source = match source {
        AxisSource::Finger => ScrollSource::Finger,
        AxisSource::Continuous => ScrollSource::Continuous,
        AxisSource::WheelTilt => ScrollSource::WheelTilt,
        _ => ScrollSource::Wheel,
    };
    let vertical = axis == Axis::Vertical;
    let amount = delta as f32;
    let notches = match source {
        ScrollSource::Wheel | ScrollSource::WheelTilt => value120,
        _ => 0,
    };
    let mut event = pointer_event(backend, &window, MotionAction::Scroll, time, local);
    if let Some(event) = &mut event {
        if matches!(source, ScrollSource::Finger | ScrollSource::Continuous) {
            event.device = DeviceClass::TouchPad;
        }
        event.scroll = Some(Scroll {
            source,
            delta: if vertical {
                Point::new(0.0, amount)
            } else {
                Point::new(amount, 0.0)
            },
            value120: if vertical { (0, notches) } else { (notches, 0) },
            stop: delta == 0.0 && notches == 0,
            inverted,
        });
    }
    deliver(&window, event);
    InputDisposition::Consume
}

/// Whether a press makes `window` take the keyboard (on-demand keyboard
/// interactivity).
fn wants_keyboard_on_press(window: &Window) -> bool {
    LayerWindow::from_window(window).is_some_and(|layer| {
        untracked(|| layer.props().keyboard.get()) == KeyboardInteractivity::OnDemand
    })
}

fn key(
    backend: &Rc<Backend>,
    time_ms: u32,
    keycode: u32,
    state: EmbedKeyState,
) -> InputDisposition {
    let pressed = state == EmbedKeyState::Pressed;
    let focus = focused_window(backend);
    if !pressed {
        let taken = {
            let mut input = backend.input.borrow_mut();
            if input.repeat.as_ref().is_some_and(|r| r.keycode == keycode) {
                input.repeat = None;
            }
            let position = input.keys.iter().position(|&k| k == keycode);
            position.map(|index| input.keys.remove(index)).is_some()
        };
        if !taken {
            return InputDisposition::Pass;
        }
        if let Some(window) = &focus {
            deliver_key(
                backend,
                window,
                millis(time_ms),
                keycode,
                KeyState::Released,
            );
        }
        return InputDisposition::Consume;
    }
    // Another press stops the previous repeat.
    stop_repeat(backend);
    let Some(window) = focus else {
        return InputDisposition::Pass;
    };
    backend.input.borrow_mut().keys.push(keycode);
    deliver_key(
        backend,
        &window,
        millis(time_ms),
        keycode,
        KeyState::Pressed,
    );
    start_repeat(backend, &window, keycode);
    InputDisposition::Consume
}

/// Stops the key repeat, if one runs.
pub(crate) fn stop_repeat(backend: &Backend) {
    let repeat = backend.input.borrow_mut().repeat.take();
    drop(repeat);
}

/// Repeats `keycode` for `window` while it is held, when the keymap says
/// it repeats and the compositor's rate is not 0.
fn start_repeat(backend: &Rc<Backend>, window: &Window, keycode: u32) {
    let (rate, delay, repeats) = {
        let input = backend.input.borrow();
        let repeats = input
            .keys_resolver
            .as_ref()
            .is_some_and(|resolver| resolver.repeats(keycode));
        (input.repeat_rate, input.repeat_delay, repeats)
    };
    if rate <= 0 || !repeats {
        return;
    }
    let Some(app) = backend.app() else {
        return;
    };
    let weak = Rc::downgrade(backend);
    let interval = Duration::from_secs_f64(1.0 / f64::from(rate));
    let timer = match Timer::new(&app.event_loop(), move || repeat_tick(&weak, interval)) {
        Ok(timer) => timer,
        Err(e) => {
            log::warn!("no key repeat: {e}");
            return;
        }
    };
    timer.start(Duration::from_millis(u64::from(
        delay.max(0).unsigned_abs(),
    )));
    backend.input.borrow_mut().repeat = Some(Repeat {
        keycode,
        window: window.downgrade(),
        timer,
        repeating: false,
    });
}

/// One repeat of the held key: delivered while its window still has the
/// keyboard focus, after which the timer runs at the repeat interval.
fn repeat_tick(backend: &Weak<Backend>, interval: Duration) {
    let Some(backend) = backend.upgrade() else {
        return;
    };
    let (keycode, window) = {
        let mut input = backend.input.borrow_mut();
        let Some(repeat) = input.repeat.as_mut() else {
            return;
        };
        if !repeat.repeating {
            repeat.repeating = true;
            repeat.timer.start_repeating(interval);
        }
        (repeat.keycode, repeat.window.upgrade())
    };
    match window {
        Some(window) if focused_window(&backend).as_ref() == Some(&window) => {
            let time = crate::window::monotonic_now();
            deliver_key(&backend, &window, time, keycode, KeyState::Repeated);
        }
        _ => stop_repeat(&backend),
    }
}

fn deliver_key(backend: &Backend, window: &Window, time: Duration, keycode: u32, state: KeyState) {
    let Some(surface) = window.surface_identity() else {
        return;
    };
    let (modifiers, (keysym, text)) = {
        let mut input = backend.input.borrow_mut();
        let modifiers = input.modifiers;
        let resolved = match input.keys_resolver.as_mut() {
            Some(resolver) => resolver.resolve(keycode, modifiers),
            None => (Keysym::NONE, None),
        };
        (modifiers, resolved)
    };
    let text = if state == KeyState::Released {
        None
    } else {
        text
    };
    let event = KeyEvent {
        time,
        keycode,
        state,
        modifiers,
        keysym,
        text,
        composing: false,
        surface,
        serial: 0,
    };
    window.deliver_input(&InputEvent::Key(event));
}

/// A touch event for `window` with every touch point it holds.
fn touch_event(
    backend: &Backend,
    window: &Window,
    action: MotionAction,
    action_id: i32,
    time: Duration,
) -> Option<MotionEvent> {
    let surface = window.surface_identity()?;
    let input = backend.input.borrow();
    let points: Vec<(i32, Point)> = input
        .touches
        .iter()
        .filter(|(_, t)| t.window.upgrade().as_ref() == Some(window))
        .map(|(id, t)| (*id, t.position))
        .collect();
    let action_index = points
        .iter()
        .position(|(id, _)| *id == action_id)
        .unwrap_or(0);
    Some(MotionEvent {
        action,
        action_index,
        device: DeviceClass::TouchScreen,
        time,
        down_time: input.down_time,
        pointers: points
            .into_iter()
            .map(|(id, position)| PointerCoords {
                id,
                position,
                pressure: 1.0,
                ..PointerCoords::default()
            })
            .collect(),
        buttons: Buttons::default().with(Button::Primary),
        action_button: None,
        modifiers: input.modifiers,
        surface,
        scroll: None,
        serial: 0,
    })
}

fn touches_of(backend: &Backend, window: &Window) -> usize {
    backend
        .input
        .borrow()
        .touches
        .values()
        .filter(|t| t.window.upgrade().as_ref() == Some(window))
        .count()
}

fn touch_down(
    backend: &Rc<Backend>,
    time_ms: u32,
    id: i32,
    position: EmbedPoint,
    output: Option<OutputId>,
) -> InputDisposition {
    let time = millis(time_ms);
    let located = match output {
        Some(output) => {
            let origin = backend
                .outputs
                .borrow()
                .iter()
                .find(|o| o.id == output)
                .map(|o| o.position);
            origin.map(|o| {
                (
                    output,
                    Point::new((position.x - o.x) as f32, (position.y - o.y) as f32),
                )
            })
        }
        None => output_at(backend, position),
    };
    let Some(found) = located.and_then(|(output, local)| hit(backend, output, local, position))
    else {
        let mut input = backend.input.borrow_mut();
        // A touch that starts on a client lets the on-demand window go, as a
        // press does.
        if input.touches.is_empty() {
            input.clicked = None;
        }
        input.passed_touches.push(id);
        return InputDisposition::Pass;
    };
    let first = touches_of(backend, &found.window) == 0;
    {
        let mut input = backend.input.borrow_mut();
        if input.touches.is_empty() {
            input.down_time = time;
        }
        input.touches.insert(
            id,
            Touch {
                window: found.window.downgrade(),
                position: found.local,
            },
        );
    }
    if wants_keyboard_on_press(&found.window) {
        backend.input.borrow_mut().clicked = Some(found.window.downgrade());
    }
    let action = if first {
        MotionAction::Down
    } else {
        MotionAction::PointerDown
    };
    deliver(
        &found.window,
        touch_event(backend, &found.window, action, id, time),
    );
    InputDisposition::Consume
}

fn touch_motion(
    backend: &Rc<Backend>,
    time_ms: u32,
    id: i32,
    position: EmbedPoint,
) -> InputDisposition {
    let Some(window) = backend
        .input
        .borrow()
        .touches
        .get(&id)
        .and_then(|t| t.window.upgrade())
    else {
        return InputDisposition::Pass;
    };
    let local = window_local(backend, &window, position);
    if let Some(touch) = backend.input.borrow_mut().touches.get_mut(&id) {
        touch.position = local;
    }
    deliver(
        &window,
        touch_event(backend, &window, MotionAction::Move, id, millis(time_ms)),
    );
    InputDisposition::Consume
}

fn touch_up(backend: &Rc<Backend>, time_ms: u32, id: i32) -> InputDisposition {
    let window = backend
        .input
        .borrow()
        .touches
        .get(&id)
        .and_then(|t| t.window.upgrade());
    let Some(window) = window else {
        let mut input = backend.input.borrow_mut();
        let passed = input.passed_touches.iter().position(|&t| t == id);
        if let Some(index) = passed {
            input.passed_touches.remove(index);
        }
        input.touches.remove(&id);
        return InputDisposition::Pass;
    };
    let last = touches_of(backend, &window) == 1;
    let action = if last {
        MotionAction::Up
    } else {
        MotionAction::PointerUp
    };
    let event = touch_event(backend, &window, action, id, millis(time_ms));
    backend.input.borrow_mut().touches.remove(&id);
    deliver(&window, event);
    InputDisposition::Consume
}

fn touch_cancel(backend: &Rc<Backend>) -> InputDisposition {
    let windows: Vec<Window> = {
        let input = backend.input.borrow();
        let mut windows: Vec<Window> = Vec::new();
        for touch in input.touches.values() {
            if let Some(window) = touch.window.upgrade()
                && !windows.contains(&window)
            {
                windows.push(window);
            }
        }
        windows
    };
    let time = crate::window::monotonic_now();
    for window in &windows {
        let event = touch_event(backend, window, MotionAction::Cancel, 0, time);
        deliver(window, event);
    }
    let mut input = backend.input.borrow_mut();
    input.touches.clear();
    input.passed_touches.clear();
    consumed(!windows.is_empty())
}

/// The window with the keyboard focus.
fn focused_window(backend: &Backend) -> Option<Window> {
    backend
        .input
        .borrow()
        .focus
        .as_ref()
        .and_then(WeakWindow::upgrade)
        .filter(|w| !w.is_closed())
}

/// The window that should have the keyboard focus now, and whether it takes
/// it exclusively (a popup with a grab, a lock window, an exclusive layer
/// window) rather than on demand.
fn desired_focus(backend: &Backend) -> Option<(Window, bool)> {
    let app = backend.app()?;
    let windows = app.windows();
    let mapped = |w: &&Window| !w.is_closed() && w.surface_identity().is_some();
    // A popup with a grab, the most recent first.
    let grabbed = backend
        .input
        .borrow()
        .grabs
        .iter()
        .rev()
        .find_map(|(_, w)| w.upgrade())
        .filter(|w| mapped(&w));
    if let Some(grabbed) = grabbed {
        return Some((grabbed, true));
    }
    if backend.lock_state().is_locked() {
        let focused = backend.focused_output.get();
        let locks: Vec<&Window> = windows
            .iter()
            .filter(mapped)
            .filter(|w| w.kind() == WindowKind::Lock)
            .collect();
        return locks
            .iter()
            .find(|w| focused.is_some() && super::elements::lock_output(w) == focused)
            .or(locks.first())
            .map(|w| ((*w).clone(), true));
    }
    // An exclusive window on the focused output first: one on another output
    // takes the keyboard only when the focused output has none, so that a
    // window going exclusive elsewhere does not take it from the output the
    // user works on.
    let exclusive: Vec<&Window> = windows
        .iter()
        .rev()
        .filter(mapped)
        .filter(|w| {
            LayerWindow::from_window(w).is_some_and(|layer| {
                untracked(|| {
                    layer.props().keyboard.get() == KeyboardInteractivity::Exclusive
                        && w.visible_untracked()
                })
            })
        })
        .collect();
    let focused = backend.focused_output.get();
    let on_focused = exclusive.iter().find(|w| {
        focused.is_some()
            && backend
                .scene
                .borrow()
                .record(w)
                .and_then(|record| record.output)
                == focused
    });
    if let Some(window) = on_focused.or(exclusive.first()) {
        return Some(((*window).clone(), true));
    }
    // The on-demand window last pressed keeps the keyboard while it still
    // takes it on demand and shows, and so does a window that holds it after
    // taking it exclusively (the desktop a moment after going home), as a
    // layer surface keeps the keyboard until another surface takes it. One
    // that turned its keyboard interactivity off (the desktop leaving home)
    // or was hidden lets it go, and takes it again only on a new press.
    let clicked = {
        let mut input = backend.input.borrow_mut();
        if input.clicked.is_none() && input.focus_exclusive {
            input.clicked = input.focus.clone();
        }
        input.clicked.as_ref().and_then(WeakWindow::upgrade)
    }?;
    if !wants_keyboard_on_press(&clicked) || !clicked.visible_untracked() {
        backend.input.borrow_mut().clicked = None;
        return None;
    }
    Some((clicked, false)).filter(|(w, _)| mapped(&w))
}

/// Gives the keyboard focus to the window that should have it (after the
/// scene's commit, so that its element exists): `Host::set_keyboard_focus`
/// and keyboard enter and leave for the windows.
pub(crate) fn apply_focus(backend: &Rc<Backend>) {
    take_popup_grabs(backend);
    let (mut desired, exclusive) = match desired_focus(backend) {
        Some((window, exclusive)) => (Some(window), exclusive),
        None => (None, false),
    };
    let current = focused_window(backend);
    let mut element = desired.as_ref().and_then(|w| {
        backend
            .scene
            .borrow()
            .record(w)
            .map(|record| record.element)
    });
    {
        let mut input = backend.input.borrow_mut();
        if input.yielded.is_some() && input.yielded == element {
            desired = None;
            element = None;
        } else {
            input.yielded = None;
        }
    }
    // How the element holds the keyboard (contract 1.8): exclusively, or on
    // demand, which lets a client's click or the compositor's focus change
    // take it (`Event::KeyboardFocusLost`).
    let mode = if exclusive {
        KeyboardFocusMode::Exclusive
    } else {
        KeyboardFocusMode::OnDemand
    };
    let told = {
        let input = backend.input.borrow();
        input.host_focus != element || (element.is_some() && input.host_mode != mode)
    };
    if desired == current && !told {
        backend.input.borrow_mut().focus_exclusive = desired.is_some() && exclusive;
        return;
    }
    if told {
        match backend.host.set_keyboard_focus_mode(element, mode) {
            Ok(()) => {
                let mut input = backend.input.borrow_mut();
                input.host_focus = element;
                input.host_mode = mode;
            }
            // A host without the call: recorded, so that it is not asked at
            // every call; the shell's windows get the keys it offers.
            Err(e @ HostError::NotSupported(_)) => {
                backend.host_error("set_keyboard_focus", &e, log::Level::Debug);
                let mut input = backend.input.borrow_mut();
                input.host_focus = element;
                input.host_mode = mode;
            }
            // Refused (the element is not in the committed scene yet, or no
            // longer is): the host keeps the focus it has, so the shell does
            // not take the keys either, and the next call asks again. Letting
            // go is never held back.
            Err(e) => {
                backend.host_error("set_keyboard_focus", &e, log::Level::Debug);
                if element.is_some() {
                    return;
                }
                backend.input.borrow_mut().host_focus = None;
            }
        }
    }
    backend.input.borrow_mut().focus_exclusive = desired.is_some() && exclusive;
    if desired == current {
        return;
    }
    backend.input.borrow_mut().focus = desired.as_ref().map(Window::downgrade);
    stop_repeat(backend);
    if let Some(old) = current
        && let Some(surface) = old.surface_identity()
    {
        old.deliver_input(&InputEvent::KeyboardLeave { surface });
    }
    if let Some(new) = desired
        && let Some(surface) = new.surface_identity()
    {
        new.deliver_input(&InputEvent::KeyboardEnter {
            surface,
            keys: Vec::new(),
            serial: 0,
        });
    }
}

/// Takes the compositor's popup grab for mapped popups with `grab` that
/// have none yet, and releases those of closed popups.
fn take_popup_grabs(backend: &Rc<Backend>) {
    let Some(app) = backend.app() else {
        return;
    };
    let gone: Vec<GrabId> = {
        let mut input = backend.input.borrow_mut();
        let (live, dead): (Vec<_>, Vec<_>) = std::mem::take(&mut input.grabs)
            .into_iter()
            .partition(|(_, w)| w.upgrade().is_some_and(|w| !w.is_closed()));
        input.grabs = live;
        dead.into_iter().map(|(grab, _)| grab).collect()
    };
    for grab in gone {
        // `GrabId(0)` stands for a popup the host gave no grab.
        if grab != GrabId(0)
            && let Err(e) = backend.host.release_grab(grab)
        {
            backend.host_error("release_grab", &e, log::Level::Debug);
        }
    }
    for window in app.windows() {
        if window.kind() != WindowKind::Popup || window.surface_identity().is_none() {
            continue;
        }
        let Some(role) = window.typed_role::<PopupRole>() else {
            continue;
        };
        if !role.options().grab {
            continue;
        }
        let has_grab = backend
            .input
            .borrow()
            .grabs
            .iter()
            .any(|(_, w)| w.upgrade().as_ref() == Some(&window));
        if has_grab {
            continue;
        }
        let committed = {
            let scene = backend.scene.borrow();
            scene.record(&window).and_then(|record| {
                let output = record.output?;
                scene
                    .committed(output)
                    .iter()
                    .any(|e| e.id == record.element)
                    .then_some(record.element)
            })
        };
        let Some(element) = committed else {
            continue;
        };
        match backend.host.grab_input(element, GrabKind::Popup) {
            Ok(grab) => backend
                .input
                .borrow_mut()
                .grabs
                .push((grab, window.downgrade())),
            Err(e) => {
                backend.host_error("grab_input", &e, log::Level::Debug);
                // Without a grab the popup still closes on a press handled
                // by the shell; remembered without an id to avoid retries.
                backend
                    .input
                    .borrow_mut()
                    .grabs
                    .push((GrabId(0), window.downgrade()));
            }
        }
    }
}

/// `GrabEnded`: the popup is dismissed.
pub(crate) fn grab_ended(backend: &Rc<Backend>, grab: GrabId) {
    let window = {
        let mut input = backend.input.borrow_mut();
        let index = input.grabs.iter().position(|(id, _)| *id == grab);
        index.and_then(|index| input.grabs.remove(index).1.upgrade())
    };
    if let Some(window) = window
        && let Some(role) = window.typed_role::<PopupRole>()
    {
        role.dismiss(&window);
    }
}

/// `WindowFocused(Some(_))`: a client took the keyboard.
pub(crate) fn focus_taken(backend: &Rc<Backend>) {
    let old = focused_window(backend);
    let had = {
        let mut input = backend.input.borrow_mut();
        let had = input.host_focus.take();
        input.yielded = had;
        input.focus = None;
        input.focus_exclusive = false;
        input.clicked = None;
        had
    };
    stop_repeat(backend);
    // The compositor gave a client the keyboard while it may still count it
    // as the shell's (a window mapped and focused, a focus binding, an
    // activation): it is told that the shell lets go, or it would keep
    // refusing the clients the keyboard on later clicks. The seat has a
    // focus already, so the host returns it nowhere.
    if had.is_some()
        && let Err(e) = backend.host.set_keyboard_focus(None)
    {
        backend.host_error("set_keyboard_focus", &e, log::Level::Debug);
    }
    if let Some(old) = old
        && let Some(surface) = old.surface_identity()
    {
        old.deliver_input(&InputEvent::KeyboardLeave { surface });
    }
}

/// `KeyboardFocusLost(element)` (contract 1.8): a client took the keyboard
/// from the element, which held it on demand; the host has dropped the
/// element's focus already and returns nothing, so the shell lets go without
/// a call and does not take it back until another window should have it.
/// A late event for an element the host is no longer told about is ignored.
pub(crate) fn focus_lost(backend: &Rc<Backend>, element: ElementId) {
    let old = {
        let mut input = backend.input.borrow_mut();
        if input.host_focus != Some(element) {
            return;
        }
        input.host_focus = None;
        input.yielded = Some(element);
        input.focus_exclusive = false;
        input.clicked = None;
        input.focus.take().and_then(|w| w.upgrade())
    };
    stop_repeat(backend);
    if let Some(old) = old
        && !old.is_closed()
        && let Some(surface) = old.surface_identity()
    {
        old.deliver_input(&InputEvent::KeyboardLeave { surface });
    }
}

/// A window lost its element: hover, presses and focus forget it.
pub(crate) fn window_gone(backend: &Rc<Backend>, window: &Window) {
    let mut input = backend.input.borrow_mut();
    let is =
        |w: &Option<WeakWindow>| w.as_ref().and_then(WeakWindow::upgrade).as_ref() == Some(window);
    if is(&input.hover) {
        input.hover = None;
    }
    if is(&input.press_target) {
        input.press_target = None;
        input.buttons = Buttons::default();
        for taken in input.pressed.values_mut() {
            *taken = true;
        }
    }
    if is(&input.focus) {
        input.focus = None;
        input.focus_exclusive = false;
    }
    if input
        .repeat
        .as_ref()
        .is_some_and(|repeat| repeat.window.upgrade().as_ref() == Some(window))
    {
        input.repeat = None;
    }
    if is(&input.clicked) {
        input.clicked = None;
    }
    input
        .touches
        .retain(|_, t| t.window.upgrade().as_ref() != Some(window));
}

/// `Window::set_cursor` of an embedded window.
pub(crate) fn cursor_changed(backend: &Rc<Backend>, window: &Window, shape: CursorShape) {
    let over = backend
        .input
        .borrow()
        .hover
        .as_ref()
        .and_then(WeakWindow::upgrade)
        .as_ref()
        == Some(window);
    if over {
        set_cursor_shape(backend, shape);
    }
}

/// The contract's cursor shape of a toolkit shape.
fn embed_cursor(shape: CursorShape) -> EmbedCursor {
    match shape {
        CursorShape::Default => EmbedCursor::Default,
        CursorShape::ContextMenu => EmbedCursor::ContextMenu,
        CursorShape::Help => EmbedCursor::Help,
        CursorShape::Pointer => EmbedCursor::Pointer,
        CursorShape::Progress => EmbedCursor::Progress,
        CursorShape::Wait => EmbedCursor::Wait,
        CursorShape::Cell => EmbedCursor::Cell,
        CursorShape::Crosshair => EmbedCursor::Crosshair,
        CursorShape::Text => EmbedCursor::Text,
        CursorShape::VerticalText => EmbedCursor::VerticalText,
        CursorShape::Alias => EmbedCursor::Alias,
        CursorShape::Copy => EmbedCursor::Copy,
        CursorShape::Move => EmbedCursor::Move,
        CursorShape::NoDrop => EmbedCursor::NoDrop,
        CursorShape::NotAllowed => EmbedCursor::NotAllowed,
        CursorShape::Grab => EmbedCursor::Grab,
        CursorShape::Grabbing => EmbedCursor::Grabbing,
        CursorShape::EResize => EmbedCursor::EResize,
        CursorShape::NResize => EmbedCursor::NResize,
        CursorShape::NeResize => EmbedCursor::NeResize,
        CursorShape::NwResize => EmbedCursor::NwResize,
        CursorShape::SResize => EmbedCursor::SResize,
        CursorShape::SeResize => EmbedCursor::SeResize,
        CursorShape::SwResize => EmbedCursor::SwResize,
        CursorShape::WResize => EmbedCursor::WResize,
        CursorShape::EwResize => EmbedCursor::EwResize,
        CursorShape::NsResize => EmbedCursor::NsResize,
        CursorShape::NeswResize => EmbedCursor::NeswResize,
        CursorShape::NwseResize => EmbedCursor::NwseResize,
        CursorShape::ColResize => EmbedCursor::ColResize,
        CursorShape::RowResize => EmbedCursor::RowResize,
        CursorShape::AllScroll => EmbedCursor::AllScroll,
        CursorShape::ZoomIn => EmbedCursor::ZoomIn,
        CursorShape::ZoomOut => EmbedCursor::ZoomOut,
        // No counterpart in cursor-shape-v1's first version.
        CursorShape::DndAsk => EmbedCursor::Copy,
        CursorShape::AllResize => EmbedCursor::Move,
    }
}
