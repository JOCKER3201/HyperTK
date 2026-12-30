// Ported from libinput 1.31.3 (MIT):
//   src/libinput.h
//   src/libinput.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct libinput *` is `Sp<Libinput>`, `struct libinput_device *` is `Sp<EvdevDevice>`, seats/groups/tools are `Sp`s; `*_ref` clones, `*_unref` drops.
// PORT: an event is `Box<LibinputEvent>` (`libinput_event_destroy` = drop); `libinput_event_get_*_event` return borrowed views.
// PORT: `struct libinput_interface` is the `LibinputInterface` trait; `user_data` is captured by the implementation.
// PORT: the log handler receives the formatted message (no va_list).
// PORT: enums used as bitmasks (send-events modes, accel profiles, click and scroll methods, LEDs) are `u32` constants.
// PORT: functions whose upstream accessor was split into a log-on-wrong-type path return the upstream default on mismatch.

use crate::evdev::{self, EvdevDevice};
use crate::libinput_plugin_system::{
    libinput_plugin_system_destroy, libinput_plugin_system_init,
    libinput_plugin_system_notify_device_added, libinput_plugin_system_notify_device_removed,
};
use crate::libinput_private::*;
use crate::quirks::{
    QlogType, Quirk, Quirks, quirk_get_name, quirks_fetch_for_device, quirks_get_bool,
    quirks_init_subsystem,
};
use crate::timer::{libinput_now, libinput_timer_subsys_destroy, libinput_timer_subsys_init};
use crate::util_bits::bit;
use crate::util_input_event::absinfo_convert_to_mm;
use crate::util_time::{Usec, usec_as_uint64_t, usec_from_uint64_t, usec_is_zero, usec_to_millis};
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, make_shared, make_shared_cyclic};
use std::any::Any;
use std::collections::VecDeque;
use std::os::fd::{AsFd, BorrowedFd, RawFd};
use std::rc::Rc;

// ---------------------------------------------------------------- libinput.h

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LibinputLogPriority {
    Debug = 10,
    Info = 20,
    Error = 30,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputDeviceCapability {
    Keyboard = 0,
    Pointer = 1,
    Touch = 2,
    TabletTool = 3,
    TabletPad = 4,
    Gesture = 5,
    Switch = 6,
}

impl LibinputDeviceCapability {
    /// The capability with the C enum value `raw`, `None` for values that are not a `libinput_device_capability`.
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Keyboard,
            1 => Self::Pointer,
            2 => Self::Touch,
            3 => Self::TabletTool,
            4 => Self::TabletPad,
            5 => Self::Gesture,
            6 => Self::Switch,
            _ => return None,
        })
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputKeyState {
    Released = 0,
    Pressed = 1,
}

pub const LIBINPUT_LED_NUM_LOCK: u32 = 1 << 0;
pub const LIBINPUT_LED_CAPS_LOCK: u32 = 1 << 1;
pub const LIBINPUT_LED_SCROLL_LOCK: u32 = 1 << 2;
pub const LIBINPUT_LED_COMPOSE: u32 = 1 << 3;
pub const LIBINPUT_LED_KANA: u32 = 1 << 4;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LibinputButtonState {
    #[default]
    Released = 0,
    Pressed = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputPointerAxis {
    ScrollVertical = 0,
    ScrollHorizontal = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputPointerAxisSource {
    Wheel = 1,
    Finger,
    Continuous,
    WheelTilt,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputTabletPadRingAxisSource {
    Unknown = 1,
    Finger,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputTabletPadStripAxisSource {
    Unknown = 1,
    Finger,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputTabletToolType {
    Pen = 1,
    Eraser,
    Brush,
    Pencil,
    Airbrush,
    Mouse,
    Lens,
    Totem,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LibinputTabletToolProximityState {
    #[default]
    Out = 0,
    In = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LibinputTabletToolTipState {
    #[default]
    Up = 0,
    Down = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputSwitchState {
    Off = 0,
    On = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputSwitch {
    Lid = 1,
    TabletMode,
    KeypadSlide,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputEventType {
    None = 0,
    DeviceAdded,
    DeviceRemoved,
    KeyboardKey = 300,
    PointerMotion = 400,
    PointerMotionAbsolute,
    PointerButton,
    PointerAxis,
    PointerScrollWheel,
    PointerScrollFinger,
    PointerScrollContinuous,
    TouchDown = 500,
    TouchUp,
    TouchMotion,
    TouchCancel,
    TouchFrame,
    TabletToolAxis = 600,
    TabletToolProximity,
    TabletToolTip,
    TabletToolButton,
    TabletPadButton = 700,
    TabletPadRing,
    TabletPadStrip,
    TabletPadKey,
    TabletPadDial,
    GestureSwipeBegin = 800,
    GestureSwipeUpdate,
    GestureSwipeEnd,
    GesturePinchBegin,
    GesturePinchUpdate,
    GesturePinchEnd,
    GestureHoldBegin,
    GestureHoldEnd,
    SwitchToggle = 900,
}

pub const LIBINPUT_PLUGIN_SYSTEM_FLAG_NONE: u32 = 0;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigStatus {
    Success = 0,
    Unsupported,
    Invalid,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigTapState {
    Disabled,
    Enabled,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigTapButtonMap {
    Lrm,
    Lmr,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigClickfingerButtonMap {
    Lrm,
    Lmr,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigDragState {
    Disabled,
    Enabled,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigDragLockState {
    Disabled,
    /// Also `LIBINPUT_CONFIG_DRAG_LOCK_ENABLED`.
    EnabledTimeout,
    EnabledSticky,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfig3fgDragState {
    Disabled,
    Enabled3fg,
    Enabled4fg,
}

pub const LIBINPUT_CONFIG_SEND_EVENTS_ENABLED: u32 = 0;
pub const LIBINPUT_CONFIG_SEND_EVENTS_DISABLED: u32 = 1 << 0;
pub const LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE: u32 = 1 << 1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigAccelProfile {
    None = 0,
    Flat = 1 << 0,
    Adaptive = 1 << 1,
    Custom = 1 << 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigAccelType {
    Fallback = 0,
    Motion,
    Scroll,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigClickMethod {
    None = 0,
    ButtonAreas = 1 << 0,
    Clickfinger = 1 << 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigMiddleEmulationState {
    Disabled,
    Enabled,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigScrollMethod {
    NoScroll = 0,
    TwoFg = 1 << 0,
    Edge = 1 << 1,
    OnButtonDown = 1 << 2,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputConfigScrollButtonLockState {
    Disabled,
    Enabled,
}

/// `enum libinput_config_dwt_state`.
/// PORT: a newtype over the raw value instead of a closed enum, so `libinput_device_config_dwt_set_enabled` can
/// PORT: reject out-of-range values with `LIBINPUT_CONFIG_STATUS_INVALID` like the C API does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibinputConfigDwtState(pub u32);

#[allow(non_upper_case_globals)]
impl LibinputConfigDwtState {
    pub const Disabled: LibinputConfigDwtState = LibinputConfigDwtState(0);
    pub const Enabled: LibinputConfigDwtState = LibinputConfigDwtState(1);
}

/// `enum libinput_config_dwtp_state`.
/// PORT: a newtype over the raw value for the same reason as `LibinputConfigDwtState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibinputConfigDwtpState(pub u32);

#[allow(non_upper_case_globals)]
impl LibinputConfigDwtpState {
    pub const Disabled: LibinputConfigDwtpState = LibinputConfigDwtpState(0);
    pub const Enabled: LibinputConfigDwtpState = LibinputConfigDwtpState(1);
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LibinputConfigEraserButtonMode {
    #[default]
    Default = 0,
    Button = 1 << 0,
}

/// `struct libinput_config_area_rectangle`
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LibinputConfigAreaRectangle {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

/// `struct libinput_interface`: opening and closing of device nodes.
pub trait LibinputInterface {
    /// Opens `path` with `flags` (`O_*`), returning the fd or a negative errno.
    fn open_restricted(&self, path: &str, flags: i32) -> RawFd;
    fn close_restricted(&self, fd: RawFd);
}

// ---------------------------------------------------------------- events

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyboardEventData {
    pub time: Usec,
    pub key: u32,
    pub seat_key_count: u32,
    pub state: LibinputKeyState,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerEventData {
    pub time: Usec,
    pub delta: NormalizedCoords,
    pub delta_raw: DeviceFloatCoords,
    pub absolute: DeviceCoords,
    pub discrete: DiscreteCoords,
    pub v120: WheelV120,
    pub button: u32,
    pub seat_button_count: u32,
    pub state: LibinputButtonState,
    /// `0` in upstream when unset.
    pub source: Option<LibinputPointerAxisSource>,
    pub axes: u32,
}

impl PointerEventData {
    fn new(time: Usec) -> Self {
        Self {
            time,
            delta: NormalizedCoords::default(),
            delta_raw: DeviceFloatCoords::default(),
            absolute: DeviceCoords::default(),
            discrete: DiscreteCoords::default(),
            v120: WheelV120::default(),
            button: 0,
            seat_button_count: 0,
            state: LibinputButtonState::Released,
            source: None,
            axes: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchEventData {
    pub time: Usec,
    pub slot: i32,
    pub seat_slot: i32,
    pub point: DeviceCoords,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GestureEventData {
    pub time: Usec,
    pub finger_count: i32,
    pub cancelled: i32,
    pub delta: NormalizedCoords,
    pub delta_unaccel: NormalizedCoords,
    pub scale: f64,
    pub angle: f64,
}

#[derive(Clone)]
pub struct TabletToolEventData {
    pub button: u32,
    pub state: LibinputButtonState,
    pub seat_button_count: u32,
    pub time: Usec,
    pub axes: TabletAxes,
    pub changed_axes: [u8; TABLET_TOOL_AXIS_BYTES],
    pub tool: Sp<LibinputTabletTool>,
    pub proximity_state: LibinputTabletToolProximityState,
    pub tip_state: LibinputTabletToolTipState,
    pub abs_x: crate::util_input_event::InputAbsinfo,
    pub abs_y: crate::util_input_event::InputAbsinfo,
}

#[derive(Clone)]
pub struct TabletPadEventData {
    pub mode: u32,
    pub mode_group: Sp<LibinputTabletPadModeGroup>,
    pub time: Usec,
    pub button_number: u32,
    pub button_state: LibinputButtonState,
    pub key_code: u32,
    pub key_state: LibinputKeyState,
    pub dial_v120: f64,
    pub dial_number: i32,
    pub ring_source: LibinputTabletPadRingAxisSource,
    pub ring_position: f64,
    pub ring_number: i32,
    pub strip_source: LibinputTabletPadStripAxisSource,
    pub strip_position: f64,
    pub strip_number: i32,
}

impl TabletPadEventData {
    fn new(time: Usec, mode_group: Sp<LibinputTabletPadModeGroup>) -> Self {
        Self {
            mode: 0,
            mode_group,
            time,
            button_number: 0,
            button_state: LibinputButtonState::Released,
            key_code: 0,
            key_state: LibinputKeyState::Released,
            dial_v120: 0.0,
            dial_number: 0,
            ring_source: LibinputTabletPadRingAxisSource::Unknown,
            ring_position: 0.0,
            ring_number: 0,
            strip_source: LibinputTabletPadStripAxisSource::Unknown,
            strip_position: 0.0,
            strip_number: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchEventData {
    pub time: Usec,
    pub sw: LibinputSwitch,
    pub state: LibinputSwitchState,
}

#[derive(Clone)]
pub enum LibinputEventData {
    DeviceNotify,
    Keyboard(KeyboardEventData),
    Pointer(PointerEventData),
    Touch(TouchEventData),
    Gesture(GestureEventData),
    TabletTool(Box<TabletToolEventData>),
    TabletPad(Box<TabletPadEventData>),
    Switch(SwitchEventData),
}

/// `struct libinput_event` and its subtypes.
#[derive(Clone)]
pub struct LibinputEvent {
    pub type_: LibinputEventType,
    pub device: Sp<EvdevDevice>,
    pub data: LibinputEventData,
}

macro_rules! event_view {
    ($name:ident, $variant:ident, $data:ty) => {
        /// A typed view of a [`LibinputEvent`].
        #[derive(Clone, Copy)]
        pub struct $name<'a> {
            pub base: &'a LibinputEvent,
            pub data: &'a $data,
        }
    };
}

event_view!(LibinputEventKeyboard, Keyboard, KeyboardEventData);
event_view!(LibinputEventPointer, Pointer, PointerEventData);
event_view!(LibinputEventTouch, Touch, TouchEventData);
event_view!(LibinputEventGesture, Gesture, GestureEventData);
event_view!(LibinputEventTabletTool, TabletTool, TabletToolEventData);
event_view!(LibinputEventTabletPad, TabletPad, TabletPadEventData);
event_view!(LibinputEventSwitch, Switch, SwitchEventData);

#[derive(Clone, Copy)]
pub struct LibinputEventDeviceNotify<'a> {
    pub base: &'a LibinputEvent,
}

fn event_type_to_str(type_: LibinputEventType) -> &'static str {
    use LibinputEventType as T;
    match type_ {
        T::DeviceAdded => "LIBINPUT_EVENT_DEVICE_ADDED",
        T::DeviceRemoved => "LIBINPUT_EVENT_DEVICE_REMOVED",
        T::KeyboardKey => "LIBINPUT_EVENT_KEYBOARD_KEY",
        T::PointerMotion => "LIBINPUT_EVENT_POINTER_MOTION",
        T::PointerMotionAbsolute => "LIBINPUT_EVENT_POINTER_MOTION_ABSOLUTE",
        T::PointerButton => "LIBINPUT_EVENT_POINTER_BUTTON",
        T::PointerAxis => "LIBINPUT_EVENT_POINTER_AXIS",
        T::PointerScrollWheel => "LIBINPUT_EVENT_POINTER_SCROLL_WHEEL",
        T::PointerScrollFinger => "LIBINPUT_EVENT_POINTER_SCROLL_FINGER",
        T::PointerScrollContinuous => "LIBINPUT_EVENT_POINTER_SCROLL_CONTINUOUS",
        T::TouchDown => "LIBINPUT_EVENT_TOUCH_DOWN",
        T::TouchUp => "LIBINPUT_EVENT_TOUCH_UP",
        T::TouchMotion => "LIBINPUT_EVENT_TOUCH_MOTION",
        T::TouchCancel => "LIBINPUT_EVENT_TOUCH_CANCEL",
        T::TouchFrame => "LIBINPUT_EVENT_TOUCH_FRAME",
        T::TabletToolAxis => "LIBINPUT_EVENT_TABLET_TOOL_AXIS",
        T::TabletToolProximity => "LIBINPUT_EVENT_TABLET_TOOL_PROXIMITY",
        T::TabletToolTip => "LIBINPUT_EVENT_TABLET_TOOL_TIP",
        T::TabletToolButton => "LIBINPUT_EVENT_TABLET_TOOL_BUTTON",
        T::TabletPadButton => "LIBINPUT_EVENT_TABLET_PAD_BUTTON",
        T::TabletPadRing => "LIBINPUT_EVENT_TABLET_PAD_RING",
        T::TabletPadStrip => "LIBINPUT_EVENT_TABLET_PAD_STRIP",
        T::TabletPadKey => "LIBINPUT_EVENT_TABLET_PAD_KEY",
        T::TabletPadDial => "LIBINPUT_EVENT_TABLET_PAD_DIAL",
        T::GestureSwipeBegin => "LIBINPUT_EVENT_GESTURE_SWIPE_BEGIN",
        T::GestureSwipeUpdate => "LIBINPUT_EVENT_GESTURE_SWIPE_UPDATE",
        T::GestureSwipeEnd => "LIBINPUT_EVENT_GESTURE_SWIPE_END",
        T::GesturePinchBegin => "LIBINPUT_EVENT_GESTURE_PINCH_BEGIN",
        T::GesturePinchUpdate => "LIBINPUT_EVENT_GESTURE_PINCH_UPDATE",
        T::GesturePinchEnd => "LIBINPUT_EVENT_GESTURE_PINCH_END",
        T::GestureHoldBegin => "LIBINPUT_EVENT_GESTURE_HOLD_BEGIN",
        T::GestureHoldEnd => "LIBINPUT_EVENT_GESTURE_HOLD_END",
        T::SwitchToggle => "LIBINPUT_EVENT_SWITCH_TOGGLE",
        T::None => std::process::abort(),
    }
}

fn check_event_type(
    libinput: &Libinput,
    function_name: &str,
    type_in: LibinputEventType,
    permitted: &[LibinputEventType],
) -> bool {
    let rc = permitted.contains(&type_in);
    if !rc {
        let name = event_type_to_str(type_in);
        log_bug_client!(
            libinput,
            "Invalid event type {} ({}) passed to {}()\n",
            name,
            type_in as u32,
            function_name
        );
    }
    rc
}

/// `require_event_type`
fn require_event_type(
    event: &LibinputEvent,
    function_name: &str,
    permitted: &[LibinputEventType],
) -> bool {
    if event.type_ == LibinputEventType::None {
        std::process::abort();
    }
    check_event_type(
        &libinput_event_get_context(event).pin(),
        function_name,
        event.type_,
        permitted,
    )
}

fn default_log_func(_libinput: &Libinput, priority: LibinputLogPriority, message: &str) {
    let prefix = match priority {
        LibinputLogPriority::Debug => "debug",
        LibinputLogPriority::Info => "info",
        LibinputLogPriority::Error => "error",
    };
    eprint!("libinput {prefix}: {message}");
}

pub fn libinput_log_set_priority(libinput: &Libinput, priority: LibinputLogPriority) {
    libinput.log_priority.set(priority);
}

pub fn libinput_log_get_priority(libinput: &Libinput) -> LibinputLogPriority {
    libinput.log_priority.get()
}

pub fn libinput_log_set_handler(libinput: &Libinput, log_handler: Option<LogHandler>) {
    libinput.log_handler.set(log_handler);
}

pub fn libinput_event_get_type(event: &LibinputEvent) -> LibinputEventType {
    event.type_
}

/// The context of the event's device (a `Wp`: the event does not keep the context alive).
pub fn libinput_event_get_context(event: &LibinputEvent) -> Wp<Libinput> {
    event.device.base.seat.pin().libinput.clone()
}

pub fn libinput_event_get_device(event: &LibinputEvent) -> Sp<EvdevDevice> {
    event.device.clone()
}

use LibinputEventType as T;

const POINTER_TYPES: [T; 7] = [
    T::PointerMotion,
    T::PointerMotionAbsolute,
    T::PointerButton,
    T::PointerScrollWheel,
    T::PointerScrollFinger,
    T::PointerScrollContinuous,
    T::PointerAxis,
];
const TOUCH_TYPES: [T; 5] = [
    T::TouchDown,
    T::TouchUp,
    T::TouchMotion,
    T::TouchCancel,
    T::TouchFrame,
];
const GESTURE_TYPES: [T; 8] = [
    T::GestureSwipeBegin,
    T::GestureSwipeUpdate,
    T::GestureSwipeEnd,
    T::GesturePinchBegin,
    T::GesturePinchUpdate,
    T::GesturePinchEnd,
    T::GestureHoldBegin,
    T::GestureHoldEnd,
];
const TABLET_TOOL_TYPES: [T; 4] = [
    T::TabletToolAxis,
    T::TabletToolProximity,
    T::TabletToolTip,
    T::TabletToolButton,
];
const TABLET_PAD_TYPES: [T; 5] = [
    T::TabletPadRing,
    T::TabletPadDial,
    T::TabletPadStrip,
    T::TabletPadButton,
    T::TabletPadKey,
];

pub fn libinput_event_get_pointer_event(event: &LibinputEvent) -> Option<LibinputEventPointer<'_>> {
    if !require_event_type(event, "libinput_event_get_pointer_event", &POINTER_TYPES) {
        return None;
    }
    match &event.data {
        LibinputEventData::Pointer(d) => Some(LibinputEventPointer {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_keyboard_event(
    event: &LibinputEvent,
) -> Option<LibinputEventKeyboard<'_>> {
    if !require_event_type(
        event,
        "libinput_event_get_keyboard_event",
        &[T::KeyboardKey],
    ) {
        return None;
    }
    match &event.data {
        LibinputEventData::Keyboard(d) => Some(LibinputEventKeyboard {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_touch_event(event: &LibinputEvent) -> Option<LibinputEventTouch<'_>> {
    if !require_event_type(event, "libinput_event_get_touch_event", &TOUCH_TYPES) {
        return None;
    }
    match &event.data {
        LibinputEventData::Touch(d) => Some(LibinputEventTouch {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_gesture_event(event: &LibinputEvent) -> Option<LibinputEventGesture<'_>> {
    if !require_event_type(event, "libinput_event_get_gesture_event", &GESTURE_TYPES) {
        return None;
    }
    match &event.data {
        LibinputEventData::Gesture(d) => Some(LibinputEventGesture {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_tablet_tool_event(
    event: &LibinputEvent,
) -> Option<LibinputEventTabletTool<'_>> {
    if !require_event_type(
        event,
        "libinput_event_get_tablet_tool_event",
        &TABLET_TOOL_TYPES,
    ) {
        return None;
    }
    match &event.data {
        LibinputEventData::TabletTool(d) => Some(LibinputEventTabletTool {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_tablet_pad_event(
    event: &LibinputEvent,
) -> Option<LibinputEventTabletPad<'_>> {
    if !require_event_type(
        event,
        "libinput_event_get_tablet_pad_event",
        &TABLET_PAD_TYPES,
    ) {
        return None;
    }
    match &event.data {
        LibinputEventData::TabletPad(d) => Some(LibinputEventTabletPad {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

pub fn libinput_event_get_device_notify_event(
    event: &LibinputEvent,
) -> Option<LibinputEventDeviceNotify<'_>> {
    if !require_event_type(
        event,
        "libinput_event_get_device_notify_event",
        &[T::DeviceAdded, T::DeviceRemoved],
    ) {
        return None;
    }
    Some(LibinputEventDeviceNotify { base: event })
}

pub fn libinput_event_get_switch_event(event: &LibinputEvent) -> Option<LibinputEventSwitch<'_>> {
    if !require_event_type(event, "libinput_event_get_switch_event", &[T::SwitchToggle]) {
        return None;
    }
    match &event.data {
        LibinputEventData::Switch(d) => Some(LibinputEventSwitch {
            base: event,
            data: d,
        }),
        _ => None,
    }
}

macro_rules! require {
    ($ev:expr, $f:literal, $ret:expr, [$($t:ident),+]) => {
        if !require_event_type($ev.base, $f, &[$(T::$t),+]) {
            return $ret;
        }
    };
    ($ev:expr, $f:literal, $ret:expr, $list:expr) => {
        if !require_event_type($ev.base, $f, &$list) {
            return $ret;
        }
    };
}

/// `libinput_event_device_notify_get_base_event`: `None` where upstream returns NULL.
pub fn libinput_event_device_notify_get_base_event(
    event: LibinputEventDeviceNotify<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_device_notify_get_base_event",
        None,
        [DeviceAdded, DeviceRemoved]
    );
    Some(event.base)
}

/// `libinput_event_keyboard_get_base_event`
pub fn libinput_event_keyboard_get_base_event(
    event: LibinputEventKeyboard<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_keyboard_get_base_event",
        None,
        [KeyboardKey]
    );
    Some(event.base)
}

/// `libinput_event_pointer_get_base_event`
pub fn libinput_event_pointer_get_base_event(
    event: LibinputEventPointer<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_pointer_get_base_event",
        None,
        POINTER_TYPES
    );
    Some(event.base)
}

/// `libinput_event_touch_get_base_event`
pub fn libinput_event_touch_get_base_event(
    event: LibinputEventTouch<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_touch_get_base_event",
        None,
        TOUCH_TYPES
    );
    Some(event.base)
}

/// `libinput_event_gesture_get_base_event`
pub fn libinput_event_gesture_get_base_event(
    event: LibinputEventGesture<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_gesture_get_base_event",
        None,
        GESTURE_TYPES
    );
    Some(event.base)
}

/// `libinput_event_tablet_tool_get_base_event`
pub fn libinput_event_tablet_tool_get_base_event(
    event: LibinputEventTabletTool<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_tablet_tool_get_base_event",
        None,
        TABLET_TOOL_TYPES
    );
    Some(event.base)
}

/// `libinput_event_tablet_pad_get_base_event`
pub fn libinput_event_tablet_pad_get_base_event(
    event: LibinputEventTabletPad<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_tablet_pad_get_base_event",
        None,
        TABLET_PAD_TYPES
    );
    Some(event.base)
}

/// `libinput_event_switch_get_base_event`
pub fn libinput_event_switch_get_base_event(
    event: LibinputEventSwitch<'_>,
) -> Option<&LibinputEvent> {
    require!(
        event,
        "libinput_event_switch_get_base_event",
        None,
        [SwitchToggle]
    );
    Some(event.base)
}

pub fn libinput_event_keyboard_get_time(event: LibinputEventKeyboard<'_>) -> u32 {
    require!(event, "libinput_event_keyboard_get_time", 0, [KeyboardKey]);
    usec_to_millis(event.data.time)
}

pub fn libinput_event_keyboard_get_time_usec(event: LibinputEventKeyboard<'_>) -> u64 {
    require!(
        event,
        "libinput_event_keyboard_get_time_usec",
        0,
        [KeyboardKey]
    );
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_keyboard_get_key(event: LibinputEventKeyboard<'_>) -> u32 {
    require!(event, "libinput_event_keyboard_get_key", 0, [KeyboardKey]);
    event.data.key
}

pub fn libinput_event_keyboard_get_key_state(event: LibinputEventKeyboard<'_>) -> LibinputKeyState {
    require!(
        event,
        "libinput_event_keyboard_get_key_state",
        LibinputKeyState::Released,
        [KeyboardKey]
    );
    event.data.state
}

pub fn libinput_event_keyboard_get_seat_key_count(event: LibinputEventKeyboard<'_>) -> u32 {
    require!(
        event,
        "libinput_event_keyboard_get_seat_key_count",
        0,
        [KeyboardKey]
    );
    event.data.seat_key_count
}

pub fn libinput_event_pointer_get_time(event: LibinputEventPointer<'_>) -> u32 {
    require!(event, "libinput_event_pointer_get_time", 0, POINTER_TYPES);
    usec_to_millis(event.data.time)
}

pub fn libinput_event_pointer_get_time_usec(event: LibinputEventPointer<'_>) -> u64 {
    require!(
        event,
        "libinput_event_pointer_get_time_usec",
        0,
        POINTER_TYPES
    );
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_pointer_get_dx(event: LibinputEventPointer<'_>) -> f64 {
    require!(event, "libinput_event_pointer_get_dx", 0.0, [PointerMotion]);
    event.data.delta.x
}

pub fn libinput_event_pointer_get_dy(event: LibinputEventPointer<'_>) -> f64 {
    require!(event, "libinput_event_pointer_get_dy", 0.0, [PointerMotion]);
    event.data.delta.y
}

pub fn libinput_event_pointer_get_dx_unaccelerated(event: LibinputEventPointer<'_>) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_dx_unaccelerated",
        0.0,
        [PointerMotion]
    );
    event.data.delta_raw.x
}

pub fn libinput_event_pointer_get_dy_unaccelerated(event: LibinputEventPointer<'_>) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_dy_unaccelerated",
        0.0,
        [PointerMotion]
    );
    event.data.delta_raw.y
}

pub fn libinput_event_pointer_get_absolute_x(event: LibinputEventPointer<'_>) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_pointer_get_absolute_x",
        0.0,
        [PointerMotionAbsolute]
    );
    absinfo_convert_to_mm(&device.abs.borrow().absinfo_x, event.data.absolute.x as f64)
}

pub fn libinput_event_pointer_get_absolute_y(event: LibinputEventPointer<'_>) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_pointer_get_absolute_y",
        0.0,
        [PointerMotionAbsolute]
    );
    absinfo_convert_to_mm(&device.abs.borrow().absinfo_y, event.data.absolute.y as f64)
}

pub fn libinput_event_pointer_get_absolute_x_transformed(
    event: LibinputEventPointer<'_>,
    width: u32,
) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_pointer_get_absolute_x_transformed",
        0.0,
        [PointerMotionAbsolute]
    );
    evdev::evdev_device_transform_x(device, event.data.absolute.x as f64, width)
}

pub fn libinput_event_pointer_get_absolute_y_transformed(
    event: LibinputEventPointer<'_>,
    height: u32,
) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_pointer_get_absolute_y_transformed",
        0.0,
        [PointerMotionAbsolute]
    );
    evdev::evdev_device_transform_y(device, event.data.absolute.y as f64, height)
}

pub fn libinput_event_pointer_get_button(event: LibinputEventPointer<'_>) -> u32 {
    require!(
        event,
        "libinput_event_pointer_get_button",
        0,
        [PointerButton]
    );
    event.data.button
}

pub fn libinput_event_pointer_get_button_state(
    event: LibinputEventPointer<'_>,
) -> LibinputButtonState {
    require!(
        event,
        "libinput_event_pointer_get_button_state",
        LibinputButtonState::Released,
        [PointerButton]
    );
    event.data.state
}

pub fn libinput_event_pointer_get_seat_button_count(event: LibinputEventPointer<'_>) -> u32 {
    require!(
        event,
        "libinput_event_pointer_get_seat_button_count",
        0,
        [PointerButton]
    );
    event.data.seat_button_count
}

pub fn libinput_event_pointer_has_axis(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> i32 {
    libinput_event_pointer_has_axis_raw(event, axis as i32)
}

// PORT: the C enum argument is an int; this raw-integer entry point holds the body, including upstream's `return 0`
// PORT: for a value that is neither axis. The typed function above cannot receive such a value and delegates here.
pub fn libinput_event_pointer_has_axis_raw(event: LibinputEventPointer<'_>, axis: i32) -> i32 {
    require!(
        event,
        "libinput_event_pointer_has_axis",
        0,
        [
            PointerScrollWheel,
            PointerScrollFinger,
            PointerScrollContinuous,
            PointerAxis
        ]
    );

    if axis == LibinputPointerAxis::ScrollHorizontal as i32
        || axis == LibinputPointerAxis::ScrollVertical as i32
    {
        return (event.data.axes & bit(axis as u32) != 0) as i32;
    }

    0
}

fn pointer_axis_pick(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
    pick: impl Fn(&PointerEventData, bool) -> f64,
) -> f64 {
    let libinput = libinput_event_get_context(event.base).pin();
    let mut value = 0.0;
    if libinput_event_pointer_has_axis(event, axis) == 0 {
        log_bug_client!(libinput, "value requested for unset axis\n");
    } else {
        value = pick(event.data, axis == LibinputPointerAxis::ScrollHorizontal);
    }
    value
}

pub fn libinput_event_pointer_get_axis_value(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_axis_value",
        0.0,
        [PointerAxis]
    );
    pointer_axis_pick(event, axis, |d, h| if h { d.delta.x } else { d.delta.y })
}

pub fn libinput_event_pointer_get_axis_value_discrete(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_axis_value_discrete",
        0.0,
        [PointerAxis]
    );
    pointer_axis_pick(event, axis, |d, h| {
        if h {
            d.discrete.x as f64
        } else {
            d.discrete.y as f64
        }
    })
}

pub fn libinput_event_pointer_get_scroll_value(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_scroll_value",
        0.0,
        [
            PointerScrollWheel,
            PointerScrollFinger,
            PointerScrollContinuous
        ]
    );
    pointer_axis_pick(event, axis, |d, h| if h { d.delta.x } else { d.delta.y })
}

pub fn libinput_event_pointer_get_scroll_value_v120(
    event: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> f64 {
    require!(
        event,
        "libinput_event_pointer_get_scroll_value_v120",
        0.0,
        [PointerScrollWheel]
    );
    pointer_axis_pick(event, axis, |d, h| {
        if h { d.v120.x as f64 } else { d.v120.y as f64 }
    })
}

pub fn libinput_event_pointer_get_axis_source(
    event: LibinputEventPointer<'_>,
) -> Option<LibinputPointerAxisSource> {
    require!(
        event,
        "libinput_event_pointer_get_axis_source",
        None,
        [PointerAxis]
    );
    event.data.source
}

pub fn libinput_event_touch_get_time(event: LibinputEventTouch<'_>) -> u32 {
    require!(event, "libinput_event_touch_get_time", 0, TOUCH_TYPES);
    usec_to_millis(event.data.time)
}

pub fn libinput_event_touch_get_time_usec(event: LibinputEventTouch<'_>) -> u64 {
    require!(event, "libinput_event_touch_get_time_usec", 0, TOUCH_TYPES);
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_touch_get_slot(event: LibinputEventTouch<'_>) -> i32 {
    require!(
        event,
        "libinput_event_touch_get_slot",
        0,
        [TouchDown, TouchUp, TouchMotion, TouchCancel]
    );
    event.data.slot
}

pub fn libinput_event_touch_get_seat_slot(event: LibinputEventTouch<'_>) -> i32 {
    require!(
        event,
        "libinput_event_touch_get_seat_slot",
        0,
        [TouchDown, TouchUp, TouchMotion, TouchCancel]
    );
    event.data.seat_slot
}

pub fn libinput_event_touch_get_x(event: LibinputEventTouch<'_>) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_touch_get_x",
        0.0,
        [TouchDown, TouchMotion]
    );
    absinfo_convert_to_mm(&device.abs.borrow().absinfo_x, event.data.point.x as f64)
}

pub fn libinput_event_touch_get_x_transformed(event: LibinputEventTouch<'_>, width: u32) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_touch_get_x_transformed",
        0.0,
        [TouchDown, TouchMotion]
    );
    evdev::evdev_device_transform_x(device, event.data.point.x as f64, width)
}

pub fn libinput_event_touch_get_y_transformed(event: LibinputEventTouch<'_>, height: u32) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_touch_get_y_transformed",
        0.0,
        [TouchDown, TouchMotion]
    );
    evdev::evdev_device_transform_y(device, event.data.point.y as f64, height)
}

pub fn libinput_event_touch_get_y(event: LibinputEventTouch<'_>) -> f64 {
    let device = &event.base.device;
    require!(
        event,
        "libinput_event_touch_get_y",
        0.0,
        [TouchDown, TouchMotion]
    );
    absinfo_convert_to_mm(&device.abs.borrow().absinfo_y, event.data.point.y as f64)
}

pub fn libinput_event_gesture_get_time(event: LibinputEventGesture<'_>) -> u32 {
    require!(event, "libinput_event_gesture_get_time", 0, GESTURE_TYPES);
    usec_to_millis(event.data.time)
}

pub fn libinput_event_gesture_get_time_usec(event: LibinputEventGesture<'_>) -> u64 {
    require!(
        event,
        "libinput_event_gesture_get_time_usec",
        0,
        GESTURE_TYPES
    );
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_gesture_get_finger_count(event: LibinputEventGesture<'_>) -> i32 {
    require!(
        event,
        "libinput_event_gesture_get_finger_count",
        0,
        GESTURE_TYPES
    );
    event.data.finger_count
}

pub fn libinput_event_gesture_get_cancelled(event: LibinputEventGesture<'_>) -> i32 {
    require!(
        event,
        "libinput_event_gesture_get_cancelled",
        0,
        [GesturePinchEnd, GestureSwipeEnd, GestureHoldEnd]
    );
    event.data.cancelled
}

const GESTURE_DELTA_TYPES: [T; 6] = [
    T::GesturePinchBegin,
    T::GesturePinchUpdate,
    T::GesturePinchEnd,
    T::GestureSwipeBegin,
    T::GestureSwipeUpdate,
    T::GestureSwipeEnd,
];

pub fn libinput_event_gesture_get_dx(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_dx",
        0.0,
        GESTURE_DELTA_TYPES
    );
    event.data.delta.x
}

pub fn libinput_event_gesture_get_dy(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_dy",
        0.0,
        GESTURE_DELTA_TYPES
    );
    event.data.delta.y
}

pub fn libinput_event_gesture_get_dx_unaccelerated(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_dx_unaccelerated",
        0.0,
        GESTURE_DELTA_TYPES
    );
    event.data.delta_unaccel.x
}

pub fn libinput_event_gesture_get_dy_unaccelerated(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_dy_unaccelerated",
        0.0,
        GESTURE_DELTA_TYPES
    );
    event.data.delta_unaccel.y
}

pub fn libinput_event_gesture_get_scale(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_scale",
        0.0,
        [GesturePinchBegin, GesturePinchUpdate, GesturePinchEnd]
    );
    event.data.scale
}

pub fn libinput_event_gesture_get_angle_delta(event: LibinputEventGesture<'_>) -> f64 {
    require!(
        event,
        "libinput_event_gesture_get_angle_delta",
        0.0,
        [GesturePinchBegin, GesturePinchUpdate, GesturePinchEnd]
    );
    event.data.angle
}

pub fn libinput_event_tablet_pad_get_dial_delta_v120(event: LibinputEventTabletPad<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_pad_get_dial_delta_v120",
        0.0,
        [TabletPadDial]
    );
    event.data.dial_v120
}

pub fn libinput_event_tablet_pad_get_dial_number(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_dial_number",
        0,
        [TabletPadDial]
    );
    event.data.dial_number as u32
}

pub fn libinput_event_tablet_pad_get_ring_position(event: LibinputEventTabletPad<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_pad_get_ring_position",
        0.0,
        [TabletPadRing]
    );
    event.data.ring_position
}

pub fn libinput_event_tablet_pad_get_ring_number(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_ring_number",
        0,
        [TabletPadRing]
    );
    event.data.ring_number as u32
}

pub fn libinput_event_tablet_pad_get_ring_source(
    event: LibinputEventTabletPad<'_>,
) -> LibinputTabletPadRingAxisSource {
    require!(
        event,
        "libinput_event_tablet_pad_get_ring_source",
        LibinputTabletPadRingAxisSource::Unknown,
        [TabletPadRing]
    );
    event.data.ring_source
}

pub fn libinput_event_tablet_pad_get_strip_position(event: LibinputEventTabletPad<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_pad_get_strip_position",
        0.0,
        [TabletPadStrip]
    );
    event.data.strip_position
}

pub fn libinput_event_tablet_pad_get_strip_number(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_strip_number",
        0,
        [TabletPadStrip]
    );
    event.data.strip_number as u32
}

pub fn libinput_event_tablet_pad_get_strip_source(
    event: LibinputEventTabletPad<'_>,
) -> LibinputTabletPadStripAxisSource {
    require!(
        event,
        "libinput_event_tablet_pad_get_strip_source",
        LibinputTabletPadStripAxisSource::Unknown,
        [TabletPadStrip]
    );
    event.data.strip_source
}

pub fn libinput_event_tablet_pad_get_button_number(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_button_number",
        0,
        [TabletPadButton]
    );
    event.data.button_number
}

pub fn libinput_event_tablet_pad_get_button_state(
    event: LibinputEventTabletPad<'_>,
) -> LibinputButtonState {
    require!(
        event,
        "libinput_event_tablet_pad_get_button_state",
        LibinputButtonState::Released,
        [TabletPadButton]
    );
    event.data.button_state
}

pub fn libinput_event_tablet_pad_get_key(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_key",
        0,
        [TabletPadKey]
    );
    event.data.key_code
}

pub fn libinput_event_tablet_pad_get_key_state(
    event: LibinputEventTabletPad<'_>,
) -> LibinputKeyState {
    require!(
        event,
        "libinput_event_tablet_pad_get_key_state",
        LibinputKeyState::Released,
        [TabletPadKey]
    );
    event.data.key_state
}

pub fn libinput_event_tablet_pad_get_mode(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_mode",
        0,
        [
            TabletPadRing,
            TabletPadDial,
            TabletPadStrip,
            TabletPadButton
        ]
    );
    event.data.mode
}

pub fn libinput_event_tablet_pad_get_mode_group(
    event: LibinputEventTabletPad<'_>,
) -> Sp<LibinputTabletPadModeGroup> {
    require!(
        event,
        "libinput_event_tablet_pad_get_mode_group",
        Sp::null(),
        [
            TabletPadRing,
            TabletPadDial,
            TabletPadStrip,
            TabletPadButton
        ]
    );
    event.data.mode_group.clone()
}

pub fn libinput_event_tablet_pad_get_time(event: LibinputEventTabletPad<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_pad_get_time",
        0,
        TABLET_PAD_TYPES
    );
    usec_to_millis(event.data.time)
}

pub fn libinput_event_tablet_pad_get_time_usec(event: LibinputEventTabletPad<'_>) -> u64 {
    require!(
        event,
        "libinput_event_tablet_pad_get_time_usec",
        0,
        TABLET_PAD_TYPES
    );
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_switch_get_switch(event: LibinputEventSwitch<'_>) -> LibinputSwitch {
    let _ = require_event_type(
        event.base,
        "libinput_event_switch_get_switch",
        &[T::SwitchToggle],
    );
    event.data.sw
}

pub fn libinput_event_switch_get_switch_state(
    event: LibinputEventSwitch<'_>,
) -> LibinputSwitchState {
    let _ = require_event_type(
        event.base,
        "libinput_event_switch_get_switch_state",
        &[T::SwitchToggle],
    );
    event.data.state
}

pub fn libinput_event_switch_get_time(event: LibinputEventSwitch<'_>) -> u32 {
    require!(event, "libinput_event_switch_get_time", 0, [SwitchToggle]);
    usec_to_millis(event.data.time)
}

pub fn libinput_event_switch_get_time_usec(event: LibinputEventSwitch<'_>) -> u64 {
    require!(
        event,
        "libinput_event_switch_get_time_usec",
        0,
        [SwitchToggle]
    );
    usec_as_uint64_t(event.data.time)
}

// ---------------------------------------------------------------- sources and context

pub fn libinput_add_fd(
    libinput: &Libinput,
    fd: RawFd,
    dispatch: Rc<dyn Fn()>,
) -> Option<Rc<LibinputSource>> {
    let token = libinput.next_source_token.get();
    libinput.next_source_token.set(token + 1);
    let source = Rc::new(LibinputSource {
        dispatch,
        fd: Mut::new(fd),
        token,
    });

    let epoll_fd = libinput.epoll_fd.borrow(); // leaf
    let epfd = epoll_fd.as_ref()?;
    // SAFETY: the caller guarantees `fd` stays open until `libinput_remove_source`.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    if rustix::event::epoll::add(
        epfd,
        borrowed,
        rustix::event::epoll::EventData::new_u64(token),
        rustix::event::epoll::EventFlags::IN,
    )
    .is_err()
    {
        return None;
    }
    drop(epoll_fd);
    libinput.sources.push(source.clone());
    Some(source)
}

pub fn libinput_remove_source(libinput: &Libinput, source: &Rc<LibinputSource>) {
    if let Some(epfd) = libinput.epoll_fd.borrow().as_ref() {
        // SAFETY: the fd is still open; it was registered by `libinput_add_fd`.
        let borrowed = unsafe { BorrowedFd::borrow_raw(source.fd.get()) };
        let _ = rustix::event::epoll::delete(epfd, borrowed);
    }
    source.fd.set(-1);
    libinput.sources.erase_if(|s| Rc::ptr_eq(s, source));
    libinput
        .source_destroy_list
        .borrow_mut()
        .insert(0, source.clone());
}

/// `libinput_init` on a new context: builds the `Sp<Libinput>`.
pub fn libinput_init(
    interface: Rc<dyn LibinputInterface>,
    interface_backend: Rc<dyn LibinputInterfaceBackend>,
    user_data: UserData,
) -> Option<Sp<Libinput>> {
    let epoll_fd = rustix::event::epoll::create(rustix::event::epoll::CreateFlags::CLOEXEC).ok()?;

    let libinput = make_shared_cyclic(|this: &Wp<Libinput>| Libinput {
        self_: Mut::new(this.clone()),
        epoll_fd: Mut::new(Some(epoll_fd)),
        sources: Mut::new(Vec::new()),
        next_source_token: Mut::new(1),
        source_destroy_list: Mut::new(Vec::new()),
        seat_list: Mut::new(Vec::new()),
        timer: LibinputTimerState {
            list: Mut::new(Vec::new()),
            source: Mut::new(None),
            fd: Mut::new(None),
            next_expiry: Mut::new(Usec(0)),
            expiry_in_past_limit: Mut::new(Default::default()),
        },
        events: Mut::new(VecDeque::with_capacity(4)),
        tool_list: Mut::new(Vec::new()),
        interface: Mut::new(Some(interface)),
        interface_backend: Mut::new(Some(interface_backend)),
        log_handler: Mut::new(Some(Rc::new(default_log_func))),
        log_priority: Mut::new(LibinputLogPriority::Error),
        user_data: Mut::new(user_data),
        device_group_list: Mut::new(Vec::new()),
        last_event_time: Mut::new(Usec(0)),
        dispatch_time: Mut::new(Usec(0)),
        quirks_initialized: Mut::new(false),
        quirks: Mut::new(None),
        libwacom: Mut::new(None),
        libwacom_dirs: Mut::new(None),
        plugin_system: libinput_plugin_system_init(),
        take_time_snapshot: Mut::new(0),
    });

    if libinput_timer_subsys_init(&libinput) != 0 {
        return None;
    }

    Some(libinput)
}

/// The system quirks directory (`LIBINPUT_QUIRKS_DIR` at build time).
///
/// PORT: upstream's default is the meson `datadir` of libinput. The data files are
/// PORT: vendored in `crates/libinput/quirks/` and installed by the package under `/usr/share/hypertk/libinput`;
/// PORT: a build can point elsewhere with the `HYPERTK_LIBINPUT_QUIRKS_DIR` environment variable.
pub const LIBINPUT_QUIRKS_DIR: &str = match option_env!("HYPERTK_LIBINPUT_QUIRKS_DIR") {
    Some(dir) => dir,
    None => "/usr/share/hypertk/libinput",
};
/// The local override file (`LIBINPUT_QUIRKS_OVERRIDE_FILE` at build time).
pub const LIBINPUT_QUIRKS_OVERRIDE_FILE: &str = "/etc/libinput/local-overrides.quirks";
pub const HTTP_DOC_LINK: &str = "https://wayland.freedesktop.org/libinput/doc/1.31.3";

pub fn libinput_init_quirks(libinput: &Libinput) {
    if libinput.quirks_initialized.get() {
        return;
    }

    // If we fail, we'll fail next time too
    libinput.quirks_initialized.set(true);

    let (data_path, override_file) = match std::env::var("LIBINPUT_QUIRKS_DIR") {
        Ok(p) => (p, None),
        Err(_) => (
            LIBINPUT_QUIRKS_DIR.to_owned(),
            Some(LIBINPUT_QUIRKS_OVERRIDE_FILE.to_owned()),
        ),
    };

    let this = libinput.self_.get();
    let quirks = quirks_init_subsystem(
        &data_path,
        override_file.as_deref(),
        Rc::new(move |priority, message: &str| {
            if let Some(li) = this.try_pin() {
                crate::libinput_log::log_msg_va(&li, priority, format_args!("{message}"));
            }
        }),
        QlogType::LibinputLogging,
    );
    let Some(quirks) = quirks else {
        log_error!(
            libinput,
            "Failed to load the device quirks from {}{}{}. This will negatively affect device behavior. See {}/device-quirks.html for details.\n",
            data_path,
            if override_file.is_some() { " and " } else { "" },
            override_file.as_deref().unwrap_or(""),
            HTTP_DOC_LINK
        );
        return;
    };

    libinput.quirks.set(Some(quirks));
}

fn libinput_drop_destroyed_sources(libinput: &Libinput) {
    let old = std::mem::take(&mut *libinput.source_destroy_list.borrow_mut());
    drop(old);
}

pub fn libinput_ref(libinput: &Sp<Libinput>) -> Sp<Libinput> {
    libinput.clone()
}

/// Drops a reference. Returns the context while other references exist, null once it was destroyed.
pub fn libinput_unref(libinput: Sp<Libinput>) -> Wp<Libinput> {
    let weak = libinput.downgrade();
    drop(libinput);
    weak
}

impl Object for Libinput {
    /// The teardown of `libinput_unref` when the last reference goes.
    fn destructor(&self) {
        libinput_suspend(self);
        if let Some(backend) = self.interface_backend.get() {
            backend.destroy(self);
        }

        while let Some(event) = libinput_get_event(self) {
            libinput_event_destroy(event);
        }

        let tools = std::mem::take(&mut *self.tool_list.borrow_mut());
        drop(tools);

        libinput_plugin_system_destroy(&self.plugin_system);

        for seat in self.seat_list.snapshot() {
            let Some(seat) = seat.try_pin() else { continue };
            let devices = std::mem::take(&mut *seat.devices_list.borrow_mut());
            drop(devices); // libinput_device_destroy via the last reference
        }

        let groups = std::mem::take(&mut *self.device_group_list.borrow_mut());
        drop(groups);

        libinput_timer_subsys_destroy(self);
        libinput_drop_destroyed_sources(self);
        self.quirks.set(None);
        self.epoll_fd.set(None);
    }
}

pub fn libinput_device_get_quirks(device: &EvdevDevice) -> Option<Rc<Quirks>> {
    let libinput = libinput_device_get_context(device).pin();
    let udev_device = libinput_device_get_udev_device(device)?;
    let ctx = libinput.quirks.get();
    quirks_fetch_for_device(ctx.as_deref(), &udev_device)
}

pub fn libinput_event_destroy(event: Box<LibinputEvent>) {
    // Tablet tool and pad mode group references are dropped with the event.
    drop(event);
}

pub fn open_restricted(libinput: &Libinput, path: &str, flags: i32) -> RawFd {
    match libinput.interface.get() {
        Some(i) => i.open_restricted(path, flags),
        None => -libc_enodev(),
    }
}

pub fn close_restricted(libinput: &Libinput, fd: RawFd) {
    if let Some(i) = libinput.interface.get() {
        i.close_restricted(fd);
    }
}

fn libc_enodev() -> i32 {
    rustix::io::Errno::NODEV.raw_os_error()
}

pub fn ignore_litest_test_suite_device(device: &hypertk_uevent::Device) -> bool {
    std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_none()
        && device.property_value("LIBINPUT_TEST_DEVICE").is_some()
}

pub fn libinput_seat_init(
    libinput: &Libinput,
    physical_name: &str,
    logical_name: &str,
    destroy: LibinputSeatDestroyFunc,
) -> Sp<LibinputSeat> {
    let seat = make_shared(LibinputSeat {
        libinput: libinput.self_.get(),
        devices_list: Mut::new(Vec::new()),
        user_data: Mut::new(None),
        destroy: Mut::new(Some(destroy)),
        physical_name: physical_name.to_owned(),
        logical_name: logical_name.to_owned(),
        slot_map: Mut::new(0),
        button_count: Mut::new(vec![0; KEY_CNT]),
    });
    libinput.seat_list.borrow_mut().insert(0, seat.downgrade());
    seat
}

pub fn libinput_seat_ref(seat: &Sp<LibinputSeat>) -> Sp<LibinputSeat> {
    seat.clone()
}

impl Object for LibinputSeat {
    /// `libinput_seat_destroy`
    fn destructor(&self) {
        if let Some(li) = self.libinput.try_pin() {
            li.seat_list
                .erase_if(|s| s.try_pin().is_none_or(|p| std::ptr::eq(&*p, self)));
        }
        if let Some(destroy) = self.destroy.get() {
            destroy(self);
        }
    }
}

pub fn libinput_seat_unref(seat: Sp<LibinputSeat>) -> Wp<LibinputSeat> {
    let weak = seat.downgrade();
    drop(seat);
    weak
}

pub fn libinput_seat_set_user_data(seat: &LibinputSeat, user_data: UserData) {
    seat.user_data.set(user_data);
}

pub fn libinput_seat_get_user_data(seat: &LibinputSeat) -> UserData {
    seat.user_data.get()
}

pub fn libinput_seat_get_context(seat: &LibinputSeat) -> Wp<Libinput> {
    seat.libinput.clone()
}

pub fn libinput_seat_get_physical_name(seat: &LibinputSeat) -> &str {
    &seat.physical_name
}

pub fn libinput_seat_get_logical_name(seat: &LibinputSeat) -> &str {
    &seat.logical_name
}

pub fn libinput_device_init(device: &LibinputDevice, seat: &Sp<LibinputSeat>) {
    device.seat.set(seat.clone());
    device.event_listeners.clear();
}

pub fn libinput_device_ref(device: &Sp<EvdevDevice>) -> Sp<EvdevDevice> {
    device.clone()
}

/// The body of `libinput_device_destroy`, called from `EvdevDevice`'s destructor.
pub fn libinput_device_destroy(device: &EvdevDevice) {
    assert!(device.base.event_listeners.is_empty());
    evdev::evdev_device_destroy(device);
}

pub fn libinput_device_unref(device: Sp<EvdevDevice>) -> Wp<EvdevDevice> {
    let weak = device.downgrade();
    drop(device);
    weak
}

pub fn libinput_device_disable_feature(
    device: &EvdevDevice,
    feature: crate::libinput_feature::LibinputFeature,
) {
    evdev::evdev_device_disable_feature(device, feature);
}

pub fn libinput_get_fd(libinput: &Libinput) -> RawFd {
    use std::os::fd::AsRawFd;
    libinput
        .epoll_fd
        .borrow()
        .as_ref()
        .map_or(-1, |fd| fd.as_raw_fd())
}

pub fn libinput_dispatch(libinput: &Libinput) -> i32 {
    // Every 10 calls to libinput_dispatch() we take the current time so
    // we can check the delay between our current time and the event
    // timestamps
    let snapshot = libinput.take_time_snapshot.get().wrapping_add(1);
    libinput.take_time_snapshot.set(snapshot);
    if snapshot.is_multiple_of(10) {
        libinput.dispatch_time.set(libinput_now(libinput));
    } else if !usec_is_zero(libinput.dispatch_time.get()) {
        libinput.dispatch_time.set(usec_from_uint64_t(0));
    }

    let mut events: Vec<rustix::event::epoll::Event> = Vec::with_capacity(32);
    {
        let epoll_fd = libinput.epoll_fd.borrow(); // leaf
        let Some(epfd) = epoll_fd.as_ref() else {
            return -libc_enodev();
        };
        if let Err(e) = rustix::event::epoll::wait(
            epfd.as_fd(),
            rustix::buffer::spare_capacity(&mut events),
            Some(&rustix::time::Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        ) {
            return -e.raw_os_error();
        }
    }

    for ev in &events {
        let data = ev.data;
        let token = data.u64();
        let Some(source) = libinput.sources.find(|s| s.token == token) else {
            continue;
        };
        if source.fd.get() == -1 {
            continue;
        }
        (source.dispatch)();
    }

    libinput_drop_destroyed_sources(libinput);
    0
}

pub fn libinput_device_init_event_listener() -> Rc<LibinputEventListener> {
    Rc::new(LibinputEventListener {
        device: Mut::new(Wp::null()),
        notify_func: Mut::new(None),
    })
}

pub fn libinput_device_add_event_listener(
    device: &EvdevDevice,
    listener: &Rc<LibinputEventListener>,
    notify_func: EventListenerNotify,
) {
    listener.notify_func.set(Some(notify_func));
    listener.device.set(device.base.self_.get());
    device
        .base
        .event_listeners
        .borrow_mut()
        .insert(0, listener.clone());
}

pub fn libinput_device_remove_event_listener(listener: &Rc<LibinputEventListener>) {
    if let Some(device) = listener.device.get().try_pin() {
        device
            .base
            .event_listeners
            .erase_if(|l| Rc::ptr_eq(l, listener));
    }
    listener.device.set(Wp::null());
}

pub fn libinput_device_has_model_quirk(device: &EvdevDevice, model_quirk: Quirk) -> bool {
    assert!(quirk_get_name(model_quirk).is_some());
    let mut result = false;
    if let Some(q) = libinput_device_get_quirks(device) {
        if let Some(v) = quirks_get_bool(&q, model_quirk) {
            result = v;
        }
    }
    result
}

pub fn libinput_device_is_virtual(device: &EvdevDevice) -> bool {
    evdev::evdev_device_is_virtual(device)
}

fn update_seat_key_count(seat: &LibinputSeat, keycode: Keycode, state: LibinputKeyState) -> u32 {
    let key = keycode.0;
    assert!(key <= KEY_MAX);
    let mut counts = seat.button_count.borrow_mut(); // leaf
    let count = &mut counts[key as usize];
    match state {
        LibinputKeyState::Pressed => {
            *count += 1;
            *count
        }
        LibinputKeyState::Released => {
            // We might not have received the first PRESSED event.
            if *count == 0 {
                return 0;
            }
            *count -= 1;
            *count
        }
    }
}

fn update_seat_button_count(
    seat: &LibinputSeat,
    button_code: ButtonCode,
    state: LibinputButtonState,
) -> u32 {
    let button = button_code.0;
    assert!(button <= KEY_MAX);
    let mut counts = seat.button_count.borrow_mut(); // leaf
    let count = &mut counts[button as usize];
    match state {
        LibinputButtonState::Pressed => {
            *count += 1;
            *count
        }
        LibinputButtonState::Released => {
            // We might not have received the first PRESSED event.
            if *count == 0 {
                return 0;
            }
            *count -= 1;
            *count
        }
    }
}

fn make_event(
    device: &EvdevDevice,
    type_: LibinputEventType,
    data: LibinputEventData,
) -> Box<LibinputEvent> {
    Box::new(LibinputEvent {
        type_,
        device: device.base.self_.lock(),
        data,
    })
}

fn post_base_event(device: &EvdevDevice, type_: LibinputEventType, data: LibinputEventData) {
    let libinput = device.base.seat.pin().libinput.pin();
    let event = make_event(device, type_, data);
    libinput_post_event(&libinput, event);
}

fn post_device_event(
    device: &EvdevDevice,
    time: Usec,
    type_: LibinputEventType,
    data: LibinputEventData,
) {
    let event = make_event(device, type_, data);
    for listener in device.base.event_listeners.snapshot() {
        if let Some(f) = listener.notify_func.get() {
            f(time, &event);
        }
    }
    let libinput = device.base.seat.pin().libinput.pin();
    libinput_post_event(&libinput, event);
}

pub fn notify_added_device(device: &EvdevDevice) {
    let libinput = device.base.seat.pin().libinput.pin();
    libinput_plugin_system_notify_device_added(&libinput.plugin_system, device);
    post_base_event(device, T::DeviceAdded, LibinputEventData::DeviceNotify);
}

pub fn notify_removed_device(device: &EvdevDevice) {
    let libinput = device.base.seat.pin().libinput.pin();
    libinput_plugin_system_notify_device_removed(&libinput.plugin_system, device);
    post_base_event(device, T::DeviceRemoved, LibinputEventData::DeviceNotify);
}

fn device_has_cap(device: &EvdevDevice, cap: LibinputDeviceCapability) -> bool {
    if libinput_device_has_capability(device, cap) != 0 {
        return true;
    }

    let capability = match cap {
        LibinputDeviceCapability::Pointer => "CAP_POINTER",
        LibinputDeviceCapability::Keyboard => "CAP_KEYBOARD",
        LibinputDeviceCapability::Touch => "CAP_TOUCH",
        LibinputDeviceCapability::Gesture => "CAP_GESTURE",
        LibinputDeviceCapability::TabletTool => "CAP_TABLET_TOOL",
        LibinputDeviceCapability::TabletPad => "CAP_TABLET_PAD",
        LibinputDeviceCapability::Switch => "CAP_SWITCH",
    };

    log_bug_libinput!(
        device.base.seat.pin().libinput.pin(),
        "Event for missing capability {} on device \"{}\"\n",
        capability,
        libinput_device_get_name(device)
    );

    false
}

pub fn keyboard_notify_key(
    device: &EvdevDevice,
    time: Usec,
    keycode: Keycode,
    state: LibinputKeyState,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Keyboard) {
        return;
    }
    let seat_key_count = update_seat_key_count(&device.base.seat.pin(), keycode, state);
    let d = KeyboardEventData {
        time,
        key: keycode.0,
        state,
        seat_key_count,
    };
    post_device_event(device, time, T::KeyboardKey, LibinputEventData::Keyboard(d));
}

pub fn pointer_notify_motion(
    device: &EvdevDevice,
    time: Usec,
    delta: &NormalizedCoords,
    raw: &DeviceFloatCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        delta: *delta,
        delta_raw: *raw,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerMotion,
        LibinputEventData::Pointer(d),
    );
}

pub fn pointer_notify_motion_absolute(device: &EvdevDevice, time: Usec, point: &DeviceCoords) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        absolute: *point,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerMotionAbsolute,
        LibinputEventData::Pointer(d),
    );
}

pub fn pointer_notify_button(
    device: &EvdevDevice,
    time: Usec,
    button: ButtonCode,
    state: LibinputButtonState,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let seat_button_count = update_seat_button_count(&device.base.seat.pin(), button, state);
    let d = PointerEventData {
        button: button.0,
        state,
        seat_button_count,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerButton,
        LibinputEventData::Pointer(d),
    );
}

pub fn pointer_notify_axis_finger(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta: &NormalizedCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        delta: *delta,
        source: Some(LibinputPointerAxisSource::Finger),
        axes,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerScrollFinger,
        LibinputEventData::Pointer(d),
    );
    post_device_event(device, time, T::PointerAxis, LibinputEventData::Pointer(d));
}

pub fn pointer_notify_axis_continuous(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta: &NormalizedCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        delta: *delta,
        source: Some(LibinputPointerAxisSource::Continuous),
        axes,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerScrollContinuous,
        LibinputEventData::Pointer(d),
    );
    post_device_event(device, time, T::PointerAxis, LibinputEventData::Pointer(d));
}

pub fn pointer_notify_axis_legacy_wheel(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta: &NormalizedCoords,
    discrete: &DiscreteCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        delta: *delta,
        source: Some(LibinputPointerAxisSource::Wheel),
        axes,
        discrete: *discrete,
        ..PointerEventData::new(time)
    };
    post_device_event(device, time, T::PointerAxis, LibinputEventData::Pointer(d));
}

pub fn pointer_notify_axis_wheel(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta: &NormalizedCoords,
    v120: &WheelV120,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Pointer) {
        return;
    }
    let d = PointerEventData {
        delta: *delta,
        source: Some(LibinputPointerAxisSource::Wheel),
        axes,
        v120: *v120,
        ..PointerEventData::new(time)
    };
    post_device_event(
        device,
        time,
        T::PointerScrollWheel,
        LibinputEventData::Pointer(d),
    );
    // legacy wheel events are sent separately
}

pub fn touch_notify_touch_down(
    device: &EvdevDevice,
    time: Usec,
    slot: i32,
    seat_slot: i32,
    point: &DeviceCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Touch) {
        return;
    }
    let d = TouchEventData {
        time,
        slot,
        seat_slot,
        point: *point,
    };
    post_device_event(device, time, T::TouchDown, LibinputEventData::Touch(d));
}

pub fn touch_notify_touch_motion(
    device: &EvdevDevice,
    time: Usec,
    slot: i32,
    seat_slot: i32,
    point: &DeviceCoords,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Touch) {
        return;
    }
    let d = TouchEventData {
        time,
        slot,
        seat_slot,
        point: *point,
    };
    post_device_event(device, time, T::TouchMotion, LibinputEventData::Touch(d));
}

pub fn touch_notify_touch_up(device: &EvdevDevice, time: Usec, slot: i32, seat_slot: i32) {
    if !device_has_cap(device, LibinputDeviceCapability::Touch) {
        return;
    }
    let d = TouchEventData {
        time,
        slot,
        seat_slot,
        point: DeviceCoords::default(),
    };
    post_device_event(device, time, T::TouchUp, LibinputEventData::Touch(d));
}

pub fn touch_notify_touch_cancel(device: &EvdevDevice, time: Usec, slot: i32, seat_slot: i32) {
    if !device_has_cap(device, LibinputDeviceCapability::Touch) {
        return;
    }
    let d = TouchEventData {
        time,
        slot,
        seat_slot,
        point: DeviceCoords::default(),
    };
    post_device_event(device, time, T::TouchCancel, LibinputEventData::Touch(d));
}

pub fn touch_notify_frame(device: &EvdevDevice, time: Usec) {
    if !device_has_cap(device, LibinputDeviceCapability::Touch) {
        return;
    }
    let d = TouchEventData {
        time,
        ..Default::default()
    };
    post_device_event(device, time, T::TouchFrame, LibinputEventData::Touch(d));
}

#[allow(clippy::too_many_arguments)]
fn tablet_tool_event(
    time: Usec,
    tool: &Sp<LibinputTabletTool>,
    proximity_state: LibinputTabletToolProximityState,
    tip_state: LibinputTabletToolTipState,
    changed_axes: Option<&[u8; TABLET_TOOL_AXIS_BYTES]>,
    axes: &TabletAxes,
    x: &crate::util_input_event::InputAbsinfo,
    y: &crate::util_input_event::InputAbsinfo,
) -> TabletToolEventData {
    TabletToolEventData {
        button: 0,
        state: LibinputButtonState::Released,
        seat_button_count: 0,
        time,
        axes: *axes,
        changed_axes: changed_axes.copied().unwrap_or_default(),
        tool: tool.clone(),
        proximity_state,
        tip_state,
        abs_x: *x,
        abs_y: *y,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn tablet_notify_axis(
    device: &EvdevDevice,
    time: Usec,
    tool: &Sp<LibinputTabletTool>,
    tip_state: LibinputTabletToolTipState,
    changed_axes: &[u8; TABLET_TOOL_AXIS_BYTES],
    axes: &TabletAxes,
    x: &crate::util_input_event::InputAbsinfo,
    y: &crate::util_input_event::InputAbsinfo,
) {
    let d = tablet_tool_event(
        time,
        tool,
        LibinputTabletToolProximityState::In,
        tip_state,
        Some(changed_axes),
        axes,
        x,
        y,
    );
    post_device_event(
        device,
        time,
        T::TabletToolAxis,
        LibinputEventData::TabletTool(Box::new(d)),
    );
}

#[allow(clippy::too_many_arguments)]
pub fn tablet_notify_proximity(
    device: &EvdevDevice,
    time: Usec,
    tool: &Sp<LibinputTabletTool>,
    proximity_state: LibinputTabletToolProximityState,
    changed_axes: &[u8; TABLET_TOOL_AXIS_BYTES],
    axes: &TabletAxes,
    x: &crate::util_input_event::InputAbsinfo,
    y: &crate::util_input_event::InputAbsinfo,
) {
    let d = tablet_tool_event(
        time,
        tool,
        proximity_state,
        LibinputTabletToolTipState::Up,
        Some(changed_axes),
        axes,
        x,
        y,
    );
    post_device_event(
        device,
        time,
        T::TabletToolProximity,
        LibinputEventData::TabletTool(Box::new(d)),
    );
}

#[allow(clippy::too_many_arguments)]
pub fn tablet_notify_tip(
    device: &EvdevDevice,
    time: Usec,
    tool: &Sp<LibinputTabletTool>,
    tip_state: LibinputTabletToolTipState,
    changed_axes: &[u8; TABLET_TOOL_AXIS_BYTES],
    axes: &TabletAxes,
    x: &crate::util_input_event::InputAbsinfo,
    y: &crate::util_input_event::InputAbsinfo,
) {
    let d = tablet_tool_event(
        time,
        tool,
        LibinputTabletToolProximityState::In,
        tip_state,
        Some(changed_axes),
        axes,
        x,
        y,
    );
    post_device_event(
        device,
        time,
        T::TabletToolTip,
        LibinputEventData::TabletTool(Box::new(d)),
    );
}

#[allow(clippy::too_many_arguments)]
pub fn tablet_notify_button(
    device: &EvdevDevice,
    time: Usec,
    tool: &Sp<LibinputTabletTool>,
    tip_state: LibinputTabletToolTipState,
    axes: &TabletAxes,
    button: ButtonCode,
    state: LibinputButtonState,
    x: &crate::util_input_event::InputAbsinfo,
    y: &crate::util_input_event::InputAbsinfo,
) {
    let seat_button_count = update_seat_button_count(&device.base.seat.pin(), button, state);
    let mut d = tablet_tool_event(
        time,
        tool,
        LibinputTabletToolProximityState::In,
        tip_state,
        None,
        axes,
        x,
        y,
    );
    d.button = button.0;
    d.state = state;
    d.seat_button_count = seat_button_count;
    post_device_event(
        device,
        time,
        T::TabletToolButton,
        LibinputEventData::TabletTool(Box::new(d)),
    );
}

pub fn tablet_pad_notify_button(
    device: &EvdevDevice,
    time: Usec,
    button: PadButton,
    state: LibinputButtonState,
    group: &Sp<LibinputTabletPadModeGroup>,
) {
    let mode = libinput_tablet_pad_mode_group_get_mode(group);
    let mut d = TabletPadEventData::new(time, group.clone());
    d.button_number = button.0;
    d.button_state = state;
    d.mode = mode;
    post_device_event(
        device,
        time,
        T::TabletPadButton,
        LibinputEventData::TabletPad(Box::new(d)),
    );
}

pub fn tablet_pad_notify_dial(
    device: &EvdevDevice,
    time: Usec,
    number: u32,
    value: f64,
    group: &Sp<LibinputTabletPadModeGroup>,
) {
    let mode = libinput_tablet_pad_mode_group_get_mode(group);
    let mut d = TabletPadEventData::new(time, group.clone());
    d.dial_number = number as i32;
    d.dial_v120 = value;
    d.mode = mode;
    post_device_event(
        device,
        time,
        T::TabletPadDial,
        LibinputEventData::TabletPad(Box::new(d)),
    );
}

pub fn tablet_pad_notify_ring(
    device: &EvdevDevice,
    time: Usec,
    number: u32,
    value: f64,
    source: LibinputTabletPadRingAxisSource,
    group: &Sp<LibinputTabletPadModeGroup>,
) {
    let mode = libinput_tablet_pad_mode_group_get_mode(group);
    let mut d = TabletPadEventData::new(time, group.clone());
    d.ring_number = number as i32;
    d.ring_position = value;
    d.ring_source = source;
    d.mode = mode;
    post_device_event(
        device,
        time,
        T::TabletPadRing,
        LibinputEventData::TabletPad(Box::new(d)),
    );
}

pub fn tablet_pad_notify_strip(
    device: &EvdevDevice,
    time: Usec,
    number: u32,
    value: f64,
    source: LibinputTabletPadStripAxisSource,
    group: &Sp<LibinputTabletPadModeGroup>,
) {
    let mode = libinput_tablet_pad_mode_group_get_mode(group);
    let mut d = TabletPadEventData::new(time, group.clone());
    d.strip_number = number as i32;
    d.strip_position = value;
    d.strip_source = source;
    d.mode = mode;
    post_device_event(
        device,
        time,
        T::TabletPadStrip,
        LibinputEventData::TabletPad(Box::new(d)),
    );
}

pub fn tablet_pad_notify_key(device: &EvdevDevice, time: Usec, key: i32, state: LibinputKeyState) {
    let mut d = TabletPadEventData::new(time, Sp::null());
    d.key_code = key as u32;
    d.key_state = state;
    post_device_event(
        device,
        time,
        T::TabletPadKey,
        LibinputEventData::TabletPad(Box::new(d)),
    );
}

#[allow(clippy::too_many_arguments)]
fn gesture_notify(
    device: &EvdevDevice,
    time: Usec,
    type_: LibinputEventType,
    finger_count: i32,
    cancelled: bool,
    delta: &NormalizedCoords,
    unaccel: &NormalizedCoords,
    scale: f64,
    angle: f64,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Gesture) {
        return;
    }
    let d = GestureEventData {
        time,
        finger_count,
        cancelled: cancelled as i32,
        delta: *delta,
        delta_unaccel: *unaccel,
        scale,
        angle,
    };
    post_device_event(device, time, type_, LibinputEventData::Gesture(d));
}

pub fn gesture_notify_swipe(
    device: &EvdevDevice,
    time: Usec,
    type_: LibinputEventType,
    finger_count: i32,
    delta: &NormalizedCoords,
    unaccel: &NormalizedCoords,
) {
    gesture_notify(
        device,
        time,
        type_,
        finger_count,
        false,
        delta,
        unaccel,
        0.0,
        0.0,
    );
}

pub fn gesture_notify_swipe_end(
    device: &EvdevDevice,
    time: Usec,
    finger_count: i32,
    cancelled: bool,
) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };
    gesture_notify(
        device,
        time,
        T::GestureSwipeEnd,
        finger_count,
        cancelled,
        &zero,
        &zero,
        0.0,
        0.0,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn gesture_notify_pinch(
    device: &EvdevDevice,
    time: Usec,
    type_: LibinputEventType,
    finger_count: i32,
    delta: &NormalizedCoords,
    unaccel: &NormalizedCoords,
    scale: f64,
    angle: f64,
) {
    gesture_notify(
        device,
        time,
        type_,
        finger_count,
        false,
        delta,
        unaccel,
        scale,
        angle,
    );
}

pub fn gesture_notify_pinch_end(
    device: &EvdevDevice,
    time: Usec,
    finger_count: i32,
    scale: f64,
    cancelled: bool,
) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };
    gesture_notify(
        device,
        time,
        T::GesturePinchEnd,
        finger_count,
        cancelled,
        &zero,
        &zero,
        scale,
        0.0,
    );
}

pub fn gesture_notify_hold_begin(device: &EvdevDevice, time: Usec, finger_count: i32) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };
    gesture_notify(
        device,
        time,
        T::GestureHoldBegin,
        finger_count,
        false,
        &zero,
        &zero,
        0.0,
        0.0,
    );
}

pub fn gesture_notify_hold_end(
    device: &EvdevDevice,
    time: Usec,
    finger_count: i32,
    cancelled: bool,
) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };
    gesture_notify(
        device,
        time,
        T::GestureHoldEnd,
        finger_count,
        cancelled,
        &zero,
        &zero,
        0.0,
        0.0,
    );
}

pub fn switch_notify_toggle(
    device: &EvdevDevice,
    time: Usec,
    sw: LibinputSwitch,
    state: LibinputSwitchState,
) {
    if !device_has_cap(device, LibinputDeviceCapability::Switch) {
        return;
    }
    let d = SwitchEventData { time, sw, state };
    post_device_event(device, time, T::SwitchToggle, LibinputEventData::Switch(d));
}

/// `libinput_print_queued_event` (`_unused_` upstream: called only with EVENT_DEBUGGING).
#[cfg_attr(not(feature = "internal-event-debugging"), allow(dead_code))]
fn libinput_print_queued_event(libinput: &Libinput, event: &LibinputEvent) {
    let opts = crate::util_libinput::LibinputPrintOptions {
        show_keycodes: false,
        ..Default::default()
    };
    let event_str = crate::util_libinput::libinput_event_to_str(event, 0, Some(&opts));
    log_debug!(libinput, "Queuing {}\n", event_str);
}

fn libinput_post_event(libinput: &Libinput, event: Box<LibinputEvent>) {
    #[cfg(feature = "internal-event-debugging")]
    libinput_print_queued_event(libinput, &event);

    // PORT: the ring buffer is a VecDeque; the device reference is held by the event's `Sp`.
    libinput.events.borrow_mut().push_back(event);
}

pub fn libinput_get_event(libinput: &Libinput) -> Option<Box<LibinputEvent>> {
    libinput.events.borrow_mut().pop_front()
}

pub fn libinput_next_event_type(libinput: &Libinput) -> LibinputEventType {
    libinput
        .events
        .borrow()
        .front()
        .map_or(T::None, |e| e.type_)
}

pub fn libinput_set_user_data(libinput: &Libinput, user_data: UserData) {
    libinput.user_data.set(user_data);
}

pub fn libinput_get_user_data(libinput: &Libinput) -> UserData {
    libinput.user_data.get()
}

pub fn libinput_resume(libinput: &Libinput) -> i32 {
    match libinput.interface_backend.get() {
        Some(b) => b.resume(libinput),
        None => -1,
    }
}

pub fn libinput_suspend(libinput: &Libinput) {
    if let Some(b) = libinput.interface_backend.get() {
        b.suspend(libinput);
    }
}

pub fn libinput_device_set_user_data(device: &EvdevDevice, user_data: UserData) {
    device.base.user_data.set(user_data);
}

pub fn libinput_device_get_user_data(device: &EvdevDevice) -> UserData {
    device.base.user_data.get()
}

pub fn libinput_device_get_context(device: &EvdevDevice) -> Wp<Libinput> {
    libinput_seat_get_context(&device.base.seat.pin())
}

pub fn libinput_device_get_device_group(device: &EvdevDevice) -> Sp<LibinputDeviceGroup> {
    device.base.group.get()
}

pub fn libinput_device_get_sysname(device: &EvdevDevice) -> String {
    evdev::evdev_device_get_sysname(device)
}

pub fn libinput_device_get_name(device: &EvdevDevice) -> String {
    evdev::evdev_device_get_name(device)
}

pub fn libinput_device_get_id_bustype(device: &EvdevDevice) -> u32 {
    evdev::evdev_device_get_id_bustype(device)
}

pub fn libinput_device_get_id_product(device: &EvdevDevice) -> u32 {
    evdev::evdev_device_get_id_product(device)
}

pub fn libinput_device_get_id_vendor(device: &EvdevDevice) -> u32 {
    evdev::evdev_device_get_id_vendor(device)
}

pub fn libinput_device_get_output_name(device: &EvdevDevice) -> Option<String> {
    evdev::evdev_device_get_output(device)
}

pub fn libinput_device_get_seat(device: &EvdevDevice) -> Sp<LibinputSeat> {
    device.base.seat.get()
}

pub fn libinput_device_set_seat_logical_name(device: &Sp<EvdevDevice>, name: &str) -> i32 {
    let libinput = device.base.seat.pin().libinput.pin();
    match libinput.interface_backend.get() {
        Some(b) => b.device_change_seat(device, name),
        None => -1,
    }
}

pub fn libinput_device_get_udev_device(device: &EvdevDevice) -> Option<hypertk_uevent::Device> {
    evdev::evdev_device_get_udev_device(device)
}

pub fn libinput_device_led_update(device: &EvdevDevice, leds: u32) {
    evdev::evdev_device_led_update(device, leds);
}

pub fn libinput_device_has_capability(
    device: &EvdevDevice,
    capability: LibinputDeviceCapability,
) -> i32 {
    evdev::evdev_device_has_capability(device, capability) as i32
}

/// `libinput_device_has_capability` with the capability as the raw C enum value. Every value that is not a
/// `libinput_device_capability` (-1, 7, 0xffff, ...) answers 0, as `evdev_device_has_capability`'s `default:` does.
// PORT: Rust's `LibinputDeviceCapability` is a closed enum, so this entry point is what the out-of-range C calls use.
pub fn libinput_device_has_capability_raw(device: &EvdevDevice, capability: i32) -> i32 {
    match LibinputDeviceCapability::from_raw(capability) {
        Some(capability) => libinput_device_has_capability(device, capability),
        None => 0,
    }
}

/// Returns `(width, height)` in mm or `None`.
pub fn libinput_device_get_size(device: &EvdevDevice) -> Option<(f64, f64)> {
    evdev::evdev_device_get_size(device)
}

pub fn libinput_device_pointer_has_button(device: &EvdevDevice, code: u32) -> i32 {
    evdev::evdev_device_has_button(device, code)
}

pub fn libinput_device_keyboard_has_key(device: &EvdevDevice, code: u32) -> i32 {
    evdev::evdev_device_has_key(device, code)
}

pub fn libinput_device_touch_get_touch_count(device: &EvdevDevice) -> i32 {
    evdev::evdev_device_get_touch_count(device)
}

pub fn libinput_device_switch_has_switch(device: &EvdevDevice, sw: LibinputSwitch) -> i32 {
    evdev::evdev_device_has_switch(device, sw)
}

pub fn libinput_device_tablet_pad_has_key(device: &EvdevDevice, code: u32) -> i32 {
    crate::evdev_tablet_pad::evdev_device_tablet_pad_has_key(device, code)
}

pub fn libinput_device_tablet_pad_get_num_buttons(device: &EvdevDevice) -> i32 {
    crate::evdev_tablet_pad::evdev_device_tablet_pad_get_num_buttons(device)
}

pub fn libinput_device_tablet_pad_get_num_dials(device: &EvdevDevice) -> i32 {
    crate::evdev_tablet_pad::evdev_device_tablet_pad_get_num_dials(device)
}

pub fn libinput_device_tablet_pad_get_num_rings(device: &EvdevDevice) -> i32 {
    crate::evdev_tablet_pad::evdev_device_tablet_pad_get_num_rings(device)
}

pub fn libinput_device_tablet_pad_get_num_strips(device: &EvdevDevice) -> i32 {
    crate::evdev_tablet_pad::evdev_device_tablet_pad_get_num_strips(device)
}

pub fn libinput_device_tablet_pad_get_num_mode_groups(device: &EvdevDevice) -> i32 {
    crate::evdev_tablet_pad_leds::evdev_device_tablet_pad_get_num_mode_groups(device)
}

pub fn libinput_device_tablet_pad_get_mode_group(
    device: &EvdevDevice,
    index: u32,
) -> Sp<LibinputTabletPadModeGroup> {
    crate::evdev_tablet_pad_leds::evdev_device_tablet_pad_get_mode_group(device, index)
}

pub fn libinput_tablet_pad_mode_group_get_num_modes(group: &LibinputTabletPadModeGroup) -> u32 {
    group.num_modes
}

pub fn libinput_tablet_pad_mode_group_get_mode(group: &LibinputTabletPadModeGroup) -> u32 {
    group.current_mode.get()
}

pub fn libinput_tablet_pad_mode_group_get_index(group: &LibinputTabletPadModeGroup) -> u32 {
    group.index
}

pub fn libinput_tablet_pad_mode_group_has_button(
    group: &LibinputTabletPadModeGroup,
    button: u32,
) -> i32 {
    let device = group.device.pin();
    if button >= libinput_device_tablet_pad_get_num_buttons(&device) as u32 {
        return 0;
    }
    (group.button_mask.get() & bit(button) != 0) as i32
}

pub fn libinput_tablet_pad_mode_group_has_dial(
    group: &LibinputTabletPadModeGroup,
    dial: u32,
) -> i32 {
    let device = group.device.pin();
    if dial >= libinput_device_tablet_pad_get_num_dials(&device) as u32 {
        return 0;
    }
    (group.dial_mask.get() & bit(dial) != 0) as i32
}

pub fn libinput_tablet_pad_mode_group_has_ring(
    group: &LibinputTabletPadModeGroup,
    ring: u32,
) -> i32 {
    let device = group.device.pin();
    if ring >= libinput_device_tablet_pad_get_num_rings(&device) as u32 {
        return 0;
    }
    (group.ring_mask.get() & bit(ring) != 0) as i32
}

pub fn libinput_tablet_pad_mode_group_has_strip(
    group: &LibinputTabletPadModeGroup,
    strip: u32,
) -> i32 {
    let device = group.device.pin();
    if strip >= libinput_device_tablet_pad_get_num_strips(&device) as u32 {
        return 0;
    }
    (group.strip_mask.get() & bit(strip) != 0) as i32
}

pub fn libinput_tablet_pad_mode_group_button_is_toggle(
    group: &LibinputTabletPadModeGroup,
    button: u32,
) -> i32 {
    let device = group.device.pin();
    if button >= libinput_device_tablet_pad_get_num_buttons(&device) as u32 {
        return 0;
    }
    (group.toggle_button_mask.get() & bit(button) != 0) as i32
}

/// `libinput_tablet_pad_mode_group_ref`: a clone of the pointer (the refcount is the pointer's strong count).
pub fn libinput_tablet_pad_mode_group_ref(
    group: &Sp<LibinputTabletPadModeGroup>,
) -> Sp<LibinputTabletPadModeGroup> {
    group.clone()
}

/// `libinput_tablet_pad_mode_group_unref`: drops the reference passed in. Returns the group while other references
/// keep it alive, null when this was the last one (upstream returns NULL after destroying the group).
pub fn libinput_tablet_pad_mode_group_unref(
    group: Sp<LibinputTabletPadModeGroup>,
) -> Sp<LibinputTabletPadModeGroup> {
    assert!(group.strong_ref() > 0);
    if group.strong_ref() > 1 {
        let remaining = group.clone();
        drop(group);
        return remaining;
    }
    drop(group);
    Sp::null()
}

pub fn libinput_tablet_pad_mode_group_set_user_data(
    group: &LibinputTabletPadModeGroup,
    user_data: UserData,
) {
    group.user_data.set(user_data);
}

pub fn libinput_tablet_pad_mode_group_get_user_data(
    group: &LibinputTabletPadModeGroup,
) -> UserData {
    group.user_data.get()
}

pub fn libinput_device_group_create(
    libinput: &Libinput,
    identifier: Option<&str>,
) -> Sp<LibinputDeviceGroup> {
    let group = make_shared(LibinputDeviceGroup {
        user_data: Mut::new(None),
        identifier: identifier.map(str::to_owned),
    });
    libinput
        .device_group_list
        .borrow_mut()
        .insert(0, group.downgrade());
    group
}

/// `libinput_device_group_ref`: a clone of the pointer (the refcount is the pointer's strong count).
pub fn libinput_device_group_ref(group: &Sp<LibinputDeviceGroup>) -> Sp<LibinputDeviceGroup> {
    group.clone()
}

/// `libinput_device_group_unref`: drops the reference passed in. Returns the group while other references keep it
/// alive, null when this was the last one (upstream returns NULL after destroying the group).
pub fn libinput_device_group_unref(group: Sp<LibinputDeviceGroup>) -> Sp<LibinputDeviceGroup> {
    assert!(group.strong_ref() > 0);
    if group.strong_ref() > 1 {
        let remaining = group.clone();
        drop(group);
        return remaining;
    }
    drop(group);
    Sp::null()
}

pub fn libinput_device_group_find_group(
    libinput: &Libinput,
    identifier: Option<&str>,
) -> Sp<LibinputDeviceGroup> {
    let Some(identifier) = identifier else {
        return Sp::null();
    };
    for g in libinput.device_group_list.snapshot() {
        let g = g.lock();
        if g.valid() && g.identifier.as_deref() == Some(identifier) {
            return g;
        }
    }
    Sp::null()
}

pub fn libinput_device_set_device_group(device: &EvdevDevice, group: &Sp<LibinputDeviceGroup>) {
    device.base.group.set(group.clone());
}

pub fn libinput_device_group_set_user_data(group: &LibinputDeviceGroup, user_data: UserData) {
    group.user_data.set(user_data);
}

pub fn libinput_device_group_get_user_data(group: &LibinputDeviceGroup) -> UserData {
    group.user_data.get()
}

pub fn libinput_config_status_to_str(status: LibinputConfigStatus) -> &'static str {
    libinput_config_status_to_str_raw(status as u32).expect("every typed status has a string")
}

// PORT: the C enum argument is an int and the function returns NULL for a value outside the enum; this raw-integer
// PORT: entry point holds the body and returns `None` for NULL. The typed function above delegates here.
pub fn libinput_config_status_to_str_raw(status: u32) -> Option<&'static str> {
    let mut str = None;

    match status {
        x if x == LibinputConfigStatus::Success as u32 => {
            str = Some("Success");
        }
        x if x == LibinputConfigStatus::Unsupported as u32 => {
            str = Some("Unsupported configuration option");
        }
        x if x == LibinputConfigStatus::Invalid as u32 => {
            str = Some("Invalid argument range");
        }
        _ => {}
    }

    str
}

#[allow(dead_code)]
fn _any_user_data(_: &dyn Any) {}

// ---------------------------------------------------------------- device configuration
// PORT: the typed functions cannot receive an enum value outside the enum, so upstream's `INVALID` range checks live in the
// PORT: `*_raw` raw-integer entry points next to them.

macro_rules! cfg_get {
    ($device:expr, $field:ident) => {
        $device.base.config.$field.get()
    };
}

pub fn libinput_device_config_tap_get_finger_count(device: &EvdevDevice) -> i32 {
    cfg_get!(device, tap).map_or(0, |t| t.count(device))
}

// PORT: the C enum argument is an int; this raw-integer entry point keeps upstream's range check and then calls
// PORT: the typed function, which holds the rest of the body. The typed function cannot receive an invalid value.
pub fn libinput_device_config_tap_set_enabled_raw(
    device: &EvdevDevice,
    enable: i32,
) -> LibinputConfigStatus {
    let enable = match enable {
        x if x == LibinputConfigTapState::Enabled as i32 => LibinputConfigTapState::Enabled,
        x if x == LibinputConfigTapState::Disabled as i32 => LibinputConfigTapState::Disabled,
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_tap_set_enabled(device, enable)
}

pub fn libinput_device_config_tap_set_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigTapState,
) -> LibinputConfigStatus {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return if enable == LibinputConfigTapState::Enabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    cfg_get!(device, tap).unwrap().set_enabled(device, enable)
}

pub fn libinput_device_config_tap_get_enabled(device: &EvdevDevice) -> LibinputConfigTapState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigTapState::Disabled;
    }
    cfg_get!(device, tap).unwrap().get_enabled(device)
}

pub fn libinput_device_config_tap_get_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfigTapState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigTapState::Disabled;
    }
    cfg_get!(device, tap).unwrap().get_default(device)
}

// PORT: raw-integer entry point with upstream's range check, see libinput_device_config_tap_set_enabled_raw.
pub fn libinput_device_config_tap_set_button_map_raw(
    device: &EvdevDevice,
    map: i32,
) -> LibinputConfigStatus {
    let map = match map {
        x if x == LibinputConfigTapButtonMap::Lrm as i32 => LibinputConfigTapButtonMap::Lrm,
        x if x == LibinputConfigTapButtonMap::Lmr as i32 => LibinputConfigTapButtonMap::Lmr,
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_tap_set_button_map(device, map)
}

pub fn libinput_device_config_tap_set_button_map(
    device: &EvdevDevice,
    map: LibinputConfigTapButtonMap,
) -> LibinputConfigStatus {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, tap).unwrap().set_map(device, map)
}

pub fn libinput_device_config_tap_get_button_map(
    device: &EvdevDevice,
) -> LibinputConfigTapButtonMap {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigTapButtonMap::Lrm;
    }
    cfg_get!(device, tap).unwrap().get_map(device)
}

pub fn libinput_device_config_tap_get_default_button_map(
    device: &EvdevDevice,
) -> LibinputConfigTapButtonMap {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigTapButtonMap::Lrm;
    }
    cfg_get!(device, tap).unwrap().get_default_map(device)
}

// PORT: raw-integer entry point with upstream's range check, see libinput_device_config_tap_set_enabled_raw.
pub fn libinput_device_config_tap_set_drag_enabled_raw(
    device: &EvdevDevice,
    enable: i32,
) -> LibinputConfigStatus {
    let enable = match enable {
        x if x == LibinputConfigDragState::Enabled as i32 => LibinputConfigDragState::Enabled,
        x if x == LibinputConfigDragState::Disabled as i32 => LibinputConfigDragState::Disabled,
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_tap_set_drag_enabled(device, enable)
}

pub fn libinput_device_config_tap_set_drag_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigDragState,
) -> LibinputConfigStatus {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return if enable == LibinputConfigDragState::Enabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    cfg_get!(device, tap)
        .unwrap()
        .set_drag_enabled(device, enable)
}

pub fn libinput_device_config_tap_get_drag_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDragState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigDragState::Disabled;
    }
    cfg_get!(device, tap).unwrap().get_drag_enabled(device)
}

pub fn libinput_device_config_tap_get_default_drag_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDragState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigDragState::Disabled;
    }
    cfg_get!(device, tap)
        .unwrap()
        .get_default_drag_enabled(device)
}

// PORT: raw-integer entry point with upstream's range check, see libinput_device_config_tap_set_enabled_raw.
// PORT: LIBINPUT_CONFIG_DRAG_LOCK_ENABLED has the value of ENABLED_TIMEOUT, so it is accepted as that variant.
pub fn libinput_device_config_tap_set_drag_lock_enabled_raw(
    device: &EvdevDevice,
    enable: i32,
) -> LibinputConfigStatus {
    let enable = match enable {
        x if x == LibinputConfigDragLockState::EnabledSticky as i32 => {
            LibinputConfigDragLockState::EnabledSticky
        }
        x if x == LibinputConfigDragLockState::EnabledTimeout as i32 => {
            LibinputConfigDragLockState::EnabledTimeout
        }
        x if x == LibinputConfigDragLockState::Disabled as i32 => {
            LibinputConfigDragLockState::Disabled
        }
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_tap_set_drag_lock_enabled(device, enable)
}

pub fn libinput_device_config_tap_set_drag_lock_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigDragLockState,
) -> LibinputConfigStatus {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return if enable != LibinputConfigDragLockState::Disabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    cfg_get!(device, tap)
        .unwrap()
        .set_draglock_enabled(device, enable)
}

pub fn libinput_device_config_tap_get_drag_lock_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDragLockState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigDragLockState::Disabled;
    }
    cfg_get!(device, tap).unwrap().get_draglock_enabled(device)
}

pub fn libinput_device_config_tap_get_default_drag_lock_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDragLockState {
    if libinput_device_config_tap_get_finger_count(device) == 0 {
        return LibinputConfigDragLockState::Disabled;
    }
    cfg_get!(device, tap)
        .unwrap()
        .get_default_draglock_enabled(device)
}

pub fn libinput_device_config_3fg_drag_get_finger_count(device: &EvdevDevice) -> i32 {
    cfg_get!(device, drag_3fg).map_or(0, |d| d.count(device))
}

pub fn libinput_device_config_3fg_drag_set_enabled(
    device: &EvdevDevice,
    enable: LibinputConfig3fgDragState,
) -> LibinputConfigStatus {
    if libinput_device_config_3fg_drag_get_finger_count(device) < 3 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, drag_3fg)
        .unwrap()
        .set_enabled(device, enable)
}

pub fn libinput_device_config_3fg_drag_get_enabled(
    device: &EvdevDevice,
) -> LibinputConfig3fgDragState {
    if libinput_device_config_3fg_drag_get_finger_count(device) < 3 {
        return LibinputConfig3fgDragState::Disabled;
    }
    cfg_get!(device, drag_3fg).unwrap().get_enabled(device)
}

pub fn libinput_device_config_3fg_drag_get_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfig3fgDragState {
    if libinput_device_config_3fg_drag_get_finger_count(device) < 3 {
        return LibinputConfig3fgDragState::Disabled;
    }
    cfg_get!(device, drag_3fg).unwrap().get_default(device)
}

pub fn libinput_device_config_calibration_has_matrix(device: &EvdevDevice) -> i32 {
    cfg_get!(device, calibration).map_or(0, |c| c.has_matrix(device))
}

pub fn libinput_device_config_calibration_set_matrix(
    device: &EvdevDevice,
    matrix: &[f32; 6],
) -> LibinputConfigStatus {
    if libinput_device_config_calibration_has_matrix(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, calibration)
        .unwrap()
        .set_matrix(device, matrix)
}

pub fn libinput_device_config_calibration_get_matrix(
    device: &EvdevDevice,
    matrix: &mut [f32; 6],
) -> i32 {
    if libinput_device_config_calibration_has_matrix(device) == 0 {
        return 0;
    }
    cfg_get!(device, calibration)
        .unwrap()
        .get_matrix(device, matrix)
}

pub fn libinput_device_config_calibration_get_default_matrix(
    device: &EvdevDevice,
    matrix: &mut [f32; 6],
) -> i32 {
    if libinput_device_config_calibration_has_matrix(device) == 0 {
        return 0;
    }
    cfg_get!(device, calibration)
        .unwrap()
        .get_default_matrix(device, matrix)
}

pub fn libinput_device_config_area_has_rectangle(device: &EvdevDevice) -> i32 {
    cfg_get!(device, area).map_or(0, |a| a.has_rectangle(device))
}

pub fn libinput_device_config_area_set_rectangle(
    device: &EvdevDevice,
    rectangle: &LibinputConfigAreaRectangle,
) -> LibinputConfigStatus {
    if libinput_device_config_area_has_rectangle(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }

    if rectangle.x1 >= rectangle.x2 || rectangle.y1 >= rectangle.y2 {
        return LibinputConfigStatus::Invalid;
    }

    if rectangle.x1 < 0.0 || rectangle.x2 > 1.0 || rectangle.y1 < 0.0 || rectangle.y2 > 1.0 {
        return LibinputConfigStatus::Invalid;
    }

    cfg_get!(device, area)
        .unwrap()
        .set_rectangle(device, rectangle)
}

pub fn libinput_device_config_area_get_rectangle(
    device: &EvdevDevice,
) -> LibinputConfigAreaRectangle {
    let rect = LibinputConfigAreaRectangle {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };

    if libinput_device_config_area_has_rectangle(device) == 0 {
        return rect;
    }

    cfg_get!(device, area).unwrap().get_rectangle(device)
}

pub fn libinput_device_config_area_get_default_rectangle(
    device: &EvdevDevice,
) -> LibinputConfigAreaRectangle {
    let rect = LibinputConfigAreaRectangle {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };

    if libinput_device_config_area_has_rectangle(device) == 0 {
        return rect;
    }

    cfg_get!(device, area)
        .unwrap()
        .get_default_rectangle(device)
}

pub fn libinput_device_config_send_events_get_modes(device: &EvdevDevice) -> u32 {
    let mut modes = LIBINPUT_CONFIG_SEND_EVENTS_ENABLED;
    if let Some(s) = cfg_get!(device, sendevents) {
        modes |= s.get_modes(device);
    }
    modes
}

pub fn libinput_device_config_send_events_set_mode(
    device: &EvdevDevice,
    mode: u32,
) -> LibinputConfigStatus {
    if (libinput_device_config_send_events_get_modes(device) & mode) != mode {
        return LibinputConfigStatus::Unsupported;
    }
    if let Some(s) = cfg_get!(device, sendevents) {
        return s.set_mode(device, mode);
    }
    // mode must be _ENABLED to get here
    LibinputConfigStatus::Success
}

pub fn libinput_device_config_send_events_get_mode(device: &EvdevDevice) -> u32 {
    cfg_get!(device, sendevents).map_or(LIBINPUT_CONFIG_SEND_EVENTS_ENABLED, |s| s.get_mode(device))
}

pub fn libinput_device_config_send_events_get_default_mode(_device: &EvdevDevice) -> u32 {
    LIBINPUT_CONFIG_SEND_EVENTS_ENABLED
}

pub fn libinput_device_config_accel_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, accel).map_or(0, |a| a.available(device))
}

pub fn libinput_device_config_accel_set_speed(
    device: &EvdevDevice,
    speed: f64,
) -> LibinputConfigStatus {
    // Need the negation in case speed is NaN
    if !(-1.0..=1.0).contains(&speed) {
        return LibinputConfigStatus::Invalid;
    }
    if libinput_device_config_accel_is_available(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, accel).unwrap().set_speed(device, speed)
}

pub fn libinput_device_config_accel_get_speed(device: &EvdevDevice) -> f64 {
    if libinput_device_config_accel_is_available(device) == 0 {
        return 0.0;
    }
    cfg_get!(device, accel).unwrap().get_speed(device)
}

pub fn libinput_device_config_accel_get_default_speed(device: &EvdevDevice) -> f64 {
    if libinput_device_config_accel_is_available(device) == 0 {
        return 0.0;
    }
    cfg_get!(device, accel).unwrap().get_default_speed(device)
}

pub fn libinput_device_config_accel_get_profiles(device: &EvdevDevice) -> u32 {
    if libinput_device_config_accel_is_available(device) == 0 {
        return 0;
    }
    cfg_get!(device, accel).unwrap().get_profiles(device)
}

pub fn libinput_device_config_accel_get_profile(
    device: &EvdevDevice,
) -> LibinputConfigAccelProfile {
    if libinput_device_config_accel_is_available(device) == 0 {
        return LibinputConfigAccelProfile::None;
    }
    cfg_get!(device, accel).unwrap().get_profile(device)
}

pub fn libinput_device_config_accel_get_default_profile(
    device: &EvdevDevice,
) -> LibinputConfigAccelProfile {
    if libinput_device_config_accel_is_available(device) == 0 {
        return LibinputConfigAccelProfile::None;
    }
    cfg_get!(device, accel).unwrap().get_default_profile(device)
}

// PORT: the C enum argument is an int; this raw-integer entry point keeps upstream's range check (`None`, `ADAPTIVE + 1`,
// PORT: bit combinations are INVALID) and then calls the typed function, which holds the rest of the body.
pub fn libinput_device_config_accel_set_profile_raw(
    device: &EvdevDevice,
    profile: u32,
) -> LibinputConfigStatus {
    let profile = match profile {
        p if p == LibinputConfigAccelProfile::Flat as u32 => LibinputConfigAccelProfile::Flat,
        p if p == LibinputConfigAccelProfile::Adaptive as u32 => {
            LibinputConfigAccelProfile::Adaptive
        }
        p if p == LibinputConfigAccelProfile::Custom as u32 => LibinputConfigAccelProfile::Custom,
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_accel_set_profile(device, profile)
}

pub fn libinput_device_config_accel_set_profile(
    device: &EvdevDevice,
    profile: LibinputConfigAccelProfile,
) -> LibinputConfigStatus {
    if profile == LibinputConfigAccelProfile::None {
        return LibinputConfigStatus::Invalid;
    }
    if libinput_device_config_accel_is_available(device) == 0
        || (libinput_device_config_accel_get_profiles(device) & profile as u32) == 0
    {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, accel)
        .unwrap()
        .set_profile(device, profile)
}

fn libinput_config_accel_custom_func_create() -> Box<LibinputConfigAccelCustomFunc> {
    let mut points = [0.0; LIBINPUT_ACCEL_NPOINTS_MAX];
    points[0] = 0.0; // default to a flat unaccelerated function
    points[1] = 1.0;
    Box::new(LibinputConfigAccelCustomFunc {
        step: 1.0,
        npoints: 2,
        points,
    })
}

/// `libinput_config_accel_create`: `None` for [`LibinputConfigAccelProfile::None`],
/// where upstream returns NULL.
pub fn libinput_config_accel_create(
    profile: LibinputConfigAccelProfile,
) -> Option<Box<LibinputConfigAccel>> {
    let mut config = Box::new(LibinputConfigAccel {
        profile,
        custom: LibinputConfigAccelCustom::default(),
    });

    match profile {
        LibinputConfigAccelProfile::None => None,
        LibinputConfigAccelProfile::Flat | LibinputConfigAccelProfile::Adaptive => Some(config),
        LibinputConfigAccelProfile::Custom => {
            config.custom.fallback = Some(libinput_config_accel_custom_func_create());
            Some(config)
        }
    }
}

/// `libinput_config_accel_destroy`: dropping the box frees the config and its custom functions.
pub fn libinput_config_accel_destroy(accel_config: Box<LibinputConfigAccel>) {
    drop(accel_config);
}

pub fn libinput_device_config_accel_apply(
    device: &EvdevDevice,
    accel_config: &LibinputConfigAccel,
) -> LibinputConfigStatus {
    let status = libinput_device_config_accel_set_profile(device, accel_config.profile);
    if status != LibinputConfigStatus::Success {
        return status;
    }

    match accel_config.profile {
        LibinputConfigAccelProfile::Flat | LibinputConfigAccelProfile::Adaptive => {
            let speed = libinput_device_config_accel_get_default_speed(device);
            libinput_device_config_accel_set_speed(device, speed)
        }
        LibinputConfigAccelProfile::Custom => cfg_get!(device, accel)
            .unwrap()
            .set_accel_config(device, accel_config),
        LibinputConfigAccelProfile::None => LibinputConfigStatus::Invalid,
    }
}

/// `libinput_config_accel_set_points`: `points` carries `npoints` as its length.
pub fn libinput_config_accel_set_points(
    config: &mut LibinputConfigAccel,
    accel_type: LibinputConfigAccelType,
    step: f64,
    points: &[f64],
) -> LibinputConfigStatus {
    if config.profile != LibinputConfigAccelProfile::Custom {
        return LibinputConfigStatus::Invalid;
    }

    if step <= 0.0 || step > LIBINPUT_ACCEL_STEP_MAX {
        return LibinputConfigStatus::Invalid;
    }

    let npoints = points.len();
    if !(LIBINPUT_ACCEL_NPOINTS_MIN..=LIBINPUT_ACCEL_NPOINTS_MAX).contains(&npoints) {
        return LibinputConfigStatus::Invalid;
    }

    for &point in points {
        if point < LIBINPUT_ACCEL_POINT_MIN_VALUE || point > LIBINPUT_ACCEL_POINT_MAX_VALUE {
            return LibinputConfigStatus::Invalid;
        }
    }

    let mut func = libinput_config_accel_custom_func_create();
    func.step = step;
    func.npoints = npoints;
    func.points[..npoints].copy_from_slice(points);

    match accel_type {
        LibinputConfigAccelType::Fallback => config.custom.fallback = Some(func),
        LibinputConfigAccelType::Motion => config.custom.motion = Some(func),
        LibinputConfigAccelType::Scroll => config.custom.scroll = Some(func),
    }

    LibinputConfigStatus::Success
}

pub fn libinput_device_config_scroll_has_natural_scroll(device: &EvdevDevice) -> i32 {
    cfg_get!(device, natural_scroll).map_or(0, |n| n.has(device))
}

pub fn libinput_device_config_scroll_set_natural_scroll_enabled(
    device: &EvdevDevice,
    enabled: i32,
) -> LibinputConfigStatus {
    if libinput_device_config_scroll_has_natural_scroll(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, natural_scroll)
        .unwrap()
        .set_enabled(device, enabled)
}

pub fn libinput_device_config_scroll_get_natural_scroll_enabled(device: &EvdevDevice) -> i32 {
    if cfg_get!(device, natural_scroll).is_none() {
        return 0;
    }
    cfg_get!(device, natural_scroll)
        .unwrap()
        .get_enabled(device)
}

pub fn libinput_device_config_scroll_get_default_natural_scroll_enabled(
    device: &EvdevDevice,
) -> i32 {
    if cfg_get!(device, natural_scroll).is_none() {
        return 0;
    }
    cfg_get!(device, natural_scroll)
        .unwrap()
        .get_default_enabled(device)
}

pub fn libinput_device_config_left_handed_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, left_handed).map_or(0, |l| l.has(device))
}

pub fn libinput_device_config_left_handed_set(
    device: &EvdevDevice,
    left_handed: i32,
) -> LibinputConfigStatus {
    if libinput_device_config_left_handed_is_available(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, left_handed)
        .unwrap()
        .set(device, left_handed)
}

pub fn libinput_device_config_left_handed_get(device: &EvdevDevice) -> i32 {
    if libinput_device_config_left_handed_is_available(device) == 0 {
        return 0;
    }
    cfg_get!(device, left_handed).unwrap().get(device)
}

pub fn libinput_device_config_left_handed_get_default(device: &EvdevDevice) -> i32 {
    if libinput_device_config_left_handed_is_available(device) == 0 {
        return 0;
    }
    cfg_get!(device, left_handed).unwrap().get_default(device)
}

pub fn libinput_device_config_click_get_methods(device: &EvdevDevice) -> u32 {
    cfg_get!(device, click_method).map_or(0, |c| c.get_methods(device))
}

pub fn libinput_device_config_click_set_method(
    device: &EvdevDevice,
    method: LibinputConfigClickMethod,
) -> LibinputConfigStatus {
    if (libinput_device_config_click_get_methods(device) & method as u32) != method as u32 {
        return LibinputConfigStatus::Unsupported;
    }
    if let Some(c) = cfg_get!(device, click_method) {
        return c.set_method(device, method);
    }
    // method must be _NONE to get here
    LibinputConfigStatus::Success
}

pub fn libinput_device_config_click_get_method(device: &EvdevDevice) -> LibinputConfigClickMethod {
    cfg_get!(device, click_method).map_or(LibinputConfigClickMethod::None, |c| c.get_method(device))
}

pub fn libinput_device_config_click_get_default_method(
    device: &EvdevDevice,
) -> LibinputConfigClickMethod {
    cfg_get!(device, click_method).map_or(LibinputConfigClickMethod::None, |c| {
        c.get_default_method(device)
    })
}

fn has_clickfinger(device: &EvdevDevice) -> bool {
    let cf = LibinputConfigClickMethod::Clickfinger as u32;
    (libinput_device_config_click_get_methods(device) & cf) == cf
}

pub fn libinput_device_config_click_set_clickfinger_button_map(
    device: &EvdevDevice,
    map: LibinputConfigClickfingerButtonMap,
) -> LibinputConfigStatus {
    if !has_clickfinger(device) {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, click_method)
        .unwrap()
        .set_clickfinger_map(device, map)
}

/// Raw-integer entry point of `libinput_device_config_click_set_clickfinger_button_map`. C callers may pass any
/// integer as the enum, and upstream answers a value outside the enum with `LIBINPUT_CONFIG_STATUS_INVALID`
/// before any other check; this keeps that path reachable from Rust.
pub fn libinput_device_config_click_set_clickfinger_button_map_raw(
    device: &EvdevDevice,
    map: u32,
) -> LibinputConfigStatus {
    let map = match map {
        m if m == LibinputConfigClickfingerButtonMap::Lrm as u32 => {
            LibinputConfigClickfingerButtonMap::Lrm
        }
        m if m == LibinputConfigClickfingerButtonMap::Lmr as u32 => {
            LibinputConfigClickfingerButtonMap::Lmr
        }
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_click_set_clickfinger_button_map(device, map)
}

pub fn libinput_device_config_click_get_clickfinger_button_map(
    device: &EvdevDevice,
) -> LibinputConfigClickfingerButtonMap {
    if !has_clickfinger(device) {
        return LibinputConfigClickfingerButtonMap::Lrm;
    }
    cfg_get!(device, click_method)
        .unwrap()
        .get_clickfinger_map(device)
}

pub fn libinput_device_config_click_get_default_clickfinger_button_map(
    device: &EvdevDevice,
) -> LibinputConfigClickfingerButtonMap {
    if !has_clickfinger(device) {
        return LibinputConfigClickfingerButtonMap::Lrm;
    }
    cfg_get!(device, click_method)
        .unwrap()
        .get_default_clickfinger_map(device)
}

pub fn libinput_device_config_middle_emulation_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, middle_emulation).map_or(0, |m| m.available(device))
}

// PORT: the C enum argument is an int; this raw-integer entry point answers a value outside the enum with INVALID, as
// PORT: upstream's `default:` branch does (before any availability check), and otherwise calls the typed function.
pub fn libinput_device_config_middle_emulation_set_enabled_raw(
    device: &EvdevDevice,
    enable: u32,
) -> LibinputConfigStatus {
    let enable = match enable {
        x if x == LibinputConfigMiddleEmulationState::Disabled as u32 => {
            LibinputConfigMiddleEmulationState::Disabled
        }
        x if x == LibinputConfigMiddleEmulationState::Enabled as u32 => {
            LibinputConfigMiddleEmulationState::Enabled
        }
        _ => return LibinputConfigStatus::Invalid,
    };
    libinput_device_config_middle_emulation_set_enabled(device, enable)
}

pub fn libinput_device_config_middle_emulation_set_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigMiddleEmulationState,
) -> LibinputConfigStatus {
    let available = libinput_device_config_middle_emulation_is_available(device);
    if available == 0 {
        return if enable == LibinputConfigMiddleEmulationState::Disabled {
            LibinputConfigStatus::Success
        } else {
            LibinputConfigStatus::Unsupported
        };
    }
    cfg_get!(device, middle_emulation)
        .unwrap()
        .set(device, enable)
}

pub fn libinput_device_config_middle_emulation_get_enabled(
    device: &EvdevDevice,
) -> LibinputConfigMiddleEmulationState {
    if libinput_device_config_middle_emulation_is_available(device) == 0 {
        return LibinputConfigMiddleEmulationState::Disabled;
    }
    cfg_get!(device, middle_emulation).unwrap().get(device)
}

pub fn libinput_device_config_middle_emulation_get_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfigMiddleEmulationState {
    if libinput_device_config_middle_emulation_is_available(device) == 0 {
        return LibinputConfigMiddleEmulationState::Disabled;
    }
    cfg_get!(device, middle_emulation)
        .unwrap()
        .get_default(device)
}

pub fn libinput_device_config_scroll_get_methods(device: &EvdevDevice) -> u32 {
    cfg_get!(device, scroll_method).map_or(0, |s| s.get_methods(device))
}

pub fn libinput_device_config_scroll_set_method(
    device: &EvdevDevice,
    method: LibinputConfigScrollMethod,
) -> LibinputConfigStatus {
    if (libinput_device_config_scroll_get_methods(device) & method as u32) != method as u32 {
        return LibinputConfigStatus::Unsupported;
    }
    if let Some(s) = cfg_get!(device, scroll_method) {
        return s.set_method(device, method);
    }
    // method must be _NO_SCROLL to get here
    LibinputConfigStatus::Success
}

pub fn libinput_device_config_scroll_get_method(
    device: &EvdevDevice,
) -> LibinputConfigScrollMethod {
    cfg_get!(device, scroll_method).map_or(LibinputConfigScrollMethod::NoScroll, |s| {
        s.get_method(device)
    })
}

pub fn libinput_device_config_scroll_get_default_method(
    device: &EvdevDevice,
) -> LibinputConfigScrollMethod {
    cfg_get!(device, scroll_method).map_or(LibinputConfigScrollMethod::NoScroll, |s| {
        s.get_default_method(device)
    })
}

fn has_scroll_on_button(device: &EvdevDevice) -> bool {
    libinput_device_config_scroll_get_methods(device)
        & LibinputConfigScrollMethod::OnButtonDown as u32
        != 0
}

pub fn libinput_device_config_scroll_set_button(
    device: &EvdevDevice,
    button: u32,
) -> LibinputConfigStatus {
    if !has_scroll_on_button(device) {
        return LibinputConfigStatus::Unsupported;
    }
    if button != 0 && libinput_device_pointer_has_button(device, button) <= 0 {
        return LibinputConfigStatus::Invalid;
    }
    cfg_get!(device, scroll_method)
        .unwrap()
        .set_button(device, button)
}

pub fn libinput_device_config_scroll_get_button(device: &EvdevDevice) -> u32 {
    if !has_scroll_on_button(device) {
        return 0;
    }
    cfg_get!(device, scroll_method).unwrap().get_button(device)
}

pub fn libinput_device_config_scroll_get_default_button(device: &EvdevDevice) -> u32 {
    if !has_scroll_on_button(device) {
        return 0;
    }
    cfg_get!(device, scroll_method)
        .unwrap()
        .get_default_button(device)
}

// PORT: the C enum argument is an int; this raw-integer entry point repeats upstream's order (UNSUPPORTED first, then the
// PORT: range check) and otherwise calls the typed function, which holds the rest of the body.
pub fn libinput_device_config_scroll_set_button_lock_raw(
    device: &EvdevDevice,
    state: u32,
) -> LibinputConfigStatus {
    if !has_scroll_on_button(device) {
        return LibinputConfigStatus::Unsupported;
    }

    let state = match state {
        x if x == LibinputConfigScrollButtonLockState::Enabled as u32 => {
            LibinputConfigScrollButtonLockState::Enabled
        }
        x if x == LibinputConfigScrollButtonLockState::Disabled as u32 => {
            LibinputConfigScrollButtonLockState::Disabled
        }
        _ => return LibinputConfigStatus::Invalid,
    };

    libinput_device_config_scroll_set_button_lock(device, state)
}

pub fn libinput_device_config_scroll_set_button_lock(
    device: &EvdevDevice,
    state: LibinputConfigScrollButtonLockState,
) -> LibinputConfigStatus {
    if !has_scroll_on_button(device) {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, scroll_method)
        .unwrap()
        .set_button_lock(device, state)
}

pub fn libinput_device_config_scroll_get_button_lock(
    device: &EvdevDevice,
) -> LibinputConfigScrollButtonLockState {
    if !has_scroll_on_button(device) {
        return LibinputConfigScrollButtonLockState::Disabled;
    }
    cfg_get!(device, scroll_method)
        .unwrap()
        .get_button_lock(device)
}

pub fn libinput_device_config_scroll_get_default_button_lock(
    device: &EvdevDevice,
) -> LibinputConfigScrollButtonLockState {
    if !has_scroll_on_button(device) {
        return LibinputConfigScrollButtonLockState::Disabled;
    }
    cfg_get!(device, scroll_method)
        .unwrap()
        .get_default_button_lock(device)
}

pub fn libinput_device_config_dwt_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, dwt).map_or(0, |d| d.is_available(device))
}

pub fn libinput_device_config_dwt_set_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigDwtState,
) -> LibinputConfigStatus {
    if enable != LibinputConfigDwtState::Enabled && enable != LibinputConfigDwtState::Disabled {
        return LibinputConfigStatus::Invalid;
    }

    if libinput_device_config_dwt_is_available(device) == 0 {
        return if enable == LibinputConfigDwtState::Enabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    cfg_get!(device, dwt).unwrap().set_enabled(device, enable)
}

pub fn libinput_device_config_dwt_get_enabled(device: &EvdevDevice) -> LibinputConfigDwtState {
    if libinput_device_config_dwt_is_available(device) == 0 {
        return LibinputConfigDwtState::Disabled;
    }
    cfg_get!(device, dwt).unwrap().get_enabled(device)
}

pub fn libinput_device_config_dwt_get_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDwtState {
    if libinput_device_config_dwt_is_available(device) == 0 {
        return LibinputConfigDwtState::Disabled;
    }
    cfg_get!(device, dwt).unwrap().get_default_enabled(device)
}

pub fn libinput_device_config_dwt_set_timeout(
    device: &EvdevDevice,
    millis: u32,
) -> LibinputConfigStatus {
    if libinput_device_config_dwt_is_available(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, dwt)
        .unwrap()
        .set_timeout(device, crate::util_time::usec_from_millis(millis))
}

pub fn libinput_device_config_dwt_get_timeout(device: &EvdevDevice) -> u32 {
    if libinput_device_config_dwt_is_available(device) == 0 {
        return 0;
    }
    usec_to_millis(cfg_get!(device, dwt).unwrap().get_timeout(device))
}

pub fn libinput_device_config_dwt_get_default_timeout(device: &EvdevDevice) -> u32 {
    if libinput_device_config_dwt_is_available(device) == 0 {
        return 0;
    }
    usec_to_millis(cfg_get!(device, dwt).unwrap().get_default_timeout(device))
}

pub fn libinput_device_config_dwtp_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, dwtp).map_or(0, |d| d.is_available(device))
}

pub fn libinput_device_config_dwtp_set_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigDwtpState,
) -> LibinputConfigStatus {
    if enable != LibinputConfigDwtpState::Enabled && enable != LibinputConfigDwtpState::Disabled {
        return LibinputConfigStatus::Invalid;
    }

    if libinput_device_config_dwtp_is_available(device) == 0 {
        return if enable == LibinputConfigDwtpState::Enabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    cfg_get!(device, dwtp).unwrap().set_enabled(device, enable)
}

pub fn libinput_device_config_dwtp_get_enabled(device: &EvdevDevice) -> LibinputConfigDwtpState {
    if libinput_device_config_dwtp_is_available(device) == 0 {
        return LibinputConfigDwtpState::Disabled;
    }
    cfg_get!(device, dwtp).unwrap().get_enabled(device)
}

pub fn libinput_device_config_dwtp_get_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfigDwtpState {
    if libinput_device_config_dwtp_is_available(device) == 0 {
        return LibinputConfigDwtpState::Disabled;
    }
    cfg_get!(device, dwtp).unwrap().get_default_enabled(device)
}

pub fn libinput_device_config_dwtp_set_timeout(
    device: &EvdevDevice,
    millis: u32,
) -> LibinputConfigStatus {
    if libinput_device_config_dwtp_is_available(device) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    cfg_get!(device, dwtp)
        .unwrap()
        .set_timeout(device, crate::util_time::usec_from_millis(millis))
}

pub fn libinput_device_config_dwtp_get_timeout(device: &EvdevDevice) -> u32 {
    if libinput_device_config_dwtp_is_available(device) == 0 {
        return 0;
    }
    usec_to_millis(cfg_get!(device, dwtp).unwrap().get_timeout(device))
}

pub fn libinput_device_config_dwtp_get_default_timeout(device: &EvdevDevice) -> u32 {
    if libinput_device_config_dwtp_is_available(device) == 0 {
        return 0;
    }
    usec_to_millis(cfg_get!(device, dwtp).unwrap().get_default_timeout(device))
}

pub fn libinput_device_config_rotation_is_available(device: &EvdevDevice) -> i32 {
    cfg_get!(device, rotation).map_or(0, |r| r.is_available(device))
}

pub fn libinput_device_config_rotation_set_angle(
    device: &EvdevDevice,
    degrees_cw: u32,
) -> LibinputConfigStatus {
    if libinput_device_config_rotation_is_available(device) == 0 {
        return if degrees_cw != 0 {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    if degrees_cw >= 360 {
        return LibinputConfigStatus::Invalid;
    }
    cfg_get!(device, rotation)
        .unwrap()
        .set_angle(device, degrees_cw)
}

pub fn libinput_device_config_rotation_get_angle(device: &EvdevDevice) -> u32 {
    if libinput_device_config_rotation_is_available(device) == 0 {
        return 0;
    }
    cfg_get!(device, rotation).unwrap().get_angle(device)
}

pub fn libinput_device_config_rotation_get_default_angle(device: &EvdevDevice) -> u32 {
    if libinput_device_config_rotation_is_available(device) == 0 {
        return 0;
    }
    cfg_get!(device, rotation)
        .unwrap()
        .get_default_angle(device)
}

// tablet unit: the tablet tool event accessors and the `libinput_tablet_tool_*` API of libinput.c
// (append-only block).

use crate::util_bits::{bit_is_set, bitmask_as_u32};
use crate::util_input_event::absinfo_scale_axis;

macro_rules! tablet_tool_changed_fn {
    ($name:ident, $upstream:literal, $axis:ident) => {
        pub fn $name(event: LibinputEventTabletTool<'_>) -> bool {
            require!(event, $upstream, false, TABLET_TOOL_TYPES);
            bit_is_set(
                &event.data.changed_axes,
                LibinputTabletToolAxis::$axis as usize,
            )
        }
    };
}

tablet_tool_changed_fn!(
    libinput_event_tablet_tool_x_has_changed,
    "libinput_event_tablet_tool_x_has_changed",
    X
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_y_has_changed,
    "libinput_event_tablet_tool_y_has_changed",
    Y
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_pressure_has_changed,
    "libinput_event_tablet_tool_pressure_has_changed",
    Pressure
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_distance_has_changed,
    "libinput_event_tablet_tool_distance_has_changed",
    Distance
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_tilt_x_has_changed,
    "libinput_event_tablet_tool_tilt_x_has_changed",
    TiltX
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_tilt_y_has_changed,
    "libinput_event_tablet_tool_tilt_y_has_changed",
    TiltY
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_rotation_has_changed,
    "libinput_event_tablet_tool_rotation_has_changed",
    RotationZ
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_slider_has_changed,
    "libinput_event_tablet_tool_slider_has_changed",
    Slider
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_size_major_has_changed,
    "libinput_event_tablet_tool_size_major_has_changed",
    SizeMajor
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_size_minor_has_changed,
    "libinput_event_tablet_tool_size_minor_has_changed",
    SizeMinor
);
tablet_tool_changed_fn!(
    libinput_event_tablet_tool_wheel_has_changed,
    "libinput_event_tablet_tool_wheel_has_changed",
    RelWheel
);

pub fn libinput_event_tablet_tool_get_x(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_x",
        0.0,
        TABLET_TOOL_TYPES
    );
    absinfo_convert_to_mm(&event.data.abs_x, event.data.axes.point.x as f64)
}

pub fn libinput_event_tablet_tool_get_y(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_y",
        0.0,
        TABLET_TOOL_TYPES
    );
    absinfo_convert_to_mm(&event.data.abs_y, event.data.axes.point.y as f64)
}

pub fn libinput_event_tablet_tool_get_dx(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_dx",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.delta.x
}

pub fn libinput_event_tablet_tool_get_dy(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_dy",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.delta.y
}

pub fn libinput_event_tablet_tool_get_pressure(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_pressure",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.pressure
}

pub fn libinput_event_tablet_tool_get_distance(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_distance",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.distance
}

pub fn libinput_event_tablet_tool_get_tilt_x(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_tilt_x",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.tilt.x
}

pub fn libinput_event_tablet_tool_get_tilt_y(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_tilt_y",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.tilt.y
}

pub fn libinput_event_tablet_tool_get_rotation(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_rotation",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.rotation
}

pub fn libinput_event_tablet_tool_get_slider_position(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_slider_position",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.slider
}

pub fn libinput_event_tablet_tool_get_size_major(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_size_major",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.size.major
}

pub fn libinput_event_tablet_tool_get_size_minor(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_size_minor",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.size.minor
}

pub fn libinput_event_tablet_tool_get_wheel_delta(event: LibinputEventTabletTool<'_>) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_wheel_delta",
        0.0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.wheel
}

pub fn libinput_event_tablet_tool_get_wheel_delta_discrete(
    event: LibinputEventTabletTool<'_>,
) -> i32 {
    require!(
        event,
        "libinput_event_tablet_tool_get_wheel_delta_discrete",
        0,
        TABLET_TOOL_TYPES
    );
    event.data.axes.wheel_discrete
}

pub fn libinput_event_tablet_tool_get_x_transformed(
    event: LibinputEventTabletTool<'_>,
    width: u32,
) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_x_transformed",
        0.0,
        TABLET_TOOL_TYPES
    );
    absinfo_scale_axis(
        &event.data.abs_x,
        event.data.axes.point.x as f64,
        width as f64,
    )
}

pub fn libinput_event_tablet_tool_get_y_transformed(
    event: LibinputEventTabletTool<'_>,
    height: u32,
) -> f64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_y_transformed",
        0.0,
        TABLET_TOOL_TYPES
    );
    absinfo_scale_axis(
        &event.data.abs_y,
        event.data.axes.point.y as f64,
        height as f64,
    )
}

pub fn libinput_event_tablet_tool_get_tool(
    event: LibinputEventTabletTool<'_>,
) -> Sp<LibinputTabletTool> {
    require!(
        event,
        "libinput_event_tablet_tool_get_tool",
        Sp::null(),
        TABLET_TOOL_TYPES
    );
    event.data.tool.clone()
}

pub fn libinput_event_tablet_tool_get_proximity_state(
    event: LibinputEventTabletTool<'_>,
) -> LibinputTabletToolProximityState {
    require!(
        event,
        "libinput_event_tablet_tool_get_proximity_state",
        LibinputTabletToolProximityState::Out,
        TABLET_TOOL_TYPES
    );
    event.data.proximity_state
}

pub fn libinput_event_tablet_tool_get_tip_state(
    event: LibinputEventTabletTool<'_>,
) -> LibinputTabletToolTipState {
    require!(
        event,
        "libinput_event_tablet_tool_get_tip_state",
        LibinputTabletToolTipState::Up,
        TABLET_TOOL_TYPES
    );
    event.data.tip_state
}

pub fn libinput_event_tablet_tool_get_time(event: LibinputEventTabletTool<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_tool_get_time",
        0,
        TABLET_TOOL_TYPES
    );
    usec_to_millis(event.data.time)
}

pub fn libinput_event_tablet_tool_get_time_usec(event: LibinputEventTabletTool<'_>) -> u64 {
    require!(
        event,
        "libinput_event_tablet_tool_get_time_usec",
        0,
        TABLET_TOOL_TYPES
    );
    usec_as_uint64_t(event.data.time)
}

pub fn libinput_event_tablet_tool_get_button(event: LibinputEventTabletTool<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_tool_get_button",
        0,
        [TabletToolButton]
    );
    event.data.button
}

pub fn libinput_event_tablet_tool_get_button_state(
    event: LibinputEventTabletTool<'_>,
) -> LibinputButtonState {
    require!(
        event,
        "libinput_event_tablet_tool_get_button_state",
        LibinputButtonState::Released,
        [TabletToolButton]
    );
    event.data.state
}

pub fn libinput_event_tablet_tool_get_seat_button_count(event: LibinputEventTabletTool<'_>) -> u32 {
    require!(
        event,
        "libinput_event_tablet_tool_get_seat_button_count",
        0,
        [TabletToolButton]
    );
    event.data.seat_button_count
}

pub fn libinput_tablet_tool_get_type(tool: &LibinputTabletTool) -> LibinputTabletToolType {
    tool.type_
}

pub fn libinput_tablet_tool_get_tool_id(tool: &LibinputTabletTool) -> u32 {
    tool.tool_id
}

/// `libinput_tablet_tool_get_name`: the name libwacom has for the tool, `None` for a tool it does not know and for
/// a generic stylus, which cannot be told apart by its tool id. Without libwacom data every tool has no name.
pub fn libinput_tablet_tool_get_name(tool: &LibinputTabletTool) -> Option<String> {
    let device = tool.last_device.get().try_pin()?;
    let seat = device.base.seat.try_pin()?;
    let libinput = libinput_seat_get_context(&seat).try_pin()?;
    let stylus = crate::libwacom::libinput_libwacom_stylus(&libinput, tool.tool_id)?;
    if stylus.is_generic() {
        return None;
    }
    Some(stylus.name().to_owned())
}

pub fn libinput_tablet_tool_is_unique(tool: &LibinputTabletTool) -> i32 {
    (tool.serial != 0) as i32
}

pub fn libinput_tablet_tool_get_serial(tool: &LibinputTabletTool) -> u32 {
    tool.serial
}

fn tool_has_axis(tool: &LibinputTabletTool, axis: LibinputTabletToolAxis) -> i32 {
    bit_is_set(&tool.axis_caps.borrow()[..], axis as usize) as i32
}

pub fn libinput_tablet_tool_has_pressure(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::Pressure)
}

pub fn libinput_tablet_tool_has_distance(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::Distance)
}

pub fn libinput_tablet_tool_has_tilt(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::TiltX)
}

pub fn libinput_tablet_tool_has_rotation(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::RotationZ)
}

pub fn libinput_tablet_tool_has_slider(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::Slider)
}

pub fn libinput_tablet_tool_has_wheel(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::RelWheel)
}

pub fn libinput_tablet_tool_has_size(tool: &LibinputTabletTool) -> i32 {
    tool_has_axis(tool, LibinputTabletToolAxis::SizeMajor)
}

pub fn libinput_tablet_tool_has_button(tool: &LibinputTabletTool, code: u32) -> i32 {
    // PORT: also guards the array index (upstream reads one byte past the array for code == 8 * size)
    if (code as usize).div_ceil(8) > TABLET_TOOL_BUTTON_BYTES
        || code as usize / 8 >= TABLET_TOOL_BUTTON_BYTES
    {
        return 0;
    }
    bit_is_set(&tool.buttons.borrow()[..], code as usize) as i32
}

pub fn libinput_tablet_tool_set_user_data(tool: &LibinputTabletTool, user_data: UserData) {
    tool.user_data.set(user_data);
}

pub fn libinput_tablet_tool_get_user_data(tool: &LibinputTabletTool) -> UserData {
    tool.user_data.get()
}

/// `libinput_tablet_tool_ref`: a clone of the pointer.
pub fn libinput_tablet_tool_ref(tool: &Sp<LibinputTabletTool>) -> Sp<LibinputTabletTool> {
    tool.clone()
}

/// `libinput_tablet_tool_unref`: dropping the pointer; the lists keep their own references until
/// the owning dispatch or context goes away.
pub fn libinput_tablet_tool_unref(tool: Sp<LibinputTabletTool>) {
    drop(tool);
}

pub fn libinput_tablet_tool_config_pressure_range_is_available(tool: &LibinputTabletTool) -> i32 {
    match tool.config.pressure_range.get() {
        Some(c) => c.is_available(tool),
        None => 0,
    }
}

pub fn libinput_tablet_tool_config_pressure_range_set(
    tool: &LibinputTabletTool,
    minimum: f64,
    maximum: f64,
) -> LibinputConfigStatus {
    if libinput_tablet_tool_config_pressure_range_is_available(tool) == 0 {
        return LibinputConfigStatus::Unsupported;
    }
    if !(0.0..1.0).contains(&minimum) || maximum <= 0.0 || maximum > 1.0 || maximum <= minimum {
        return LibinputConfigStatus::Invalid;
    }
    tool.config
        .pressure_range
        .get()
        .unwrap()
        .set(tool, minimum, maximum)
}

fn tool_pressure_range_get(tool: &LibinputTabletTool) -> (f64, f64) {
    if libinput_tablet_tool_config_pressure_range_is_available(tool) != 0 {
        tool.config.pressure_range.get().unwrap().get(tool)
    } else {
        (0.0, 1.0)
    }
}

fn tool_pressure_range_get_default(tool: &LibinputTabletTool) -> (f64, f64) {
    if libinput_tablet_tool_config_pressure_range_is_available(tool) != 0 {
        tool.config.pressure_range.get().unwrap().get_default(tool)
    } else {
        (0.0, 1.0)
    }
}

pub fn libinput_tablet_tool_config_pressure_range_get_minimum(tool: &LibinputTabletTool) -> f64 {
    tool_pressure_range_get(tool).0
}

pub fn libinput_tablet_tool_config_pressure_range_get_maximum(tool: &LibinputTabletTool) -> f64 {
    tool_pressure_range_get(tool).1
}

pub fn libinput_tablet_tool_config_pressure_range_get_default_minimum(
    tool: &LibinputTabletTool,
) -> f64 {
    tool_pressure_range_get_default(tool).0
}

pub fn libinput_tablet_tool_config_pressure_range_get_default_maximum(
    tool: &LibinputTabletTool,
) -> f64 {
    tool_pressure_range_get_default(tool).1
}

pub fn libinput_tablet_tool_config_eraser_button_get_modes(tool: &LibinputTabletTool) -> u32 {
    match tool.config.eraser_button.get() {
        Some(c) => bitmask_as_u32(c.get_modes(tool)),
        None => 0,
    }
}

pub fn libinput_tablet_tool_config_eraser_button_set_mode(
    tool: &LibinputTabletTool,
    mode: LibinputConfigEraserButtonMode,
) -> LibinputConfigStatus {
    let modes = libinput_tablet_tool_config_eraser_button_get_modes(tool);

    if mode as u32 != 0 && (modes & mode as u32) == 0 {
        return LibinputConfigStatus::Unsupported;
    }

    // PORT: the `default:` Invalid branch of the C switch cannot be reached: the enum has two variants.
    tool.config
        .eraser_button
        .get()
        .unwrap()
        .set_mode(tool, mode)
}

pub fn libinput_tablet_tool_config_eraser_button_get_mode(
    tool: &LibinputTabletTool,
) -> LibinputConfigEraserButtonMode {
    if libinput_tablet_tool_config_eraser_button_get_modes(tool) == 0 {
        return LibinputConfigEraserButtonMode::Default;
    }
    tool.config.eraser_button.get().unwrap().get_mode(tool)
}

pub fn libinput_tablet_tool_config_eraser_button_get_default_mode(
    tool: &LibinputTabletTool,
) -> LibinputConfigEraserButtonMode {
    if libinput_tablet_tool_config_eraser_button_get_modes(tool) == 0 {
        return LibinputConfigEraserButtonMode::Default;
    }
    tool.config
        .eraser_button
        .get()
        .unwrap()
        .get_default_mode(tool)
}

pub fn libinput_tablet_tool_config_eraser_button_set_button(
    tool: &LibinputTabletTool,
    button: u32,
) -> LibinputConfigStatus {
    if libinput_tablet_tool_config_eraser_button_get_modes(tool) == 0 {
        return LibinputConfigStatus::Unsupported;
    }

    let usage = crate::evdev_frame::evdev_usage_from_code(1, button);
    if !crate::evdev_frame::evdev_usage_is_button(usage) {
        return LibinputConfigStatus::Invalid;
    }

    tool.config
        .eraser_button
        .get()
        .unwrap()
        .set_button(tool, button)
}

pub fn libinput_tablet_tool_config_eraser_button_get_button(tool: &LibinputTabletTool) -> u32 {
    if libinput_tablet_tool_config_eraser_button_get_modes(tool) == 0 {
        return 0;
    }
    tool.config.eraser_button.get().unwrap().get_button(tool)
}

pub fn libinput_tablet_tool_config_eraser_button_get_default_button(
    tool: &LibinputTabletTool,
) -> u32 {
    if libinput_tablet_tool_config_eraser_button_get_modes(tool) == 0 {
        return 0;
    }
    tool.config
        .eraser_button
        .get()
        .unwrap()
        .get_default_button(tool)
}
