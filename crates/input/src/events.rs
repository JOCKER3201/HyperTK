//! HyperTK, no upstream counterpart: input events (shaped after Android's
//! `MotionEvent` and `KeyEvent`).
//!
//! The device classes, buttons, motion actions, pointer coordinates and
//! scrolls live in `hypertk_gestures::motion` since fleet 3 and are
//! re-exported here; [`MotionEvent`] implements their [`MotionInput`] view.

use std::time::Duration;

use hypertk_core::geom::Point;
use hypertk_wayland_client::Proxy;

pub use hypertk_gestures::motion::{
    Button, Buttons, DeviceClass, DeviceSet, MotionAction, MotionInput, PointerCoords, Scroll,
    ScrollSource,
};

use crate::keys::Keysym;

/// The modifier masks of `wl_keyboard.modifiers`. Until HyperWM's xkb port
/// exists, the helpers assume the usual xkb modifier order (Shift 0, Lock 1,
/// Control 2, Mod1/Alt 3, Mod2/NumLock 4, Mod4/Logo 6).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Modifiers {
    /// Depressed modifiers.
    pub depressed: u32,
    /// Latched modifiers.
    pub latched: u32,
    /// Locked modifiers.
    pub locked: u32,
    /// Effective layout group.
    pub group: u32,
}

impl Modifiers {
    /// Shift is active.
    pub fn shift(self) -> bool {
        self.active(Self::SHIFT)
    }

    /// Control is active.
    pub fn ctrl(self) -> bool {
        self.active(Self::CONTROL)
    }

    /// Alt is active.
    pub fn alt(self) -> bool {
        self.active(Self::MOD1)
    }

    /// Logo (Super) is active.
    pub fn logo(self) -> bool {
        self.active(Self::MOD4)
    }

    /// The xkb index of Shift in the usual modifier order.
    const SHIFT: u32 = 0;
    /// The xkb index of Control.
    const CONTROL: u32 = 2;
    /// The xkb index of Mod1 (Alt).
    const MOD1: u32 = 3;
    /// The xkb index of Mod4 (Logo).
    const MOD4: u32 = 6;

    /// Whether modifier `index` is depressed, latched or locked.
    fn active(self, index: u32) -> bool {
        (self.depressed | self.latched | self.locked) & (1 << index) != 0
    }
}

/// A pointer, touch or tablet event.
#[derive(Clone, PartialEq, Debug)]
pub struct MotionEvent {
    /// What happened.
    pub action: MotionAction,
    /// For `PointerDown` and `PointerUp`: the index in `pointers`.
    pub action_index: usize,
    /// The device class.
    pub device: DeviceClass,
    /// The event time (the compositor's millisecond clock, as a duration).
    pub time: Duration,
    /// When the gesture's `Down` happened.
    pub down_time: Duration,
    /// The pointers (all touches that are down; one for mouse and stylus).
    pub pointers: Vec<PointerCoords>,
    /// Buttons held after the event.
    pub buttons: Buttons,
    /// For button actions: which button.
    pub action_button: Option<Button>,
    /// Keyboard modifiers at the time.
    pub modifiers: Modifiers,
    /// The surface (the `wl_surface` proxy).
    pub surface: Proxy,
    /// For `Scroll`.
    pub scroll: Option<Scroll>,
    /// The serial of the input event (for popups, moves, activation).
    pub serial: u32,
}

impl MotionEvent {
    /// The position of the first pointer.
    pub fn position(&self) -> Point {
        self.pointers.first().map_or(Point::ZERO, |p| p.position)
    }

    /// The index of the pointer with `id`.
    pub fn find_pointer(&self, id: i32) -> Option<usize> {
        self.pointers.iter().position(|p| p.id == id)
    }

    /// The id of the pointer that went down or up (`PointerDown`,
    /// `PointerUp`), else of the first pointer.
    pub fn action_pointer_id(&self) -> i32 {
        self.pointers
            .get(self.action_index)
            .or(self.pointers.first())
            .map_or(0, |p| p.id)
    }
}

impl MotionInput for MotionEvent {
    fn action(&self) -> MotionAction {
        self.action
    }

    fn action_index(&self) -> usize {
        self.action_index
    }

    fn device(&self) -> DeviceClass {
        self.device
    }

    fn time(&self) -> Duration {
        self.time
    }

    fn down_time(&self) -> Duration {
        self.down_time
    }

    fn pointers(&self) -> &[PointerCoords] {
        &self.pointers
    }

    fn action_button(&self) -> Option<Button> {
        self.action_button
    }

    fn scroll(&self) -> Option<Scroll> {
        self.scroll
    }
}

/// Key state.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum KeyState {
    /// Released.
    Released,
    /// Pressed.
    Pressed,
    /// Repeated by the key-repeat timer (`repeat_info`).
    Repeated,
}

/// A key event.
#[derive(Clone, PartialEq, Debug)]
pub struct KeyEvent {
    /// The compositor's millisecond time (repeats: the press time plus the
    /// repeat offsets).
    pub time: Duration,
    /// The evdev keycode (xkb keycode − 8).
    pub keycode: u32,
    /// State.
    pub state: KeyState,
    /// Modifiers at the time (the compositor's masks; the effective ones
    /// are their union).
    pub modifiers: Modifiers,
    /// The keysym of the key in the keyboard state before this event
    /// (`xkb_state_key_get_one_sym`; [`Keysym::NONE`] without a keymap or
    /// for keys with several keysyms).
    pub keysym: Keysym,
    /// The text the key produces, for `Pressed` and `Repeated` only: the
    /// compose result when a compose sequence finished with this key, else
    /// `xkb_state_key_get_utf8` unless a compose sequence consumed the key;
    /// `None` for keys without text and when the text would be a control
    /// character (U+0000 to U+001F and U+007F: Return, Tab, Backspace,
    /// Escape, and Control combinations, are handled by keysym).
    pub text: Option<String>,
    /// The key was consumed by a compose sequence in progress (dead keys,
    /// the Compose key): it has no text of its own.
    pub composing: bool,
    /// The focused surface.
    pub surface: Proxy,
    /// The event serial.
    pub serial: u32,
}

/// A touchpad gesture (`zwp_pointer_gestures_v1`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GestureEvent {
    /// Swipe began.
    SwipeBegin {
        /// Fingers.
        fingers: u32,
    },
    /// Swipe moved by `delta` (logical pixels).
    SwipeUpdate {
        /// Movement.
        delta: Point,
    },
    /// Swipe ended.
    SwipeEnd {
        /// Cancelled instead of completed.
        cancelled: bool,
    },
    /// Pinch began.
    PinchBegin {
        /// Fingers.
        fingers: u32,
    },
    /// Pinch moved, scaled and rotated (absolute scale since begin,
    /// rotation delta in degrees).
    PinchUpdate {
        /// Movement of the centre.
        delta: Point,
        /// Scale since begin.
        scale: f32,
        /// Rotation since the last update, degrees.
        rotation: f32,
    },
    /// Pinch ended.
    PinchEnd {
        /// Cancelled.
        cancelled: bool,
    },
    /// Hold began.
    HoldBegin {
        /// Fingers.
        fingers: u32,
    },
    /// Hold ended.
    HoldEnd {
        /// Cancelled (fingers moved: a swipe or pinch follows).
        cancelled: bool,
    },
}

/// What the seat delivers.
#[derive(Clone, PartialEq, Debug)]
pub enum InputEvent {
    /// Pointer, touch or tablet.
    Motion(MotionEvent),
    /// A key.
    Key(KeyEvent),
    /// Modifiers changed.
    Modifiers(Modifiers),
    /// Keyboard focus entered a surface with these keys held.
    KeyboardEnter {
        /// The surface.
        surface: Proxy,
        /// Held evdev keycodes.
        keys: Vec<u32>,
        /// Serial.
        serial: u32,
    },
    /// Keyboard focus left a surface (key repeat stops).
    KeyboardLeave {
        /// The surface.
        surface: Proxy,
    },
    /// A touchpad gesture over a surface.
    Gesture {
        /// The surface under the pointer.
        surface: Proxy,
        /// Time.
        time: Duration,
        /// The gesture.
        gesture: GestureEvent,
    },
}
