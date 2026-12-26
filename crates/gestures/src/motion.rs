//! HyperTK, no upstream counterpart: the motion-event model the toolkit's
//! detectors and velocity tracker read (shaped after Android's
//! `MotionEvent`).
//!
//! Moved here from hypertk-input in fleet 3; hypertk-input re-exports every
//! item under its old path. [`DeviceClass`], [`DeviceSet`], [`Button`],
//! [`Buttons`] and [`MotionAction`] are always built; `PointerCoords`,
//! `Scroll`, `ScrollSource` and the `MotionInput` trait use
//! `hypertk_core::geom::Point` and need the `toolkit` feature (layer A stays
//! free of layer-B crates without it).

use std::ops::BitOr;
#[cfg(feature = "toolkit")]
use std::time::Duration;

#[cfg(feature = "toolkit")]
use hypertk_core::geom::Point;

/// The kind of device an event comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DeviceClass {
    /// `wl_touch`.
    TouchScreen,
    /// A tablet tool of type pen, brush, pencil or airbrush.
    Stylus,
    /// A tablet tool of type eraser.
    Eraser,
    /// `wl_pointer` with wheel axis sources (or no axis seen yet).
    Mouse,
    /// `wl_pointer` with finger or continuous axis sources.
    TouchPad,
}

/// A set of device classes (accepted devices of a detector).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct DeviceSet(pub u8);

impl DeviceSet {
    /// No device.
    pub const NONE: DeviceSet = DeviceSet(0);
    /// Every device.
    pub const ALL: DeviceSet = DeviceSet(0x1f);
    /// Touch screen, stylus and eraser: "gestures are touch's".
    pub const TOUCH: DeviceSet = DeviceSet(0x07);
    /// Mouse and touchpad.
    pub const POINTER: DeviceSet = DeviceSet(0x18);

    /// The set of one class.
    pub const fn of(class: DeviceClass) -> DeviceSet {
        DeviceSet(match class {
            DeviceClass::TouchScreen => 0x01,
            DeviceClass::Stylus => 0x02,
            DeviceClass::Eraser => 0x04,
            DeviceClass::Mouse => 0x08,
            DeviceClass::TouchPad => 0x10,
        })
    }

    /// Whether `class` is in the set.
    pub const fn contains(self, class: DeviceClass) -> bool {
        self.0 & DeviceSet::of(class).0 != 0
    }
}

impl BitOr for DeviceSet {
    type Output = DeviceSet;
    fn bitor(self, rhs: DeviceSet) -> DeviceSet {
        DeviceSet(self.0 | rhs.0)
    }
}

/// A button (Android's `BUTTON_*` meanings; evdev codes in comments).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Button {
    /// Left (`BTN_LEFT`), touch contact, stylus tip.
    Primary,
    /// Right (`BTN_RIGHT`).
    Secondary,
    /// Middle (`BTN_MIDDLE`).
    Tertiary,
    /// `BTN_SIDE` / `BTN_BACK`.
    Back,
    /// `BTN_EXTRA` / `BTN_FORWARD`.
    Forward,
    /// Stylus barrel button 1 (`BTN_STYLUS`).
    StylusPrimary,
    /// Stylus barrel button 2 (`BTN_STYLUS2`).
    StylusSecondary,
    /// Any other evdev code.
    Other(u32),
}

impl Button {
    /// The button of an evdev code (`linux/input-event-codes.h`).
    pub fn from_evdev(code: u32) -> Button {
        match code {
            BTN_LEFT => Button::Primary,
            BTN_RIGHT => Button::Secondary,
            BTN_MIDDLE => Button::Tertiary,
            BTN_SIDE | BTN_BACK => Button::Back,
            BTN_EXTRA | BTN_FORWARD => Button::Forward,
            BTN_STYLUS => Button::StylusPrimary,
            BTN_STYLUS2 => Button::StylusSecondary,
            other => Button::Other(other),
        }
    }

    /// The bit of the button in [`Buttons`] (0 for `Other`).
    pub fn bit(self) -> u32 {
        match self {
            Button::Primary => 1,
            Button::Secondary => 2,
            Button::Tertiary => 4,
            Button::Back => 8,
            Button::Forward => 16,
            Button::StylusPrimary => 32,
            Button::StylusSecondary => 64,
            Button::Other(_) => 0,
        }
    }
}

// Button codes from linux/input-event-codes.h.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;
const BTN_FORWARD: u32 = 0x115;
const BTN_BACK: u32 = 0x116;
const BTN_STYLUS: u32 = 0x14b;
const BTN_STYLUS2: u32 = 0x14c;

/// Buttons held, as bits (`Primary` = 1, `Secondary` = 2, `Tertiary` = 4,
/// `Back` = 8, `Forward` = 16, `StylusPrimary` = 32, `StylusSecondary` = 64).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Buttons(pub u32);

impl Buttons {
    /// Whether `button` is held (always false for `Other`).
    pub fn contains(self, button: Button) -> bool {
        button.bit() & self.0 != 0
    }

    /// The set with `button` added (no change for `Other`).
    pub fn with(self, button: Button) -> Buttons {
        Buttons(self.0 | button.bit())
    }

    /// The set with `button` removed.
    pub fn without(self, button: Button) -> Buttons {
        Buttons(self.0 & !button.bit())
    }

    /// Whether no button is held.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// What a motion event reports (Android's `ACTION_*`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MotionAction {
    /// The first pointer went down (touch contact, button press of a
    /// mouse/touchpad with no button held, stylus tip).
    Down,
    /// Another pointer went down (`action_index` names it).
    PointerDown,
    /// Movement while down.
    Move,
    /// A non-last pointer went up (`action_index` names it).
    PointerUp,
    /// The last pointer went up.
    Up,
    /// The gesture was taken away (a parent intercepted, focus left, the
    /// compositor cancelled touch).
    Cancel,
    /// A hovering pointer entered the surface (pointer enter, tool
    /// proximity in).
    HoverEnter,
    /// A hovering pointer moved.
    HoverMove,
    /// A hovering pointer left the surface.
    HoverExit,
    /// Scrolling (`scroll` is set).
    Scroll,
    /// A button other than the first was pressed while down.
    ButtonPress,
    /// A button was released while others stay down.
    ButtonRelease,
}

/// One pointer of a motion event, in surface-local logical pixels.
#[cfg(feature = "toolkit")]
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PointerCoords {
    /// Stable id while the pointer is down (touch id; 0 for mouse and
    /// stylus).
    pub id: i32,
    /// Position.
    pub position: Point,
    /// Pressure 0..=1 (1 for mouse and touch without pressure).
    pub pressure: f32,
    /// Contact major axis in logical pixels (0 when unknown).
    pub size: f32,
    /// Tilt in degrees from the normal, x and y (styluses).
    pub tilt: (f32, f32),
    /// Rotation of the tool in degrees (styluses).
    pub rotation: f32,
    /// Hover distance 0..=1 (styluses).
    pub distance: f32,
}

/// How a scroll was made.
#[cfg(feature = "toolkit")]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScrollSource {
    /// Wheel notches.
    Wheel,
    /// Fingers on a touchpad.
    Finger,
    /// Continuous (trackpoint, button scrolling).
    Continuous,
    /// Horizontal wheel tilt.
    WheelTilt,
}

/// A scroll step (one `wl_pointer.frame`).
#[cfg(feature = "toolkit")]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scroll {
    /// Source.
    pub source: ScrollSource,
    /// Movement in logical pixels (x, y), positive right and down.
    pub delta: Point,
    /// Wheel movement in 1/120 notches (x, y) (`axis_value120`); 0 for
    /// touchpads, so wheels and pixel deltas stay apart.
    pub value120: (i32, i32),
    /// The fingers lifted (`axis_stop`): a fling may start.
    pub stop: bool,
    /// The axes are inverted ("natural scrolling",
    /// `axis_relative_direction`).
    pub inverted: bool,
}

/// A read-only view of a motion event: what the detectors and
/// [`VelocityTracker::add_movement`](crate::velocity::VelocityTracker::add_movement)
/// read. `hypertk_input::MotionEvent` implements it; the provided methods
/// mirror that type's inherent ones.
#[cfg(feature = "toolkit")]
pub trait MotionInput {
    /// What happened.
    fn action(&self) -> MotionAction;
    /// For `PointerDown` and `PointerUp`: the index in [`MotionInput::pointers`].
    fn action_index(&self) -> usize;
    /// The device class.
    fn device(&self) -> DeviceClass;
    /// The event time.
    fn time(&self) -> Duration;
    /// When the gesture's `Down` happened.
    fn down_time(&self) -> Duration;
    /// The pointers (all touches that are down; one for mouse and stylus).
    fn pointers(&self) -> &[PointerCoords];
    /// For button actions: which button.
    fn action_button(&self) -> Option<Button>;
    /// For `Scroll`.
    fn scroll(&self) -> Option<Scroll>;

    /// The position of the first pointer.
    fn position(&self) -> Point {
        self.pointers().first().map_or(Point::ZERO, |p| p.position)
    }

    /// The index of the pointer with `id`.
    fn find_pointer(&self, id: i32) -> Option<usize> {
        self.pointers().iter().position(|p| p.id == id)
    }

    /// The id of the pointer that went down or up (`PointerDown`,
    /// `PointerUp`), else of the first pointer.
    fn action_pointer_id(&self) -> i32 {
        let pointers = self.pointers();
        pointers
            .get(self.action_index())
            .or(pointers.first())
            .map_or(0, |p| p.id)
    }
}
