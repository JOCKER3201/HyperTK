// Ported from libinput 1.31.3 (MIT):
//   src/evdev-mt-touchpad.c
//   src/evdev-mt-touchpad.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct tp_dispatch` is split into `TpDispatch` (the shared handle, held in `Sp` and implementing
// PORT: `EvdevDispatch` as `tp_interface`) and `Tp` (the plain state behind one `RefCell`). Every entry point
// PORT: (frame processing, timers, listeners, config calls) borrows `Tp` once; the internal functions take
// PORT: `&mut Tp` exactly where upstream takes `struct tp_dispatch *`. Touches are addressed by index.
// PORT: The evdev-device services this file needs are reached through the small "evdev glue" section below,
// PORT: which forwards to evdev.rs and filter.rs and lets a bare `Tp` without a device (unit tests) swallow
// PORT: the call.
// PORT: Re-entrancy: evdev.c calls back into the dispatch while `Tp` is borrowed in three places, each handled
// PORT: without a behavior change: `evdev_device_suspend` (called by `tp_suspend`) calls `suspend`, which runs
// PORT: right after `evdev_device_suspend` returns; `evdev_pointer_post_button` calls the left-handed change
// PORT: function, which reads the button state from a copy kept on the handle; and a trackpoint that is also an
// PORT: external mouse reports the forwarded button to `tp_external_mouse_event`, which runs right after the
// PORT: trackpoint's dispatch returns.
// PORT: libevdev queries during initialization go through the `TpEvdev` trait, implemented for hypertk-evdev's
// PORT: `Evdev`.
// PORT: libwacom is read by the `libwacom` module (its data files, no C library) for `tp_requires_rotation`.

// Early returns, late initializations and duplicated branches mirror upstream's statements.
#![allow(
    clippy::needless_late_init,
    clippy::needless_return,
    clippy::if_same_then_else
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hyperwm_utils::impl_castable;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, dynamic_pointer_cast, make_shared_cyclic};

use crate::evdev::{
    EVDEV_DEVICE_GESTURE, EVDEV_DEVICE_POINTER, EVDEV_DEVICE_TABLET, EVDEV_TAG_EXTERNAL_MOUSE,
    EVDEV_TAG_EXTERNAL_TOUCHPAD, EVDEV_TAG_INTERNAL_KEYBOARD, EVDEV_TAG_INTERNAL_TOUCHPAD,
    EVDEV_TAG_KEYBOARD, EVDEV_TAG_LID_SWITCH, EVDEV_TAG_TABLET_MODE_SWITCH,
    EVDEV_TAG_TABLET_TOUCHPAD, EVDEV_TAG_TRACKPOINT, EvdevDevice, EvdevDispatch,
    EvdevDispatchSendevents, EvdevDispatchType, EvdevPairedDevice, evdev_paired_device_destroy,
    evdev_verify_dispatch_type,
};
use crate::evdev_frame::*;
use crate::evdev_mt_touchpad_buttons::*;
use crate::evdev_mt_touchpad_edge_scroll::*;
use crate::evdev_mt_touchpad_gestures::*;
use crate::evdev_mt_touchpad_tap::*;
use crate::evdev_mt_touchpad_thumb::*;
use crate::filter_private::MotionFilter;
use crate::libinput::{
    LIBINPUT_CONFIG_SEND_EVENTS_DISABLED, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
    LIBINPUT_CONFIG_SEND_EVENTS_ENABLED, LibinputButtonState, LibinputConfigAccelProfile,
    LibinputConfigClickMethod, LibinputConfigClickfingerButtonMap, LibinputConfigDragLockState,
    LibinputConfigDwtState, LibinputConfigDwtpState, LibinputConfigScrollMethod,
    LibinputConfigStatus, LibinputConfigTapButtonMap, LibinputEventType, LibinputKeyState,
    LibinputLogPriority, LibinputSwitch, LibinputSwitchState, libinput_device_add_event_listener,
    libinput_device_config_left_handed_get, libinput_device_get_device_group,
    libinput_device_init_event_listener, libinput_device_remove_event_listener,
    libinput_event_get_device, libinput_event_get_keyboard_event, libinput_event_get_switch_event,
    libinput_event_get_type, libinput_event_keyboard_get_key,
    libinput_event_keyboard_get_key_state, libinput_event_switch_get_switch,
    libinput_event_switch_get_switch_state,
};
use crate::libinput_feature::LibinputFeature;
use crate::libinput_private::*;
use crate::quirks::{Quirk, quirks_get_range, quirks_get_string, quirks_get_uint32};
use crate::timer::{
    LibinputTimer, libinput_timer_cancel, libinput_timer_destroy, libinput_timer_init,
    libinput_timer_set,
};
use crate::util_bits::bit;
use crate::util_input_event::{InputAbsinfo, absinfo_range};
use crate::util_prop_parsers::{TpkbcomboLayout, parse_tpkbcombo_layout_poperty};
use crate::util_ratelimit::{Ratelimit, ratelimit_init};
use crate::util_time::*;
use crate::{
    evdev_log_bug_kernel, evdev_log_bug_kernel_ratelimit, evdev_log_bug_libinput, evdev_log_debug,
    evdev_log_info,
};
use hyperwm_utils::upcast;

pub const TOUCHPAD_HISTORY_LENGTH: usize = 4;
pub const TOUCHPAD_MIN_SAMPLES: usize = 4;

/// `DEFAULT_MOUSE_DPI` (evdev.h).
pub const DEFAULT_MOUSE_DPI: f64 = 1000.0;

/// Convert mm to a distance normalized to DEFAULT_MOUSE_DPI
#[allow(non_snake_case)]
pub fn TP_MM_TO_DPI_NORMALIZED(mm: f64) -> f64 {
    DEFAULT_MOUSE_DPI / 25.4 * mm
}

const DEFAULT_TRACKPOINT_ACTIVITY_TIMEOUT: Usec = usec_from_millis_const(300);
const DEFAULT_TRACKPOINT_EVENT_TIMEOUT: Usec = usec_from_millis_const(40);
const DEFAULT_KEYBOARD_ACTIVITY_TIMEOUT_1: Usec = usec_from_millis_const(200);
const DEFAULT_KEYBOARD_ACTIVITY_TIMEOUT_2: Usec = usec_from_millis_const(500);
const FAKE_FINGER_OVERFLOW: u32 = 1 << 7;
const THUMB_IGNORE_SPEED_THRESHOLD: f64 = 20.0; /* mm/s */

const MOUSE_HAS_SENT_EVENTS: u32 = bit(1);

/// `VENDOR_ID_LOGITECH` (libinput-util.h).
const VENDOR_ID_LOGITECH: i32 = 0x46d;

const fn usec_from_millis_const(ms: u64) -> Usec {
    Usec(ms * 1000)
}

// Kernel input uapi values (input-event-codes.h) used by this file.
const EV_ABS: u16 = 0x03;
const EV_KEY: u16 = 0x01;
const EV_MSC: u16 = 0x04;
const EV_SYN: u16 = 0x00;
const INPUT_PROP_SEMI_MT: u16 = 0x03;
const INPUT_PROP_PRESSUREPAD: u16 = 0x07;
const MT_TOOL_PALM: i32 = 0x02;

/// The kernel code of an `EVDEV_*` usage constant.
pub(crate) fn code_of(usage: u32) -> u16 {
    evdev_usage_code(evdev_usage_from(usage))
}

/// `enum touchpad_event` (a bitmask).
pub const TOUCHPAD_EVENT_NONE: u32 = 0;
pub const TOUCHPAD_EVENT_MOTION: u32 = 1 << 0;
pub const TOUCHPAD_EVENT_BUTTON_PRESS: u32 = 1 << 1;
pub const TOUCHPAD_EVENT_BUTTON_RELEASE: u32 = 1 << 2;
pub const TOUCHPAD_EVENT_OTHERAXIS: u32 = 1 << 3;
pub const TOUCHPAD_EVENT_TIMESTAMP: u32 = 1 << 4;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchState {
    #[default]
    None = 0,
    Hovering = 1,
    Begin = 2,
    Update = 3,
    MaybeEnd = 4,
    End = 5,
}

pub fn touch_state_to_str(state: TouchState) -> &'static str {
    match state {
        TouchState::None => "TOUCH_NONE",
        TouchState::Hovering => "TOUCH_HOVERING",
        TouchState::Begin => "TOUCH_BEGIN",
        TouchState::Update => "TOUCH_UPDATE",
        TouchState::MaybeEnd => "TOUCH_MAYBE_END",
        TouchState::End => "TOUCH_END",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchPalmState {
    #[default]
    None,
    Edge,
    Typing,
    Trackpoint,
    ToolPalm,
    Pressure,
    TouchSize,
    Arbitration,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonEvent {
    InBottomR = 30,
    InBottomM,
    InBottomL,
    InTopR,
    InTopM,
    InTopL,
    InArea,
    /// PORT: also the zero-initialized "no event" value of upstream's `button.current`.
    #[default]
    Up,
    Press,
    Release,
    Timeout,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonState {
    #[default]
    None,
    Area,
    Bottom,
    Top,
    TopNew,
    TopToIgnore,
    Ignore,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpTapState {
    #[default]
    Idle = 4,
    Touch,
    Hold,
    OneFgTapTapped,
    TwoFgTapTapped,
    ThreeFgTapTapped,
    Touch2,
    Touch2Hold,
    Touch2Release,
    Touch3,
    Touch3Hold,
    Touch3Release,
    Touch3Release2,
    OneFgTapDraggingOrDoubletap,
    TwoFgTapDraggingOrDoubletap,
    ThreeFgTapDraggingOrDoubletap,
    OneFgTapDraggingOrTap,
    TwoFgTapDraggingOrTap,
    ThreeFgTapDraggingOrTap,
    OneFgTapDragging,
    TwoFgTapDragging,
    ThreeFgTapDragging,
    OneFgTapDraggingWait,
    TwoFgTapDraggingWait,
    ThreeFgTapDraggingWait,
    OneFgTapDragging2,
    TwoFgTapDragging2,
    ThreeFgTapDragging2,
    /// finger count exceeded
    Dead,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpTapTouchState {
    /// not in touch
    #[default]
    Idle = 16,
    /// touching, may tap
    Touch,
    /// exceeded motion/timeout
    Dead,
}

/// For edge scrolling, so we only care about right and bottom
pub const EDGE_NONE: u32 = 0;
pub const EDGE_RIGHT: u32 = 1 << 0;
pub const EDGE_BOTTOM: u32 = 1 << 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpEdgeScrollTouchState {
    #[default]
    None,
    EdgeNew,
    Edge,
    Area,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpGestureState {
    #[default]
    None,
    Unknown,
    Hold,
    HoldAndMotion,
    PointerMotion,
    ScrollStart,
    Scroll,
    PinchStart,
    Pinch,
    SwipeStart,
    Swipe,
    ThreeFgDragOrSwipeStart,
    ThreeFgDragOrSwipe,
    ThreeFgDragStart,
    ThreeFgDrag,
    ThreeFgDragReleased,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpThumbState {
    #[default]
    Finger,
    Jailed,
    Pinch,
    Suppressed,
    Revived,
    RevivedJailed,
    Dead,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TpJumpState {
    #[default]
    Ignore = 0,
    ExpectFirst,
    ExpectDelay,
}

/// `enum evdev_arbitration_state` (evdev.h).
pub use crate::evdev::EvdevArbitrationState;

#[derive(Clone, Copy, Debug, Default)]
pub struct TpHistoryPoint {
    pub time: Usec,
    pub point: DeviceCoords,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchQuirks {
    /// A quirk mostly used on Synaptics touchpads. In a
    /// transition to/from fake touches > num_slots, the current
    /// event data is likely garbage and the subsequent event
    /// is likely too. This marker tells us to reset the motion
    /// history again -> this effectively swallows any motion
    pub reset_motion_history: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchHistory {
    pub samples: [TpHistoryPoint; TOUCHPAD_HISTORY_LENGTH],
    pub index: usize,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchJumps {
    pub last_delta_mm: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchHysteresis {
    pub center: DeviceCoords,
    pub x_motion_history: u8,
}

/// A pinned touchpoint is the one that pressed the physical button
/// on a clickpad. After the release, it won't move until the center
/// moves more than a threshold away from the original coordinates
#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchPinned {
    pub is_pinned: bool,
    pub center: DeviceCoords,
}

/// Software-button state and timeout if applicable
#[derive(Clone, Default)]
pub struct TpTouchButton {
    pub state: ButtonState,
    /// We use button_event here so we can use == on events
    pub current: ButtonEvent,
    pub timer: Sp<LibinputTimer>,
    pub initial: DeviceCoords,
    /// has moved more than threshold
    pub has_moved: bool,
    pub initial_time: Usec,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchTap {
    pub state: TpTapTouchState,
    pub initial: DeviceCoords,
    pub is_thumb: bool,
    pub is_palm: bool,
}

#[derive(Clone, Default)]
pub struct TpTouchScroll {
    pub edge_state: TpEdgeScrollTouchState,
    pub edge: u32,
    pub direction: i32,
    pub timer: Sp<LibinputTimer>,
    pub initial: DeviceCoords,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchPalm {
    pub state: TouchPalmState,
    /// first coordinates if is_palm == true
    pub first: DeviceCoords,
    /// first timestamp if is_palm == true
    pub time: Usec,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchGesture {
    pub initial: DeviceCoords,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchSpeed {
    /// speed in mm/s at last sample
    pub last_speed: f64,
    pub exceeded_count: u32,
}

/// `struct tp_touch`
#[derive(Clone, Default)]
pub struct TpTouch {
    pub index: u32,
    pub state: TouchState,
    /// TRACKING_ID == -1
    pub has_ended: bool,
    pub dirty: bool,
    pub point: DeviceCoords,
    pub initial_time: Usec,
    pub pressure: i32,
    /// MT_TOOL_PALM
    pub is_tool_palm: bool,
    pub major: i32,
    pub minor: i32,
    /// if distance == 0, false for pure hovering touches
    pub was_down: bool,
    pub quirks: TpTouchQuirks,
    pub history: TpTouchHistory,
    pub jumps: TpTouchJumps,
    pub hysteresis: TpTouchHysteresis,
    pub pinned: TpTouchPinned,
    pub button: TpTouchButton,
    pub tap: TpTouchTap,
    pub scroll: TpTouchScroll,
    pub palm: TpTouchPalm,
    pub gesture: TpTouchGesture,
    pub speed: TpTouchSpeed,
}

/// `enum suspend_trigger`
pub const SUSPEND_NO_FLAG: u32 = 0x0;
pub const SUSPEND_EXTERNAL_MOUSE: u32 = 0x1;
pub const SUSPEND_SENDEVENTS: u32 = 0x2;
pub const SUSPEND_LID: u32 = 0x4;
pub const SUSPEND_TABLET_MODE: u32 = 0x8;

#[derive(Default)]
pub struct TpArbitration {
    pub state: EvdevArbitrationState,
    pub arbitration_timer: Sp<LibinputTimer>,
}

#[derive(Default)]
pub struct TpJump {
    pub detection_disabled: bool,
    pub warning: Ratelimit,
}

/// if pressure goes above high -> touch down,
/// if pressure then goes below low -> touch up
#[derive(Clone, Copy, Debug, Default)]
pub struct TpPressure {
    pub use_pressure: bool,
    pub high: i32,
    pub low: i32,
}

/// If touch size (either axis) goes above high -> touch down,
/// if touch size (either axis) goes below low -> touch up
#[derive(Clone, Copy, Debug, Default)]
pub struct TpTouchSize {
    pub use_touch_size: bool,
    pub high: i32,
    pub low: i32,
    /// convert device units to angle
    pub orientation_to_angle: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpHysteresis {
    pub enabled: bool,
    pub margin: DeviceCoords,
    pub other_event_count: u32,
    pub last_motion_time: Usec,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpAccel {
    pub x_scale_coeff: f64,
    pub y_scale_coeff: f64,
    pub xy_scale_coeff: f64,
}

#[derive(Default)]
pub struct TpGesture {
    pub enabled: bool,
    pub finger_count: u32,
    pub finger_count_pending: u32,
    pub finger_count_switch_timer: Sp<LibinputTimer>,
    pub state: TpGestureState,
    /// PORT: touch indices instead of `struct tp_touch *touches[2]`.
    pub touches: [Option<usize>; 2],
    pub initial_time: Usec,
    pub initial_distance: f64,
    pub prev_scale: f64,
    pub angle: f64,
    pub center: DeviceFloatCoords,
    pub hold_timer: Sp<LibinputTimer>,
    pub hold_enabled: bool,
    pub drag_3fg_timer: Sp<LibinputTimer>,
    pub drag_3fg_release_time: Usec,
    pub drag_3fg_or_swipe_timer: Sp<LibinputTimer>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpMotionDist {
    pub x_scale_coeff: f64,
    pub y_scale_coeff: f64,
}

/// Only used for clickpads. The software button areas are
/// always 2 horizontal stripes across the touchpad.
/// The buttons are split according to the edge settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct TpBottomArea {
    /// in device coordinates
    pub top_edge: i32,
    pub rightbutton_left_edge: i32,
    pub middlebutton_left_edge: i32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpTopArea {
    /// in device coordinates
    pub bottom_edge: i32,
    pub rightbutton_left_edge: i32,
    pub leftbutton_right_edge: i32,
}

pub struct TpButtons {
    /// true for clickpads
    pub is_clickpad: bool,
    pub has_topbuttons: bool,
    /// number of fingers decides button number
    pub use_clickfinger: bool,
    pub click_pending: bool,
    pub state: u32,
    pub old_state: u32,
    /// for pinned touches
    pub motion_dist: TpMotionDist,
    /// currently active button, for release event
    pub active: EvdevUsage,
    /// is active a top button?
    pub active_is_topbutton: bool,
    pub bottom_area: TpBottomArea,
    pub top_area: TpTopArea,
    pub trackpoint: Wp<EvdevDevice>,
    pub click_method: LibinputConfigClickMethod,
    pub map: LibinputConfigClickfingerButtonMap,
    pub want_map: LibinputConfigClickfingerButtonMap,
}

impl Default for TpButtons {
    fn default() -> Self {
        Self {
            is_clickpad: false,
            has_topbuttons: false,
            use_clickfinger: false,
            click_pending: false,
            state: 0,
            old_state: 0,
            motion_dist: TpMotionDist::default(),
            active: EvdevUsage(0),
            active_is_topbutton: false,
            bottom_area: TpBottomArea::default(),
            top_area: TpTopArea::default(),
            trackpoint: Wp::null(),
            click_method: LibinputConfigClickMethod::None,
            map: LibinputConfigClickfingerButtonMap::Lrm,
            want_map: LibinputConfigClickfingerButtonMap::Lrm,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpScrollActive {
    pub h: bool,
    pub v: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpScrollDuration {
    pub h: Usec,
    pub v: Usec,
}

pub struct TpScroll {
    pub method: LibinputConfigScrollMethod,
    /// in device coordinates
    pub right_edge: i32,
    pub bottom_edge: i32,
    pub active: TpScrollActive,
    pub vector: PhysCoords,
    pub time_prev: Usec,
    pub duration: TpScrollDuration,
}

impl Default for TpScroll {
    fn default() -> Self {
        Self {
            method: LibinputConfigScrollMethod::NoScroll,
            right_edge: 0,
            bottom_edge: 0,
            active: TpScrollActive::default(),
            vector: PhysCoords::default(),
            time_prev: Usec(0),
            duration: TpScrollDuration::default(),
        }
    }
}

pub struct TpTap {
    pub enabled: bool,
    pub suspended: bool,
    pub timer: Sp<LibinputTimer>,
    pub state: TpTapState,
    pub buttons_pressed: u32,
    pub saved_press_time: Usec,
    pub saved_release_time: Usec,
    pub map: LibinputConfigTapButtonMap,
    pub want_map: LibinputConfigTapButtonMap,
    pub drag_enabled: bool,
    pub drag_lock: LibinputConfigDragLockState,
    /// number of fingers down for tapping (excl. thumb/palm)
    pub nfingers_down: u32,
}

impl Default for TpTap {
    fn default() -> Self {
        Self {
            enabled: false,
            suspended: false,
            timer: Sp::null(),
            state: TpTapState::Idle,
            buttons_pressed: 0,
            saved_press_time: Usec(0),
            saved_release_time: Usec(0),
            map: LibinputConfigTapButtonMap::Lrm,
            want_map: LibinputConfigTapButtonMap::Lrm,
            drag_enabled: false,
            drag_lock: LibinputConfigDragLockState::Disabled,
            nfingers_down: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpDrag3fg {
    pub nfingers: usize,
    pub want_nfingers: usize,
}

#[derive(Default)]
pub struct TpPalm {
    pub dwtp_enabled: bool,
    pub timeout: Usec,
    /// in device coordinates
    pub right_edge: i32,
    pub left_edge: i32,
    pub upper_edge: i32,
    pub trackpoint_active: bool,
    pub trackpoint_listener: Option<Rc<LibinputEventListener>>,
    pub trackpoint_timer: Sp<LibinputTimer>,
    pub trackpoint_last_event_time: Usec,
    pub trackpoint_event_count: u32,
    pub monitor_trackpoint: bool,
    pub use_mt_tool: bool,
    pub use_pressure: bool,
    pub pressure_threshold: i32,
    pub use_size: bool,
    pub size_threshold: i32,
}

pub struct TpSendevents {
    pub current_mode: u32,
    /// PORT: `struct list external_mice_list` of `evdev_paired_device`, newest first (`list_insert`).
    pub external_mice_list: Vec<Rc<EvdevPairedDevice>>,
}

impl Default for TpSendevents {
    fn default() -> Self {
        Self {
            current_mode: LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
            external_mice_list: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct TpDwt {
    pub dwt_enabled: bool,
    pub timeout: Usec,
    /// We have to allow for more than one device node to be the
    /// internal dwt keyboard (Razer Blade). But they're the same
    /// physical device, so we don't care about per-keyboard
    /// key/modifier masks.
    /// PORT: `struct list paired_keyboard_list` of `evdev_paired_device`, newest first (`list_insert`).
    pub paired_keyboard_list: Vec<Rc<EvdevPairedDevice>>,
    pub key_mask: Vec<bool>,
    pub mod_mask: Vec<bool>,
    pub keyboard_active: bool,
    pub keyboard_timer: Sp<LibinputTimer>,
    pub keyboard_last_press_time: Usec,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpThumb {
    pub detect_thumbs: bool,
    pub upper_thumb_line: i32,
    pub lower_thumb_line: i32,
    pub use_pressure: bool,
    pub pressure_threshold: i32,
    pub use_size: bool,
    pub size_threshold: i32,
    pub state: TpThumbState,
    pub index: u32,
    pub pinch_eligible: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MscTimestamp {
    pub state: TpJumpState,
    pub interval: Usec,
    pub now: Usec,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TpQuirks {
    /// A quirk used on the T450 series Synaptics hardware.
    /// Slowly moving the finger causes multiple events with only
    /// ABS_MT_PRESSURE but no x/y information. When the x/y
    /// event comes, it will be a jump of ~20 units. We use the
    /// below to count non-motion events to discard that first
    /// event with the jump.
    pub nonmotion_event_count: u32,
    pub msc_timestamp: MscTimestamp,
}

#[derive(Default)]
pub struct TpLidSwitch {
    pub listener: Option<Rc<LibinputEventListener>>,
    pub lid_switch: Wp<EvdevDevice>,
}

#[derive(Default)]
pub struct TpTabletModeSwitch {
    pub listener: Option<Rc<LibinputEventListener>>,
    pub tablet_mode_switch: Wp<EvdevDevice>,
}

#[derive(Default)]
pub struct TpLeftHanded {
    pub rotate: bool,
    pub want_rotate: bool,
    /// true if we should rotate when applicable
    pub must_rotate: bool,
    pub tablet_device: Wp<EvdevDevice>,
    pub tablet_left_handed_state: bool,
}

/// PORT: the `device->model_flags` bits (evdev.h `EVDEV_MODEL_*`) this file reads, resolved from the
/// PORT: quirks at init instead of read from the evdev device.
#[derive(Clone, Copy, Debug, Default)]
pub struct TpModelFlags {
    pub synaptics_serial_touchpad: bool,
    pub alps_serial_touchpad: bool,
    pub lenovo_t450_touchpad: bool,
    pub wacom_touchpad: bool,
    pub test_device: bool,
    pub apple_touchpad_onebutton: bool,
}

/// `struct tp_dispatch` without its `struct evdev_dispatch base` (see the file header).
#[derive(Default)]
pub struct Tp {
    pub device: Wp<EvdevDevice>,
    /// The handle owning this state, captured by timers, listeners and config objects.
    pub self_: Wp<TpDispatch>,
    /// number of fingers down
    pub nfingers_down: u32,
    /// previous no fingers down
    pub old_nfingers_down: u32,
    /// current slot
    pub slot: u32,
    pub has_mt: bool,
    pub semi_mt: bool,
    pub suspend_reason: u32,
    /// pen/touch arbitration
    pub arbitration: TpArbitration,
    /// number of active slots
    pub nactive_slots: u32,
    /// number of slots
    pub num_slots: u32,
    /// no slots inc. fakes
    pub ntouches: u32,
    /// len == ntouches
    pub touches: Vec<TpTouch>,
    /// bit 0: BTN_TOUCH
    /// bit 1: BTN_TOOL_FINGER
    /// bit 2: BTN_TOOL_DOUBLETAP
    /// ...
    pub fake_touches: u32,
    pub jump: TpJump,
    pub pressure: TpPressure,
    pub touch_size: TpTouchSize,
    pub hysteresis: TpHysteresis,
    pub accel: TpAccel,
    pub gesture: TpGesture,
    pub buttons: TpButtons,
    pub scroll: TpScroll,
    pub queued: u32,
    pub tap: TpTap,
    pub drag_3fg: TpDrag3fg,
    pub palm: TpPalm,
    pub sendevents: TpSendevents,
    pub dwt: TpDwt,
    pub thumb: TpThumb,
    pub quirks: TpQuirks,
    pub lid_switch: TpLidSwitch,
    pub tablet_mode_switch: TpTabletModeSwitch,
    pub left_handed: TpLeftHanded,
    /// PORT: copies of `device->abs.absinfo_x/absinfo_y` taken at init.
    pub absinfo_x: InputAbsinfo,
    pub absinfo_y: InputAbsinfo,
    /// PORT: `device->model_flags` (see `TpModelFlags`).
    pub model_flags: TpModelFlags,
    /// PORT: `device->left_handed.enabled`, owned by evdev.c (`evdev_init_left_handed`).
    pub device_left_handed_enabled: bool,
    /// PORT: `device->scroll.natural_scrolling_enabled`, owned by evdev.c.
    pub device_natural_scrolling_enabled: bool,
    /// PORT: `device->middlebutton.want_enabled`, owned by evdev-middle-button.c.
    pub device_middlebutton_want_enabled: bool,
}

/// The touchpad dispatch handle (`struct tp_dispatch` as seen through `struct evdev_dispatch`).
pub struct TpDispatch {
    pub tp: RefCell<Tp>,
    /// `tp->base.sendevents`: the generic member of `struct evdev_dispatch`. The touchpad keeps its own mode in
    /// `Tp::sendevents`, so this one stays at its zero-initialized value.
    pub base_sendevents: EvdevDispatchSendevents,
    /// PORT: set when `suspend` (`tp_interface_suspend`) is called while `tp` is borrowed, i.e. from inside
    /// PORT: `tp_suspend`; `tp_suspend` runs it as soon as `evdev_device_suspend` returns.
    pending_interface_suspend: Cell<bool>,
    /// PORT: devices whose events reached `tp_external_mouse_event` while `tp` was borrowed (a trackpoint that is
    /// PORT: also an external mouse reports the buttons the touchpad forwards to it); run right after the
    /// PORT: trackpoint's dispatch returns.
    pending_external_mouse_events: Mut<Vec<Wp<EvdevDevice>>>,
    /// PORT: `tp_trackpoint_event` calls (time, event type) that arrived while `tp` was borrowed: the trackpoint
    /// PORT: emits them while it handles a button the touchpad forwards to it (the scroll stop of button scrolling
    /// PORT: on the middle button); run right after the trackpoint's dispatch returns, with the pending
    /// PORT: external-mouse calls.
    pending_trackpoint_events: Mut<Vec<(Usec, LibinputEventType)>>,
    /// PORT: a copy of `tp->buttons.state`, updated whenever it changes, for `tp_change_to_left_handed` when
    /// PORT: evdev.c calls it from inside a button notification of this touchpad.
    buttons_state_copy: Cell<u32>,
    /// PORT: set when `tp_change_to_left_handed` ran inside a button notification of this touchpad (`tp` borrowed),
    /// PORT: where upstream calls `tp_change_rotation`; `tp_handle_state` runs it when the frame is done.
    pending_rotation_change: Cell<bool>,
}

impl Object for TpDispatch {}

impl_castable!(TpDispatch: dyn EvdevDispatch);

/// `tp_dispatch()`: the touchpad state behind a dispatch handle.
pub fn tp_dispatch(dispatch: &TpDispatch) -> std::cell::RefMut<'_, Tp> {
    dispatch.tp.borrow_mut()
}

/// `(struct tp_dispatch *)device->dispatch`: the touchpad dispatch of `device` (aborts on any other dispatch type,
/// as `tp_dispatch()`'s `evdev_verify_dispatch_type` does).
pub fn tp_dispatch_of(device: &EvdevDevice) -> Sp<TpDispatch> {
    let dispatch = device.dispatch.get();
    evdev_verify_dispatch_type(&*dispatch, EvdevDispatchType::Touchpad);
    dynamic_pointer_cast::<TpDispatch, _>(&dispatch)
}

/// Keeps `TpDispatch::buttons_state_copy` equal to `tp->buttons.state` (see the field).
pub(crate) fn tp_buttons_state_changed(tp: &Tp) {
    if let Some(d) = tp.self_.try_pin() {
        d.buttons_state_copy.set(tp.buttons.state);
    }
}

impl EvdevDispatch for TpDispatch {
    fn dispatch_type(&self) -> EvdevDispatchType {
        EvdevDispatchType::Touchpad
    }

    fn sendevents(&self) -> &EvdevDispatchSendevents {
        &self.base_sendevents
    }

    fn process(&self, _device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
        tp_interface_process(&mut self.tp.borrow_mut(), frame, time);
    }

    fn suspend(&self, _device: &EvdevDevice) {
        match self.tp.try_borrow_mut() {
            Ok(mut tp) => tp_interface_suspend(&mut tp),
            // PORT: re-entrant call from tp_suspend, see `pending_interface_suspend`.
            Err(_) => self.pending_interface_suspend.set(true),
        }
    }

    fn remove(&self) {
        tp_interface_remove(&mut self.tp.borrow_mut());
    }

    fn destroy(&self) {
        tp_interface_destroy(&mut self.tp.borrow_mut());
    }

    fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        tp_interface_device_added(device, added_device);
    }

    fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        tp_interface_device_removed(device, removed_device);
    }

    /// treat as remove
    fn device_suspended(&self, device: &EvdevDevice, suspended_device: &EvdevDevice) {
        tp_interface_device_removed(device, suspended_device);
    }

    /// treat as add
    fn device_resumed(&self, device: &EvdevDevice, resumed_device: &EvdevDevice) {
        tp_interface_device_added(device, resumed_device);
    }

    fn has_touch_arbitration_toggle(&self) -> bool {
        true
    }

    fn touch_arbitration_toggle(
        &self,
        _device: &EvdevDevice,
        which: EvdevArbitrationState,
        rect: Option<&PhysRect>,
        now: Usec,
    ) {
        tp_interface_toggle_touch(&mut self.tp.borrow_mut(), which, rect, now);
    }

    fn has_left_handed_toggle(&self) -> bool {
        true
    }

    fn left_handed_toggle(&self, device: &EvdevDevice, left_handed_enabled: bool) {
        tp_interface_left_handed_toggled(&mut self.tp.borrow_mut(), device, left_handed_enabled);
    }

    fn disable_feature(&self, feature: LibinputFeature) {
        tp_interface_disable_feature(&mut self.tp.borrow_mut(), feature);
    }
}

/// The libevdev queries the touchpad needs during initialization.
///
/// PORT: `struct libevdev *` accessors; implemented for hypertk-evdev's `Evdev` at integration.
pub trait TpEvdev {
    fn has_event_code(&self, type_: u16, code: u16) -> bool;
    fn has_property(&self, prop: u16) -> bool;
    fn get_abs_info(&self, code: u16) -> Option<InputAbsinfo>;
    fn get_num_slots(&self) -> i32;
    fn get_event_value(&self, type_: u16, code: u16) -> i32;
    fn fetch_slot_value(&self, slot: u32, code: u16) -> Option<i32>;
    fn get_id_vendor(&self) -> i32;
}

impl TpEvdev for hypertk_evdev::Evdev {
    fn has_event_code(&self, type_: u16, code: u16) -> bool {
        hypertk_evdev::Evdev::has_event_code(self, type_, code)
    }
    fn has_property(&self, prop: u16) -> bool {
        hypertk_evdev::Evdev::has_property(self, prop)
    }
    fn get_abs_info(&self, code: u16) -> Option<InputAbsinfo> {
        hypertk_evdev::Evdev::get_abs_info(self, code).copied()
    }
    fn get_num_slots(&self) -> i32 {
        hypertk_evdev::Evdev::get_num_slots(self)
    }
    fn get_event_value(&self, type_: u16, code: u16) -> i32 {
        hypertk_evdev::Evdev::get_event_value(self, type_, code)
    }
    fn fetch_slot_value(&self, slot: u32, code: u16) -> Option<i32> {
        hypertk_evdev::Evdev::fetch_slot_value(self, slot, code)
    }
    fn get_id_vendor(&self) -> i32 {
        hypertk_evdev::Evdev::get_id_vendor(self)
    }
}

// ---------------------------------------------------------------------------------------------
// evdev glue: the evdev.c/evdev.h/filter.c services the touchpad calls, forwarded to evdev.rs and
// filter.rs. A null device (unit tests on a bare `Tp`) swallows the call.
// ---------------------------------------------------------------------------------------------

/// `evdev_log_*(tp->device, ...)`.
pub(crate) fn tp_log(tp: &Tp, priority: LibinputLogPriority, args: std::fmt::Arguments<'_>) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_log_msg(&device, priority, args);
}

macro_rules! tp_log_debug {
    ($tp:expr, $($arg:tt)*) => { $crate::evdev_mt_touchpad::tp_log(&$tp, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
macro_rules! tp_log_bug_kernel {
    ($tp:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev_mt_touchpad::tp_log(&$tp, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
macro_rules! tp_log_bug_libinput {
    ($tp:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev_mt_touchpad::tp_log(&$tp, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
pub(crate) use {tp_log_bug_kernel, tp_log_bug_libinput, tp_log_debug};

/// `tp->device->is_suspended`.
/// PORT: a bare `Tp` in unit tests has no device and is never suspended.
pub(crate) fn tp_device_is_suspended(tp: &Tp) -> bool {
    tp.device
        .try_pin()
        .is_some_and(|device| device.is_suspended.get())
}

/// `libinput_timer_set` on a touchpad timer.
/// PORT: a null timer (a bare `Tp` in unit tests, no libinput context) is skipped.
pub(crate) fn tp_timer_set(timer: &Sp<LibinputTimer>, expire: Usec) {
    if timer.valid() {
        libinput_timer_set(timer, expire);
    }
}

/// `libinput_timer_cancel` on a touchpad timer (null timers skipped, see `tp_timer_set`).
pub(crate) fn tp_timer_cancel(timer: &Sp<LibinputTimer>) {
    if timer.valid() {
        libinput_timer_cancel(timer);
    }
}

/// `libinput_timer_destroy` on a touchpad timer (null timers skipped, see `tp_timer_set`).
pub(crate) fn tp_timer_destroy(timer: &Sp<LibinputTimer>) {
    if timer.valid() {
        libinput_timer_destroy(timer);
    }
}

/// `libinput_timer_init` for a touchpad timer: the callback borrows the touchpad state.
pub(crate) fn tp_timer_new(tp: &Tp, suffix: &str, f: fn(&mut Tp, Usec)) -> Sp<LibinputTimer> {
    let Some(device) = tp.device.try_pin() else {
        return Sp::null();
    };
    let Some(libinput) = device.base.seat.get().libinput.try_pin() else {
        return Sp::null();
    };
    let name = format!(
        "{} {}",
        crate::evdev::evdev_device_get_sysname(&device),
        suffix
    );
    let this = tp.self_.clone();
    libinput_timer_init(
        &libinput,
        &name,
        Rc::new(move |now| {
            if let Some(d) = this.try_pin() {
                let mut tp = d.tp.borrow_mut();
                f(&mut tp, now);
                // PORT: a timer can post the release of a button, which completes a left-handed change.
                tp_run_pending_rotation_change(&mut tp);
            }
        }),
    )
}

/// `libinput_now(tp_libinput_context(tp))`.
pub(crate) fn tp_now(tp: &Tp) -> Usec {
    match tp
        .device
        .try_pin()
        .and_then(|d| d.base.seat.get().libinput.try_pin())
    {
        Some(libinput) => crate::timer::libinput_now(&libinput),
        None => usec_from_now(),
    }
}

/// `evdev_pointer_notify_button(tp->device, ...)`.
pub(crate) fn tp_evdev_pointer_notify_button(
    tp: &Tp,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_pointer_notify_button(&device, time, button, state);
}

/// `evdev_pointer_notify_physical_button(tp->device, ...)`.
pub(crate) fn tp_evdev_pointer_notify_physical_button(
    tp: &Tp,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_pointer_notify_physical_button(&device, time, button, state);
}

/// `evdev_notify_axis_finger(tp->device, ...)`.
pub(crate) fn tp_evdev_notify_axis_finger(
    tp: &Tp,
    time: Usec,
    axes: u32,
    delta: &NormalizedCoords,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::evdev::evdev_notify_axis_finger(&device, time, axes, delta);
}

/// `pointer_notify_motion(&tp->device->base, ...)`.
pub(crate) fn tp_pointer_notify_motion(
    tp: &Tp,
    time: Usec,
    delta: &NormalizedCoords,
    raw: &DeviceFloatCoords,
) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    crate::libinput::pointer_notify_motion(&device, time, delta, raw);
}

/// Runs `f` on `tp->device->pointer.filter`, passing `tp` as the filter's data.
/// PORT: a bare `Tp` in unit tests has no device and no filter: `f` is not called and the motion
/// PORT: is normalized to DEFAULT_MOUSE_DPI without acceleration instead.
fn tp_with_filter(
    tp: &Tp,
    raw: &DeviceFloatCoords,
    f: impl FnOnce(&mut dyn MotionFilter, &dyn std::any::Any) -> NormalizedCoords,
) -> NormalizedCoords {
    if let Some(device) = tp.device.try_pin() {
        let mut filter = device.pointer.filter.borrow_mut(); // leaf
        if let Some(filter) = filter.as_mut() {
            return f(&mut **filter, tp);
        }
    }
    tp_normalize_unaccelerated(tp, raw)
}

/// `filter_dispatch(tp->device->pointer.filter, ...)`.
fn tp_filter_dispatch(tp: &Tp, raw: &DeviceFloatCoords, time: Usec) -> NormalizedCoords {
    tp_with_filter(tp, raw, |filter, data| {
        crate::filter::filter_dispatch(filter, raw, data, time)
    })
}

/// `filter_dispatch_constant(tp->device->pointer.filter, ...)`.
fn tp_filter_dispatch_constant(tp: &Tp, raw: &DeviceFloatCoords, time: Usec) -> NormalizedCoords {
    tp_with_filter(tp, raw, |filter, data| {
        crate::filter::filter_dispatch_constant(filter, raw, data, time)
    })
}

/// `filter_dispatch_scroll(..., FILTER_SCROLL_TYPE_FINGER)`.
fn tp_filter_dispatch_scroll(tp: &Tp, raw: &DeviceFloatCoords, time: Usec) -> NormalizedCoords {
    tp_with_filter(tp, raw, |filter, data| {
        crate::filter::filter_dispatch_scroll(
            filter,
            raw,
            data,
            time,
            crate::filter::FilterScrollType::Finger,
        )
    })
}

/// `filter_restart(tp->device->pointer.filter, tp, time)`.
fn tp_filter_restart(tp: &Tp, time: Usec) {
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    let mut filter = device.pointer.filter.borrow_mut(); // leaf
    if let Some(filter) = filter.as_mut() {
        crate::filter::filter_restart(&mut **filter, tp, time);
    }
}

/// The x-axis resolution normalization the touchpad filters start from (`normalize_for_dpi`).
fn tp_normalize_unaccelerated(tp: &Tp, raw: &DeviceFloatCoords) -> NormalizedCoords {
    let dpi = tp.absinfo_x.resolution as f64 * 25.4;
    if dpi == 0.0 {
        return NormalizedCoords { x: raw.x, y: raw.y };
    }
    NormalizedCoords {
        x: raw.x * DEFAULT_MOUSE_DPI / dpi,
        y: raw.y * DEFAULT_MOUSE_DPI / dpi,
    }
}

/// `evdev_device_check_abs_axis_range(tp->device, usage, value)`.
fn tp_check_abs_axis_range(tp: &Tp, usage: EvdevUsage, value: i32) {
    if let Some(device) = tp.device.try_pin() {
        crate::evdev::evdev_device_check_abs_axis_range(&device, usage, value);
    }
}

/// `evdev_device_unit_delta_to_mm(tp->device, &delta)`.
/// PORT: a bare `Tp` in unit tests divides by its absinfo copies.
pub(crate) fn tp_unit_delta_to_mm(tp: &Tp, units: &DeviceCoords) -> PhysCoords {
    if let Some(device) = tp.device.try_pin() {
        return crate::evdev::evdev_device_unit_delta_to_mm(&device, units);
    }
    PhysCoords {
        x: units.x as f64 / tp.absinfo_x.resolution as f64,
        y: units.y as f64 / tp.absinfo_y.resolution as f64,
    }
}

/// `evdev_device_mm_to_units(tp->device, &mm)`.
/// PORT: a bare `Tp` in unit tests converts with its absinfo copies.
pub(crate) fn tp_mm_to_units(tp: &Tp, mm: &PhysCoords) -> DeviceCoords {
    if let Some(device) = tp.device.try_pin() {
        return crate::evdev::evdev_device_mm_to_units(&device, mm);
    }
    DeviceCoords {
        x: (mm.x * tp.absinfo_x.resolution as f64 + tp.absinfo_x.minimum as f64) as i32,
        y: (mm.y * tp.absinfo_y.resolution as f64 + tp.absinfo_y.minimum as f64) as i32,
    }
}

/// `evdev_device_get_size(tp->device, &w, &h)`; `None` where upstream returns -1.
/// PORT: a bare `Tp` in unit tests computes the size from its absinfo copies.
pub(crate) fn tp_get_size(tp: &Tp) -> Option<(f64, f64)> {
    if let Some(device) = tp.device.try_pin() {
        return crate::evdev::evdev_device_get_size(&device);
    }
    let (x, y) = (&tp.absinfo_x, &tp.absinfo_y);
    if x.resolution == 0 || y.resolution == 0 {
        return None;
    }
    Some((
        (x.maximum - x.minimum) as f64 / x.resolution as f64,
        (y.maximum - y.minimum) as f64 / y.resolution as f64,
    ))
}

/// `tp->device->abs.dimensions`.
/// PORT: a bare `Tp` in unit tests computes them from its absinfo copies.
pub(crate) fn tp_abs_dimensions(tp: &Tp) -> DeviceCoords {
    if let Some(device) = tp.device.try_pin() {
        return device.abs.borrow().dimensions;
    }
    DeviceCoords {
        x: (absinfo_range(&tp.absinfo_x) as i32).abs(),
        y: (absinfo_range(&tp.absinfo_y) as i32).abs(),
    }
}

/// `evdev_hysteresis()` (evdev.h).
fn evdev_hysteresis(
    input: &DeviceCoords,
    center: &DeviceCoords,
    margin: &DeviceCoords,
) -> DeviceCoords {
    crate::evdev::evdev_hysteresis(input, center, margin)
}

// ---------------------------------------------------------------------------------------------
// evdev-mt-touchpad.h inline helpers
// ---------------------------------------------------------------------------------------------

pub fn tp_normalize_delta(tp: &Tp, delta: DeviceFloatCoords) -> NormalizedCoords {
    NormalizedCoords {
        x: delta.x * tp.accel.x_scale_coeff,
        y: delta.y * tp.accel.y_scale_coeff,
    }
}

pub fn tp_phys_delta(tp: &Tp, delta: DeviceFloatCoords) -> PhysCoords {
    PhysCoords {
        x: delta.x / tp.absinfo_x.resolution as f64,
        y: delta.y / tp.absinfo_y.resolution as f64,
    }
}

/// Takes a set of device coordinates, returns that set of coordinates in the
/// x-axis' resolution.
pub fn tp_scale_to_xaxis(tp: &Tp, delta: DeviceFloatCoords) -> DeviceFloatCoords {
    DeviceFloatCoords {
        x: delta.x,
        y: delta.y * tp.accel.xy_scale_coeff,
    }
}

// ---------------------------------------------------------------------------------------------
// evdev-mt-touchpad.c
// ---------------------------------------------------------------------------------------------

fn tp_motion_history_offset(t: &TpTouch, offset: usize) -> usize {
    (t.history.index + TOUCHPAD_HISTORY_LENGTH - offset) % TOUCHPAD_HISTORY_LENGTH
}

pub fn tp_filter_motion(
    tp: &Tp,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> NormalizedCoords {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    if device_float_is_zero(*unaccelerated) {
        return zero;
    }

    // Convert to device units with x/y in the same resolution
    let raw = tp_scale_to_xaxis(tp, *unaccelerated);

    tp_filter_dispatch(tp, &raw, time)
}

pub fn tp_filter_motion_unaccelerated(
    tp: &Tp,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> NormalizedCoords {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    if device_float_is_zero(*unaccelerated) {
        return zero;
    }

    // Convert to device units with x/y in the same resolution
    let raw = tp_scale_to_xaxis(tp, *unaccelerated);

    tp_filter_dispatch_constant(tp, &raw, time)
}

pub fn tp_filter_scroll(
    tp: &Tp,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> NormalizedCoords {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    if device_float_is_zero(*unaccelerated) {
        return zero;
    }

    // Convert to device units with x/y in the same resolution
    let raw = tp_scale_to_xaxis(tp, *unaccelerated);

    tp_filter_dispatch_scroll(tp, &raw, time)
}

fn tp_calculate_motion_speed(tp: &mut Tp, t: usize, time: Usec) {
    // Don't do this on single-touch or semi-mt devices
    if !tp.has_mt || tp.semi_mt {
        return;
    }

    if tp.touches[t].state != TouchState::Update {
        return;
    }

    // This doesn't kick in until we have at least 4 events in the
    // motion history. As a side-effect, this automatically handles the
    // 2fg scroll where a finger is down and moving fast before the
    // other finger comes down for the scroll.
    //
    // We do *not* reset the speed to 0 here though. The motion history
    // is reset whenever a new finger is down, so we'd be resetting the
    // speed and failing.
    if tp.touches[t].history.count < 4 {
        return;
    }

    // TODO: we probably need a speed history here so we can average
    // across a few events
    let touch = &tp.touches[t];
    let last = touch.history.samples[tp_motion_history_offset(touch, 1)];
    let delta = DeviceCoords {
        x: (touch.point.x - last.point.x).abs(),
        y: (touch.point.y - last.point.y).abs(),
    };
    let mm = tp_unit_delta_to_mm(tp, &delta);

    let tdelta = usec_delta(time, last.time);
    let distance = length_in_mm(mm);
    let mut speed = distance / usec_as_uint64_t(tdelta) as f64; /* mm/us */
    speed *= 1000000.0; /* mm/s */

    tp.touches[t].speed.last_speed = speed;
}

fn tp_motion_history_push(t: &mut TpTouch, time: Usec) {
    let motion_index = (t.history.index + 1) % TOUCHPAD_HISTORY_LENGTH;

    if t.history.count < TOUCHPAD_HISTORY_LENGTH {
        t.history.count += 1;
    }

    t.history.samples[motion_index].point = t.point;
    t.history.samples[motion_index].time = time;
    t.history.index = motion_index;
}

/// Idea: if we got a tuple of *very* quick moves like {Left, Right,
/// Left}, or {Right, Left, Right}, it means touchpad jitters since no
/// human can move like that within thresholds.
///
/// We encode left moves as zeroes, and right as ones. We also drop
/// the array to all zeroes when constraints are not satisfied. Then we
/// search for the pattern {1,0,1}. It can't match {Left, Right, Left},
/// but it does match {Left, Right, Left, Right}, so it's okay.
///
/// This only looks at x changes, y changes are ignored.
fn tp_detect_wobbling(tp: &mut Tp, t: usize, time: Usec) {
    if tp.nfingers_down != 1 || tp.nfingers_down != tp.old_nfingers_down {
        return;
    }

    if tp.hysteresis.enabled || tp.touches[t].history.count == 0 {
        return;
    }

    if tp.queued & TOUCHPAD_EVENT_MOTION == 0 {
        tp.touches[t].hysteresis.x_motion_history = 0;
        return;
    }

    let touch = &tp.touches[t];
    let prev_point = touch.history.samples[tp_motion_history_offset(touch, 0)].point;
    let dx = prev_point.x - touch.point.x;
    let dy = prev_point.y - touch.point.y;
    let dtime = usec_delta(time, tp.hysteresis.last_motion_time);

    tp.hysteresis.last_motion_time = time;

    if (dx == 0 && dy != 0) || usec_cmp(dtime, usec_from_millis(40)) > 0 {
        tp.touches[t].hysteresis.x_motion_history = 0;
        return;
    }

    tp.touches[t].hysteresis.x_motion_history >>= 1;
    if dx > 0 {
        // right move
        const R_L_R: u8 = 0x5; /* {Right, Left, Right} */

        tp.touches[t].hysteresis.x_motion_history |= 1 << 2;
        if tp.touches[t].hysteresis.x_motion_history == R_L_R {
            tp.hysteresis.enabled = true;
            tp_log_debug!(
                tp,
                "hysteresis enabled. See {}/touchpad-jitter.html for details\n",
                crate::libinput::HTTP_DOC_LINK
            );
        }
    }
}

fn tp_motion_hysteresis(tp: &mut Tp, t: usize) {
    if !tp.hysteresis.enabled {
        return;
    }

    let margin = tp.hysteresis.margin;
    let touch = &mut tp.touches[t];
    if touch.history.count > 0 {
        touch.point = evdev_hysteresis(&touch.point, &touch.hysteresis.center, &margin);
    }

    touch.hysteresis.center = touch.point;
}

fn tp_motion_history_reset(t: &mut TpTouch) {
    t.history.count = 0;
}

fn tp_current_touch(tp: &Tp) -> usize {
    tp.slot.min(tp.ntouches - 1) as usize
}

fn tp_get_touch(tp: &Tp, slot: u32) -> usize {
    assert!(slot < tp.ntouches);
    slot as usize
}

fn tp_fake_finger_count(tp: &Tp) -> u32 {
    let fake_touches = tp.fake_touches & !(FAKE_FINGER_OVERFLOW | 0x1);

    // Only one of BTN_TOOL_DOUBLETAP/TRIPLETAP/... may be set at any
    // time
    if fake_touches & fake_touches.wrapping_sub(1) != 0 {
        tp_log_bug_kernel!(tp, "Invalid fake finger state {:#x}\n", tp.fake_touches);
    }

    if tp.fake_touches & FAKE_FINGER_OVERFLOW != 0 {
        return FAKE_FINGER_OVERFLOW;
    }

    // don't count BTN_TOUCH
    let v = tp.fake_touches >> 1;
    if v == 0 { 0 } else { v.trailing_zeros() + 1 }
}

fn tp_fake_finger_is_touching(tp: &Tp) -> bool {
    tp.fake_touches & 0x1 != 0
}

fn tp_fake_finger_set(tp: &mut Tp, usage: EvdevUsage, is_press: bool) {
    let shift;

    match evdev_usage_enum(usage) {
        EVDEV_BTN_TOUCH => {
            if !is_press {
                tp.fake_touches &= !FAKE_FINGER_OVERFLOW;
            }
            shift = 0;
        }
        EVDEV_BTN_TOOL_FINGER => shift = 1,
        EVDEV_BTN_TOOL_DOUBLETAP | EVDEV_BTN_TOOL_TRIPLETAP | EVDEV_BTN_TOOL_QUADTAP => {
            shift = evdev_usage_enum(usage) - EVDEV_BTN_TOOL_DOUBLETAP + 2;
        }
        // when QUINTTAP is released we're either switching to 6 fingers
        // (flag stays in place until BTN_TOUCH is released) or
        // one of DOUBLE/TRIPLE/QUADTAP (will clear the flag on press)
        EVDEV_BTN_TOOL_QUINTTAP => {
            if is_press {
                tp.fake_touches |= FAKE_FINGER_OVERFLOW;
            }
            return;
        }
        _ => return,
    }

    if is_press {
        tp.fake_touches &= !FAKE_FINGER_OVERFLOW;
        tp.fake_touches |= bit(shift);
    } else {
        tp.fake_touches &= !bit(shift);
    }
}

fn tp_new_touch(tp: &mut Tp, t: usize, _time: Usec) {
    let state = tp.touches[t].state;
    if state == TouchState::Begin || state == TouchState::Update || state == TouchState::Hovering {
        return;
    }

    // Bug #161: touch ends in the same event frame where it restarts
    // again. That's a kernel bug, so let's complain.
    if state == TouchState::MaybeEnd {
        tp_log_bug_kernel!(
            tp,
            "touch {} ended and began in in same frame.\n",
            tp.touches[t].index
        );
        tp.nfingers_down += 1;
        tp.touches[t].state = TouchState::Update;
        tp.touches[t].has_ended = false;
        return;
    }

    // we begin the touch as hovering because until BTN_TOUCH happens we
    // don't know if it's a touch down or not. And BTN_TOUCH may happen
    // after ABS_MT_TRACKING_ID
    let touch = &mut tp.touches[t];
    tp_motion_history_reset(touch);
    touch.dirty = true;
    touch.has_ended = false;
    touch.was_down = false;
    touch.palm.state = TouchPalmState::None;
    touch.state = TouchState::Hovering;
    touch.pinned.is_pinned = false;
    touch.speed.last_speed = 0.0;
    touch.speed.exceeded_count = 0;
    touch.hysteresis.x_motion_history = 0;
    tp.queued |= TOUCHPAD_EVENT_MOTION;
}

fn tp_begin_touch(tp: &mut Tp, t: usize, time: Usec) {
    let touch = &mut tp.touches[t];
    touch.dirty = true;
    touch.state = TouchState::Begin;
    touch.initial_time = time;
    touch.was_down = true;
    tp.nfingers_down += 1;
    touch.palm.time = time;
    touch.tap.is_thumb = false;
    touch.tap.is_palm = false;
    touch.speed.exceeded_count = 0;
    assert!(tp.nfingers_down >= 1);
    tp.hysteresis.last_motion_time = time;
}

/// Schedule a touch to be ended, based on either the events or some
/// attributes of the touch (size, pressure). In some cases we need to
/// resurrect a touch that has ended, so this doesn't actually end the touch
/// yet. All the TOUCH_MAYBE_END touches get properly ended once the device
/// state has been processed once and we know how many zombie touches we
/// need.
fn tp_maybe_end_touch(tp: &mut Tp, t: usize, _time: Usec) {
    match tp.touches[t].state {
        TouchState::None | TouchState::MaybeEnd => return,
        TouchState::End => {
            tp_log_bug_libinput!(tp, "touch {}: already in TOUCH_END\n", tp.touches[t].index);
            return;
        }
        TouchState::Hovering | TouchState::Begin | TouchState::Update => {}
    }

    if tp.touches[t].state != TouchState::Hovering {
        assert!(tp.nfingers_down >= 1);
        tp.nfingers_down -= 1;
        tp.touches[t].state = TouchState::MaybeEnd;
    } else {
        tp.touches[t].state = TouchState::None;
    }

    tp.touches[t].dirty = true;
}

/// Inverse to tp_maybe_end_touch(), restores a touch back to its previous
/// state.
fn tp_recover_ended_touch(tp: &mut Tp, t: usize) {
    tp.touches[t].dirty = true;
    tp.touches[t].state = TouchState::Update;
    tp.nfingers_down += 1;
}

/// End a touch, even if the touch sequence is still active.
/// Use tp_maybe_end_touch() instead.
fn tp_end_touch(tp: &mut Tp, t: usize, _time: Usec) {
    if tp.touches[t].state != TouchState::MaybeEnd {
        tp_log_bug_libinput!(
            tp,
            "touch {} should be MAYBE_END, is {}\n",
            tp.touches[t].index,
            tp.touches[t].state as u32
        );
        return;
    }

    let touch = &mut tp.touches[t];
    touch.dirty = true;
    touch.palm.state = TouchPalmState::None;
    touch.state = TouchState::End;
    touch.pinned.is_pinned = false;
    touch.palm.time = usec_from_uint64_t(0);
    touch.speed.exceeded_count = 0;
    tp.queued |= TOUCHPAD_EVENT_MOTION;
}

/// End the touch sequence on ABS_MT_TRACKING_ID -1 or when the BTN_TOOL_* 0 is received.
fn tp_end_sequence(tp: &mut Tp, t: usize, time: Usec) {
    tp.touches[t].has_ended = true;
    tp_maybe_end_touch(tp, t, time);
}

fn tp_stop_actions(tp: &mut Tp, time: Usec) {
    tp_edge_scroll_stop_events(tp, time);
    tp_gesture_cancel(tp, time);
    tp_tap_suspend(tp, time);
}

pub fn tp_get_delta(t: &TpTouch) -> DeviceCoords {
    let zero = DeviceCoords { x: 0, y: 0 };

    if t.history.count <= 1 {
        return zero;
    }

    let p0 = t.history.samples[tp_motion_history_offset(t, 0)].point;
    let p1 = t.history.samples[tp_motion_history_offset(t, 1)].point;
    DeviceCoords {
        x: p0.x - p1.x,
        y: p0.y - p1.y,
    }
}

fn rotated(tp: &Tp, usage: EvdevUsage, value: i32) -> i32 {
    if !tp.left_handed.rotate {
        return value;
    }

    let absinfo = match evdev_usage_enum(usage) {
        EVDEV_ABS_X | EVDEV_ABS_MT_POSITION_X => &tp.absinfo_x,
        EVDEV_ABS_Y | EVDEV_ABS_MT_POSITION_Y => &tp.absinfo_y,
        _ => std::process::abort(),
    };
    absinfo.maximum - (value - absinfo.minimum)
}

fn tp_process_absolute(tp: &mut Tp, e: &EvdevEvent, time: Usec) {
    let t = tp_current_touch(tp);

    match evdev_usage_enum(e.usage) {
        EVDEV_ABS_MT_POSITION_X => {
            tp_check_abs_axis_range(tp, e.usage, e.value);
            tp.touches[t].point.x = rotated(tp, e.usage, e.value);
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_MOTION;
        }
        EVDEV_ABS_MT_POSITION_Y => {
            tp_check_abs_axis_range(tp, e.usage, e.value);
            tp.touches[t].point.y = rotated(tp, e.usage, e.value);
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_MOTION;
        }
        EVDEV_ABS_MT_SLOT => {
            tp.slot = e.value as u32;
        }
        EVDEV_ABS_MT_TRACKING_ID => {
            if e.value != -1 {
                tp.nactive_slots += 1;
                tp_new_touch(tp, t, time);
            } else if tp.nactive_slots >= 1 {
                tp.nactive_slots -= 1;
                tp_end_sequence(tp, t, time);
            }
        }
        EVDEV_ABS_MT_PRESSURE => {
            tp.touches[t].pressure = e.value;
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_OTHERAXIS;
        }
        EVDEV_ABS_MT_TOOL_TYPE => {
            tp.touches[t].is_tool_palm = e.value == MT_TOOL_PALM;
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_OTHERAXIS;
        }
        EVDEV_ABS_MT_TOUCH_MAJOR => {
            tp.touches[t].major = e.value;
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_OTHERAXIS;
        }
        EVDEV_ABS_MT_TOUCH_MINOR => {
            tp.touches[t].minor = e.value;
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_OTHERAXIS;
        }
        _ => {}
    }
}

fn tp_process_absolute_st(tp: &mut Tp, e: &EvdevEvent, _time: Usec) {
    let t = tp_current_touch(tp);

    match evdev_usage_enum(e.usage) {
        EVDEV_ABS_X => {
            tp_check_abs_axis_range(tp, e.usage, e.value);
            tp.touches[t].point.x = rotated(tp, e.usage, e.value);
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_MOTION;
        }
        EVDEV_ABS_Y => {
            tp_check_abs_axis_range(tp, e.usage, e.value);
            tp.touches[t].point.y = rotated(tp, e.usage, e.value);
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_MOTION;
        }
        EVDEV_ABS_PRESSURE => {
            tp.touches[t].pressure = e.value;
            tp.touches[t].dirty = true;
            tp.queued |= TOUCHPAD_EVENT_OTHERAXIS;
        }
        _ => {}
    }
}

fn tp_restore_synaptics_touches(tp: &mut Tp, _time: Usec) {
    let nfake_touches = tp_fake_finger_count(tp);
    if nfake_touches < 3 {
        return;
    }

    if tp.nfingers_down >= nfake_touches
        || (tp.nfingers_down == tp.num_slots && nfake_touches == tp.num_slots)
    {
        return;
    }

    // Synaptics devices may end touch 2 on transition to/from
    // BTN_TOOL_TRIPLETAP and start it again on the next frame with
    // different coordinates (bz#91352, gitlab#434). We search the
    // touches we have, if there is one that has just ended despite us
    // being on tripletap, we move it back to update.
    //
    // Note: we only handle the transition from 2 to 3 touches, not the
    // other way round (see gitlab#434)
    for i in 0..tp.num_slots {
        let t = tp_get_touch(tp, i);

        if tp.touches[t].state != TouchState::MaybeEnd {
            continue;
        }

        // new touch, move it through begin to update immediately
        tp_recover_ended_touch(tp, t);
    }
}

fn tp_process_fake_touches(tp: &mut Tp, time: Usec) {
    let nfake_touches = tp_fake_finger_count(tp);
    if nfake_touches == FAKE_FINGER_OVERFLOW {
        return;
    }

    if tp.model_flags.synaptics_serial_touchpad {
        tp_restore_synaptics_touches(tp, time);
    }

    // ALPS serial touchpads always set 3 slots in the kernel, even
    // where they support less than that. So we get BTN_TOOL_TRIPLETAP
    // but never slot 2 because our slot count is wrong.
    // This also means that the third touch falls through the cracks and
    // is ignored.
    //
    // See https://gitlab.freedesktop.org/libinput/libinput/issues/408
    //
    // All touchpad devices have at least one slot so we only do this
    // for 2 touches or higher.
    if tp.model_flags.alps_serial_touchpad
        && nfake_touches > 1
        && tp.has_mt
        && nfake_touches > tp.nactive_slots
        && tp.nactive_slots < tp.num_slots
    {
        tp_log_bug_kernel!(
            tp,
            "Wrong slot count ({}), reducing to {}\n",
            tp.num_slots,
            tp.nactive_slots
        );
        // This should be safe since we fill the slots from the
        // first one so hiding the excessive slots shouldn't matter.
        // There are sequences where we could accidentally lose an
        // actual touch point but that requires specially crafted
        // sequences and let's deal with that when it happens.
        tp.num_slots = tp.nactive_slots;
    }

    let start = if tp.has_mt { tp.num_slots } else { 0 };
    for i in start..tp.ntouches {
        let t = tp_get_touch(tp, i);
        if i < nfake_touches {
            tp_new_touch(tp, t, time);
        } else {
            tp_end_sequence(tp, t, time);
        }
    }
}

fn tp_process_trackpoint_button(tp: &mut Tp, e: &EvdevEvent, time: Usec) {
    let Some(trackpoint) = tp.buttons.trackpoint.try_pin() else {
        return;
    };

    let dispatch = trackpoint.dispatch.get();

    let button = match evdev_usage_enum(e.usage) {
        EVDEV_BTN_0 => evdev_usage_from(EVDEV_BTN_LEFT),
        EVDEV_BTN_1 => evdev_usage_from(EVDEV_BTN_RIGHT),
        EVDEV_BTN_2 => evdev_usage_from(EVDEV_BTN_MIDDLE),
        _ => return,
    };

    let mut frame = evdev_frame_new(2);
    // PORT: the frame has room for two events, so appending one cannot fail.
    let _ = evdev_frame_append_one(&mut frame, button, e.value);
    evdev_frame_set_time(&mut frame, time);

    dispatch.process(&trackpoint, &mut frame, time);

    // PORT: listener calls that could not borrow `tp` during the trackpoint's dispatch (see TpDispatch).
    tp_run_pending_external_mouse_events(tp, time);
}

fn tp_process_key(tp: &mut Tp, e: &EvdevEvent, time: Usec) {
    // ignore kernel key repeat
    if e.value == 2 {
        return;
    }

    match evdev_usage_enum(e.usage) {
        EVDEV_BTN_LEFT | EVDEV_BTN_MIDDLE | EVDEV_BTN_RIGHT => tp_process_button(tp, e, time),
        EVDEV_BTN_TOUCH
        | EVDEV_BTN_TOOL_FINGER
        | EVDEV_BTN_TOOL_DOUBLETAP
        | EVDEV_BTN_TOOL_TRIPLETAP
        | EVDEV_BTN_TOOL_QUADTAP
        | EVDEV_BTN_TOOL_QUINTTAP => tp_fake_finger_set(tp, e.usage, e.value != 0),
        EVDEV_BTN_0 | EVDEV_BTN_1 | EVDEV_BTN_2 => tp_process_trackpoint_button(tp, e, time),
        _ => {}
    }
}

fn tp_process_msc(tp: &mut Tp, e: &EvdevEvent, _time: Usec) {
    // PORT: upstream returns early on MSC_TIMESTAMP (`evdev_usage_eq`), which makes the timestamp
    // PORT: quirk dead code; kept as upstream has it.
    if evdev_usage_eq(e.usage, EVDEV_MSC_TIMESTAMP) {
        return;
    }

    tp.quirks.msc_timestamp.now = usec_from_uint64_t(e.value as u64);
    tp.queued |= TOUCHPAD_EVENT_TIMESTAMP;
}

fn tp_unpin_finger(tp: &mut Tp, t: usize) {
    if !tp.touches[t].pinned.is_pinned {
        return;
    }

    let touch = &tp.touches[t];
    let delta = DeviceCoords {
        x: (touch.point.x - touch.pinned.center.x).abs(),
        y: (touch.point.y - touch.pinned.center.y).abs(),
    };

    let mm = tp_unit_delta_to_mm(tp, &delta);

    // 1.5mm movement -> unpin
    if mm.x.hypot(mm.y) >= 1.5 {
        tp.touches[t].pinned.is_pinned = false;
    }
}

fn tp_pin_fingers(tp: &mut Tp) {
    for t in tp.touches.iter_mut() {
        t.pinned.is_pinned = true;
        t.pinned.center = t.point;
    }
}

pub fn tp_touch_active(tp: &Tp, t: &TpTouch) -> bool {
    (t.state == TouchState::Begin || t.state == TouchState::Update)
        && t.palm.state == TouchPalmState::None
        && !t.pinned.is_pinned
        && !tp_thumb_ignored(tp, t)
        && tp_button_touch_active(tp, t)
        && tp_edge_scroll_touch_active(tp, t)
}

pub fn tp_touch_active_for_gesture(tp: &Tp, t: &TpTouch) -> bool {
    (t.state == TouchState::Begin || t.state == TouchState::Update)
        && t.palm.state == TouchPalmState::None
        && !t.pinned.is_pinned
        && !tp_thumb_ignored_for_gesture(tp, t)
        && tp_button_touch_active(tp, t)
        && tp_edge_scroll_touch_active(tp, t)
}

fn tp_palm_was_in_side_edge(tp: &Tp, t: &TpTouch) -> bool {
    t.palm.first.x < tp.palm.left_edge || t.palm.first.x > tp.palm.right_edge
}

fn tp_palm_was_in_top_edge(tp: &Tp, t: &TpTouch) -> bool {
    t.palm.first.y < tp.palm.upper_edge
}

fn tp_palm_in_side_edge(tp: &Tp, t: &TpTouch) -> bool {
    t.point.x < tp.palm.left_edge || t.point.x > tp.palm.right_edge
}

fn tp_palm_in_top_edge(tp: &Tp, t: &TpTouch) -> bool {
    t.point.y < tp.palm.upper_edge
}

fn tp_palm_in_edge(tp: &Tp, t: &TpTouch) -> bool {
    tp_palm_in_side_edge(tp, t) || tp_palm_in_top_edge(tp, t)
}

fn tp_palm_detect_dwt_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if tp.dwt.dwt_enabled && tp.dwt.keyboard_active && tp.touches[t].state == TouchState::Begin {
        tp.touches[t].palm.state = TouchPalmState::Typing;
        tp.touches[t].palm.first = tp.touches[t].point;
        return true;
    }

    if !tp.dwt.keyboard_active
        && tp.touches[t].state == TouchState::Update
        && tp.touches[t].palm.state == TouchPalmState::Typing
    {
        // If a touch has started before the first or after the last
        // key press, release it on timeout. Benefit: a palm rested
        // while typing on the touchpad will be ignored, but a touch
        // started once we stop typing will be able to control the
        // pointer (alas not tap, etc.).
        if usec_is_zero(tp.touches[t].palm.time)
            || usec_cmp(tp.touches[t].palm.time, tp.dwt.keyboard_last_press_time) > 0
        {
            tp.touches[t].palm.state = TouchPalmState::None;
            tp_log_debug!(
                tp,
                "palm: touch {} released, timeout after typing\n",
                tp.touches[t].index
            );
        }
    }

    false
}

fn tp_palm_detect_trackpoint_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if !tp.palm.monitor_trackpoint {
        return false;
    }

    if tp.touches[t].palm.state == TouchPalmState::None
        && tp.touches[t].state == TouchState::Begin
        && tp.palm.trackpoint_active
    {
        tp.touches[t].palm.state = TouchPalmState::Trackpoint;
        return true;
    }

    if tp.touches[t].palm.state == TouchPalmState::Trackpoint
        && tp.touches[t].state == TouchState::Update
        && !tp.palm.trackpoint_active
    {
        if usec_is_zero(tp.touches[t].palm.time)
            || usec_cmp(tp.touches[t].palm.time, tp.palm.trackpoint_last_event_time) > 0
        {
            tp.touches[t].palm.state = TouchPalmState::None;
            tp_log_debug!(
                tp,
                "palm: touch {} released, timeout after trackpoint\n",
                tp.touches[t].index
            );
        }
    }

    false
}

fn tp_palm_detect_tool_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if !tp.palm.use_mt_tool {
        return false;
    }

    let touch = &mut tp.touches[t];
    if touch.palm.state != TouchPalmState::None && touch.palm.state != TouchPalmState::ToolPalm {
        return false;
    }

    if touch.palm.state == TouchPalmState::None && touch.is_tool_palm {
        touch.palm.state = TouchPalmState::ToolPalm;
    } else if touch.palm.state == TouchPalmState::ToolPalm && !touch.is_tool_palm {
        touch.palm.state = TouchPalmState::None;
    }

    touch.palm.state == TouchPalmState::ToolPalm
}

fn tp_palm_detect_move_out_of_edge(tp: &Tp, t: &TpTouch, time: Usec) -> bool {
    let palm_timeout = usec_from_millis(200);
    let mut directions = 0;

    if usec_cmp(time, usec_add(t.palm.time, palm_timeout)) < 0 && !tp_palm_in_edge(tp, t) {
        if tp_palm_was_in_side_edge(tp, t) {
            directions = NE | E | SE | SW | W | NW;
        } else if tp_palm_was_in_top_edge(tp, t) {
            directions = S | SE | SW;
        }

        if directions != 0 {
            let delta = device_delta(t.point, t.palm.first);
            let dirs = phys_get_direction(tp_phys_delta(tp, delta));
            if (dirs & directions) != 0 && (dirs & !directions) == 0 {
                return true;
            }
        }
    }

    false
}

fn tp_palm_detect_multifinger(tp: &Tp, t: usize, _time: Usec) -> bool {
    if tp.nfingers_down < 2 {
        return false;
    }

    // If we have at least one other active non-palm touch make this
    // touch non-palm too. This avoids palm detection during two-finger
    // scrolling.
    //
    // Note: if both touches start in the palm zone within the same
    // frame the second touch will still be PALM_NONE and thus detected
    // here as non-palm touch. This is too niche to worry about for now.
    for (i, other) in tp.touches.iter().enumerate() {
        if i == t {
            continue;
        }

        if tp_touch_active(tp, other) && other.palm.state == TouchPalmState::None {
            return true;
        }
    }

    false
}

fn tp_palm_detect_touch_size_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if !tp.palm.use_size {
        return false;
    }

    // If a finger size is large enough for palm, we stick with that and
    // force the user to release and reset the finger
    let state = tp.touches[t].palm.state;
    if state != TouchPalmState::None && state != TouchPalmState::TouchSize {
        return false;
    }

    if tp.touches[t].major > tp.palm.size_threshold || tp.touches[t].minor > tp.palm.size_threshold
    {
        if state != TouchPalmState::TouchSize {
            tp_log_debug!(tp, "palm: touch {} size exceeded\n", tp.touches[t].index);
        }
        tp.touches[t].palm.state = TouchPalmState::TouchSize;
        return true;
    }

    false
}

fn tp_palm_detect_edge(tp: &mut Tp, t: usize, time: Usec) -> bool {
    if tp.touches[t].palm.state == TouchPalmState::Edge {
        if tp_palm_detect_multifinger(tp, t, time) {
            tp.touches[t].palm.state = TouchPalmState::None;
            tp_log_debug!(
                tp,
                "palm: touch {} is no longer palm, multiple fingers\n",
                tp.touches[t].index
            );

        // If labelled a touch as palm, we unlabel as palm when
        // we move out of the palm edge zone within the timeout,
        // provided the direction is within 45 degrees of the
        // horizontal.
        } else if tp_palm_detect_move_out_of_edge(tp, &tp.touches[t], time) {
            tp.touches[t].palm.state = TouchPalmState::None;
            tp_log_debug!(
                tp,
                "palm: touch {} is no longer palm, out of edge zone\n",
                tp.touches[t].index
            );
        }
        return false;
    }

    if tp_palm_detect_multifinger(tp, t, time) {
        return false;
    }

    // palm must start in exclusion zone, it's ok to move into
    // the zone without being a palm
    if tp.touches[t].state != TouchState::Begin || !tp_palm_in_edge(tp, &tp.touches[t]) {
        return false;
    }

    if tp_touch_get_edge(tp, &tp.touches[t]) & EDGE_RIGHT != 0 {
        return false;
    }

    tp.touches[t].palm.state = TouchPalmState::Edge;
    tp.touches[t].palm.time = time;
    tp.touches[t].palm.first = tp.touches[t].point;

    true
}

fn tp_palm_detect_pressure_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if !tp.palm.use_pressure {
        return false;
    }

    let touch = &mut tp.touches[t];
    if touch.palm.state != TouchPalmState::None && touch.palm.state != TouchPalmState::Pressure {
        return false;
    }

    if touch.pressure > tp.palm.pressure_threshold {
        touch.palm.state = TouchPalmState::Pressure;
    }

    touch.palm.state == TouchPalmState::Pressure
}

fn tp_palm_detect_arbitration_triggered(tp: &mut Tp, t: usize, _time: Usec) -> bool {
    if tp.arbitration.state == EvdevArbitrationState::NotActive {
        return false;
    }

    tp.touches[t].palm.state = TouchPalmState::Arbitration;

    true
}

fn tp_palm_detect(tp: &mut Tp, t: usize, time: Usec) {
    let oldstate = tp.touches[t].palm.state;

    let detected = tp_palm_detect_pressure_triggered(tp, t, time)
        || tp_palm_detect_arbitration_triggered(tp, t, time)
        || tp_palm_detect_dwt_triggered(tp, t, time)
        || tp_palm_detect_trackpoint_triggered(tp, t, time)
        || tp_palm_detect_tool_triggered(tp, t, time)
        || tp_palm_detect_touch_size_triggered(tp, t, time)
        || tp_palm_detect_edge(tp, t, time)
        // Pressure is highest priority because it cannot be released and
        // overrides all other checks. So we check once before anything else
        // in case pressure triggers on a non-palm touch. And again after
        // everything in case one of the others released but we have a
        // pressure trigger now.
        || tp_palm_detect_pressure_triggered(tp, t, time);

    if !detected {
        return;
    }

    // out:
    if oldstate == tp.touches[t].palm.state {
        return;
    }

    let palm_state = match tp.touches[t].palm.state {
        TouchPalmState::Edge => "edge",
        TouchPalmState::Typing => "typing",
        TouchPalmState::Trackpoint => "trackpoint",
        TouchPalmState::ToolPalm => "tool-palm",
        TouchPalmState::Pressure => "pressure",
        TouchPalmState::TouchSize => "touch size",
        TouchPalmState::Arbitration => "arbitration",
        TouchPalmState::None => std::process::abort(),
    };
    tp_log_debug!(
        tp,
        "palm: touch {} ({}), palm detected ({})\n",
        tp.touches[t].index,
        touch_state_to_str(tp.touches[t].state),
        palm_state
    );
}

fn tp_unhover_pressure(tp: &mut Tp, time: Usec) {
    let mut real_fingers_down = 0;

    let mut nfake_touches = tp_fake_finger_count(tp);
    if nfake_touches == FAKE_FINGER_OVERFLOW {
        nfake_touches = 0;
    }

    for i in 0..tp.num_slots {
        let t = tp_get_touch(tp, i);

        if tp.touches[t].state == TouchState::None {
            continue;
        }

        if tp.touches[t].dirty {
            if tp.touches[t].state == TouchState::Hovering {
                if tp.touches[t].pressure >= tp.pressure.high {
                    tp_log_debug!(tp, "pressure: begin touch {}\n", tp.touches[t].index);
                    // avoid jumps when landing a finger
                    tp_motion_history_reset(&mut tp.touches[t]);
                    tp_begin_touch(tp, t, time);
                }
                // don't unhover for pressure if we have too many
                // fake fingers down, see comment below. Except
                // for single-finger touches where the real touch
                // decides for the rest.
            } else if nfake_touches <= tp.num_slots || tp.num_slots == 1 {
                if tp.touches[t].pressure < tp.pressure.low {
                    tp_log_debug!(tp, "pressure: end touch {}\n", tp.touches[t].index);
                    tp_maybe_end_touch(tp, t, time);
                }
            }
        }

        if tp.touches[t].state == TouchState::Begin || tp.touches[t].state == TouchState::Update {
            real_fingers_down += 1;
        }
    }

    if nfake_touches <= tp.num_slots || tp.nfingers_down == 0 {
        return;
    }

    // if we have more fake fingers down than slots, we assume
    // _all_ fingers have enough pressure, even if some of the slotted
    // ones don't. Anything else gets insane quickly.
    if real_fingers_down > 0 {
        for t in 0..tp.touches.len() {
            if tp.touches[t].state == TouchState::Hovering {
                // avoid jumps when landing a finger
                tp_motion_history_reset(&mut tp.touches[t]);
                tp_begin_touch(tp, t, time);

                if tp.nfingers_down >= nfake_touches {
                    break;
                }
            }
        }
    }

    if tp.nfingers_down > nfake_touches || real_fingers_down == 0 {
        for i in (0..tp.ntouches).rev() {
            let t = tp_get_touch(tp, i);
            let state = tp.touches[t].state;

            if state == TouchState::Hovering
                || state == TouchState::None
                || state == TouchState::MaybeEnd
            {
                continue;
            }

            tp_maybe_end_touch(tp, t, time);

            if real_fingers_down > 0 && tp.nfingers_down == nfake_touches {
                break;
            }
        }
    }
}

fn tp_unhover_size(tp: &mut Tp, time: Usec) {
    let low = tp.touch_size.low;
    let high = tp.touch_size.high;

    // We require 5 slots for size handling, so we don't need to care
    // about fake touches here
    for i in 0..tp.num_slots {
        let t = tp_get_touch(tp, i);

        if tp.touches[t].state == TouchState::None {
            continue;
        }

        if !tp.touches[t].dirty {
            continue;
        }

        let (major, minor) = (tp.touches[t].major, tp.touches[t].minor);
        if tp.touches[t].state == TouchState::Hovering {
            if (major > high && minor > low) || (major > low && minor > high) {
                tp_log_debug!(tp, "touch-size: begin touch {}\n", tp.touches[t].index);
                // avoid jumps when landing a finger
                tp_motion_history_reset(&mut tp.touches[t]);
                tp_begin_touch(tp, t, time);
            }
        } else if major < low || minor < low {
            tp_log_debug!(tp, "touch-size: end touch {}\n", tp.touches[t].index);
            tp_maybe_end_touch(tp, t, time);
        }
    }
}

fn tp_unhover_fake_touches(tp: &mut Tp, time: Usec) {
    if tp.fake_touches == 0 && tp.nfingers_down == 0 {
        return;
    }

    let nfake_touches = tp_fake_finger_count(tp);
    if nfake_touches == FAKE_FINGER_OVERFLOW {
        return;
    }

    if tp.nfingers_down == nfake_touches
        && ((tp.nfingers_down == 0 && !tp_fake_finger_is_touching(tp))
            || (tp.nfingers_down > 0 && tp_fake_finger_is_touching(tp)))
    {
        return;
    }

    // if BTN_TOUCH is set and we have less fingers down than fake
    // touches, switch each hovering touch to BEGIN
    // until nfingers_down matches nfake_touches
    if tp_fake_finger_is_touching(tp) && tp.nfingers_down < nfake_touches {
        for t in 0..tp.touches.len() {
            if tp.touches[t].state == TouchState::Hovering {
                tp_begin_touch(tp, t, time);

                if tp.nfingers_down >= nfake_touches {
                    break;
                }
            }
        }
    }

    // if BTN_TOUCH is unset end all touches, we're hovering now. If we
    // have too many touches also end some of them. This is done in
    // reverse order.
    if tp.nfingers_down > nfake_touches || !tp_fake_finger_is_touching(tp) {
        for i in (0..tp.ntouches).rev() {
            let t = tp_get_touch(tp, i);

            if tp.touches[t].state == TouchState::Hovering
                || tp.touches[t].state == TouchState::None
            {
                continue;
            }

            tp_maybe_end_touch(tp, t, time);

            if tp_fake_finger_is_touching(tp) && tp.nfingers_down == nfake_touches {
                break;
            }
        }
    }
}

fn tp_unhover_touches(tp: &mut Tp, time: Usec) {
    if tp.pressure.use_pressure {
        tp_unhover_pressure(tp, time);
    } else if tp.touch_size.use_touch_size {
        tp_unhover_size(tp, time);
    } else {
        tp_unhover_fake_touches(tp, time);
    }
}

fn tp_position_fake_touches(tp: &mut Tp) {
    if tp_fake_finger_count(tp) <= tp.num_slots || tp.nfingers_down == 0 {
        return;
    }

    // We have at least one fake touch down. Find the top-most real
    // touch and copy its coordinates over to to all fake touches.
    // This is more reliable than just taking the first touch.
    let mut topmost: Option<usize> = None;
    for i in 0..tp.num_slots {
        let t = tp_get_touch(tp, i);
        if tp.touches[t].state == TouchState::End || tp.touches[t].state == TouchState::None {
            continue;
        }

        if topmost.is_none_or(|top| tp.touches[t].point.y < tp.touches[top].point.y) {
            topmost = Some(t);
        }
    }

    let Some(topmost) = topmost else {
        tp_log_bug_libinput!(tp, "Unable to find topmost touch\n");
        return;
    };

    let (point, pressure, dirty) = (
        tp.touches[topmost].point,
        tp.touches[topmost].pressure,
        tp.touches[topmost].dirty,
    );
    let start = if tp.has_mt { tp.num_slots } else { 1 };
    for i in start..tp.ntouches {
        let t = &mut tp.touches[i as usize];
        if t.state == TouchState::None {
            continue;
        }

        t.point = point;
        t.pressure = pressure;
        if !t.dirty {
            t.dirty = dirty;
        }
    }
}

fn tp_need_motion_history_reset(tp: &mut Tp) -> bool {
    let mut rc = false;

    // Changing the numbers of fingers can cause a jump in the
    // coordinates, always reset the motion history for all touches when
    // that happens.
    if tp.nfingers_down != tp.old_nfingers_down {
        return true;
    }

    // Quirk: if we had multiple events without x/y axis
    // information, the next x/y event is going to be a jump. So we
    // reset that touch to non-dirty effectively swallowing that event
    // and restarting with the next event again.
    if tp.model_flags.lenovo_t450_touchpad {
        if tp.queued & TOUCHPAD_EVENT_MOTION != 0 {
            if tp.quirks.nonmotion_event_count > 10 {
                tp.queued &= !TOUCHPAD_EVENT_MOTION;
                rc = true;
            }
            tp.quirks.nonmotion_event_count = 0;
        }

        if (tp.queued & (TOUCHPAD_EVENT_OTHERAXIS | TOUCHPAD_EVENT_MOTION))
            == TOUCHPAD_EVENT_OTHERAXIS
        {
            tp.quirks.nonmotion_event_count += 1;
        }
    }

    rc
}

fn tp_detect_jumps(tp: &mut Tp, t: usize, time: Usec) -> bool {
    // Reference interval from the touchpad the various thresholds
    // were measured from
    let mut reference_interval = usec_from_millis(12);

    // On some touchpads the firmware does funky stuff and we cannot
    // have our own jump detection, e.g. Lenovo Carbon X1 Gen 6 (see
    // issue #506)
    if tp.jump.detection_disabled {
        return false;
    }

    // We haven't seen pointer jumps on Wacom tablets yet, so exclude
    // those.
    if tp.model_flags.wacom_touchpad {
        return false;
    }

    if tp.touches[t].history.count == 0 {
        tp.touches[t].jumps.last_delta_mm = 0.0;
        return false;
    }

    // called before tp_motion_history_push, so offset 0 is the most
    // recent coordinate
    let touch = &tp.touches[t];
    let last = touch.history.samples[tp_motion_history_offset(touch, 0)];
    let tdelta = usec_delta(time, last.time);

    // For test devices we always force the time delta to 12, at least
    // until the test suite actually does proper intervals.
    if tp.model_flags.test_device {
        reference_interval = tdelta;
    }

    // If the last frame is more than 30ms ago, we have irregular
    // frames, who knows what's a pointer jump here and what's
    // legitimate movement....
    if usec_cmp(tdelta, usec_mul(reference_interval, 2.5)) > 0 || usec_is_zero(tdelta) {
        return false;
    }

    // We historically expected ~12ms frame intervals, so the numbers
    // below are normalized to that (and that's also where the
    // measured data came from)
    let delta = DeviceCoords {
        x: (touch.point.x - last.point.x).abs(),
        y: (touch.point.y - last.point.y).abs(),
    };
    let mm = tp_unit_delta_to_mm(tp, &delta);
    let abs_distance = mm.x.hypot(mm.y) * usec_as_uint64_t(reference_interval) as f64
        / usec_as_uint64_t(tdelta) as f64;
    let rel_distance = abs_distance - touch.jumps.last_delta_mm;

    // Special case for the ALPS devices in the Lenovo ThinkPad E465,
    // E550. These devices send occasional 4095/0 events on two fingers
    // before snapping back to the correct position.
    // https://gitlab.freedesktop.org/libinput/libinput/-/issues/492
    // The specific values are hardcoded here, if this ever happens on
    // any other device we can make it absmax/absmin instead.
    if tp.model_flags.alps_serial_touchpad && touch.point.x == 4095 && touch.point.y == 0 {
        tp.touches[t].point = last.point;
        return true;
    }

    // Cursor jump if:
    // - current single-event delta is >20mm, or
    // - we increased the delta by over 7mm within a 12ms frame.
    //   (12ms simply because that's what I measured)
    let is_jump = abs_distance > 20.0 || rel_distance > 7.0;
    tp.touches[t].jumps.last_delta_mm = abs_distance;

    is_jump
}

/// Rewrite the motion history so that previous points' timestamps are the
/// current point's timestamp minus whatever MSC_TIMESTAMP gives us.
///
/// This must be called before tp_motion_history_push()
fn tp_motion_history_fix_last(
    t: &mut TpTouch,
    jumping_interval: Usec,
    normal_interval: Usec,
    time: Usec,
) {
    if t.state != TouchState::Update {
        return;
    }

    // We know the coordinates are correct because the touchpad should
    // get that bit right. But the timestamps we got from the kernel are
    // messed up, so we go back in the history and fix them.
    //
    // This way the next delta is huge but it's over a large time, so
    // the pointer accel code should do the right thing.
    for i in 0..t.history.count {
        let p = tp_motion_history_offset(t, i);
        t.history.samples[p].time = usec_sub(
            usec_sub(time, jumping_interval),
            usec_mul(normal_interval, i as f64),
        );
    }
}

fn tp_process_msc_timestamp(tp: &mut Tp, time: Usec) {
    let m = tp.quirks.msc_timestamp;

    // Pointer jump detection based on MSC_TIMESTAMP: detect the 0 timestamp, check the interval on
    // the next event and then calculate the movement for one fictitious event instead, swallowing
    // all other movements (see upstream for the full event sequence).
    if usec_is_zero(m.now) {
        tp.quirks.msc_timestamp.state = TpJumpState::ExpectFirst;
        tp.quirks.msc_timestamp.interval = usec_from_uint64_t(0);
        return;
    }

    match m.state {
        TpJumpState::ExpectFirst => {
            if usec_cmp(m.now, usec_from_millis(20)) > 0 {
                tp.quirks.msc_timestamp.state = TpJumpState::Ignore;
            } else {
                tp.quirks.msc_timestamp.state = TpJumpState::ExpectDelay;
                tp.quirks.msc_timestamp.interval = m.now;
            }
        }
        TpJumpState::ExpectDelay => {
            if usec_cmp(m.now, usec_mul(m.interval, 2.0)) > 0 {
                // The current time is > 2 times the interval so we
                // have a jump. Fix the motion history
                let tdelta = usec_delta(m.now, m.interval);

                for t in tp.touches.iter_mut() {
                    tp_motion_history_fix_last(t, tdelta, m.interval, time);
                }
                tp.quirks.msc_timestamp.state = TpJumpState::Ignore;

                // We need to restart the acceleration filter to forget its
                // history. The current point becomes the first point in the
                // history there (including timestamp) and that accelerates
                // correctly.
                tp_filter_restart(tp, usec_sub(time, tdelta));
            }
        }
        TpJumpState::Ignore => {}
    }
}

fn tp_pre_process_state(tp: &mut Tp, time: Usec) {
    if tp.queued & TOUCHPAD_EVENT_TIMESTAMP != 0 {
        tp_process_msc_timestamp(tp, time);
    }

    tp_process_fake_touches(tp, time);
    tp_unhover_touches(tp, time);

    for t in 0..tp.touches.len() {
        if tp.touches[t].state == TouchState::MaybeEnd {
            tp_end_touch(tp, t, time);
        }

        // Ignore motion when pressure/touch size fell below the
        // threshold, thus ending the touch
        let touch = &mut tp.touches[t];
        if touch.state == TouchState::End && touch.history.count > 0 {
            touch.point = touch.history.samples[tp_motion_history_offset(touch, 0)].point;
        }
    }
}

fn tp_process_state(tp: &mut Tp, time: Usec) {
    let mut restart_filter = false;
    let mut have_new_touch = false;
    let mut speed_exceeded_count = 0;

    tp_position_fake_touches(tp);

    let want_motion_reset = tp_need_motion_history_reset(tp);

    for t in 0..tp.touches.len() {
        if tp.touches[t].state == TouchState::None {
            continue;
        }

        let touch = &mut tp.touches[t];
        if want_motion_reset {
            tp_motion_history_reset(touch);
            touch.quirks.reset_motion_history = true;
        } else if touch.quirks.reset_motion_history {
            tp_motion_history_reset(touch);
            touch.quirks.reset_motion_history = false;
        }

        if !touch.dirty {
            // A non-dirty touch must be below the speed limit
            if touch.speed.exceeded_count > 0 {
                touch.speed.exceeded_count -= 1;
            }

            speed_exceeded_count = speed_exceeded_count.max(touch.speed.exceeded_count);

            // A touch that hasn't moved must be in the same
            // position, so let's add this to the motion
            // history.
            tp_motion_history_push(touch, time);
            continue;
        }

        if tp_detect_jumps(tp, t, time) {
            if !tp.semi_mt {
                if let Some(device) = tp.device.try_pin() {
                    // PORT: evdev_log_msg_ratelimit takes the limit in a `Mut`; the touchpad's lives in `Tp`.
                    let warning = Mut::new(tp.jump.warning);
                    evdev_log_bug_kernel_ratelimit!(
                        device,
                        &warning,
                        "Touch jump detected and discarded.\nSee {}/touchpad-jumping-cursors.html for details\n",
                        crate::libinput::HTTP_DOC_LINK
                    );
                    tp.jump.warning = warning.get();
                }
            }
            tp_motion_history_reset(&mut tp.touches[t]);
        }

        tp_thumb_update_touch(tp, t, time);
        tp_palm_detect(tp, t, time);
        tp_detect_wobbling(tp, t, time);
        tp_motion_hysteresis(tp, t);
        tp_motion_history_push(&mut tp.touches[t], time);

        // Touch speed handling: if we'are above the threshold,
        // count each event that we're over the threshold up to 10
        // events. Count down when we are below the speed.
        //
        // Take the touch with the highest speed excess, if it is
        // above a certain threshold (5, see below), assume a
        // dropped finger is a thumb.
        //
        // Yes, this relies on the touchpad to keep sending us
        // events even if the finger doesn't move, otherwise we
        // never count down. Let's see how far we get with that.
        let touch = &mut tp.touches[t];
        if touch.speed.last_speed > THUMB_IGNORE_SPEED_THRESHOLD {
            if touch.speed.exceeded_count < 15 {
                touch.speed.exceeded_count += 1;
            }
        } else if touch.speed.exceeded_count > 0 {
            touch.speed.exceeded_count -= 1;
        }

        speed_exceeded_count = speed_exceeded_count.max(touch.speed.exceeded_count);

        tp_calculate_motion_speed(tp, t, time);

        tp_unpin_finger(tp, t);

        if tp.touches[t].state == TouchState::Begin {
            have_new_touch = true;
            restart_filter = true;
        }
    }
    let _ = speed_exceeded_count;

    if tp.thumb.detect_thumbs && have_new_touch && tp.nfingers_down >= 2 {
        tp_thumb_update_multifinger(tp);
    }

    if restart_filter {
        tp_filter_restart(tp, time);
    }

    tp_button_handle_state(tp, time);
    tp_edge_scroll_handle_state(tp, time);

    // We have a physical button down event on a clickpad. To avoid
    // spurious pointer moves by the clicking finger we pin all fingers.
    // We unpin fingers when they move more then a certain threshold to
    // to allow drag and drop.
    if (tp.queued & TOUCHPAD_EVENT_BUTTON_PRESS) != 0 && tp.buttons.is_clickpad {
        tp_pin_fingers(tp);
    }

    tp_gesture_update_finger_state(tp, time);
}

fn tp_post_process_state(tp: &mut Tp, _time: Usec) {
    for t in tp.touches.iter_mut() {
        if !t.dirty {
            continue;
        }

        if t.state == TouchState::End {
            if t.has_ended {
                t.state = TouchState::None;
            } else {
                t.state = TouchState::Hovering;
            }
        } else if t.state == TouchState::Begin {
            t.state = TouchState::Update;
        }

        t.dirty = false;
    }

    tp.old_nfingers_down = tp.nfingers_down;
    tp.buttons.old_state = tp.buttons.state;

    tp.queued = TOUCHPAD_EVENT_NONE;

    if tp.nfingers_down == 0 {
        tp_thumb_reset(tp);
    }

    tp_tap_post_process_state(tp);
    tp_button_post_process_state(tp);
}

fn tp_post_events(tp: &mut Tp, time: Usec) {
    let mut ignore_motion = false;

    // Only post (top) button events while suspended
    if tp_device_is_suspended(tp) {
        tp_post_button_events(tp, time);
        return;
    }

    ignore_motion |= tp_tap_handle_state(tp, time) != 0;
    ignore_motion |= tp_post_button_events(tp, time) != 0;

    if tp.palm.trackpoint_active || tp.dwt.keyboard_active {
        tp_edge_scroll_stop_events(tp, time);
        tp_gesture_cancel(tp, time);
        return;
    }

    if ignore_motion {
        tp_edge_scroll_stop_events(tp, time);
        tp_gesture_cancel_motion_gestures(tp, time);
        tp_gesture_post_events(tp, time, true);
        return;
    }

    if tp_edge_scroll_post_events(tp, time) != 0 {
        return;
    }

    tp_gesture_post_events(tp, time, false);
}

fn tp_apply_rotation(tp: &mut Tp) {
    if tp.left_handed.want_rotate == tp.left_handed.rotate {
        return;
    }

    if tp.nfingers_down != 0 {
        return;
    }

    tp.left_handed.rotate = tp.left_handed.want_rotate;

    tp_log_debug!(
        tp,
        "touchpad-rotation: rotation is {}\n",
        if tp.left_handed.rotate { "on" } else { "off" }
    );
}

pub(crate) fn tp_handle_state(tp: &mut Tp, time: Usec) {
    tp_pre_process_state(tp, time);
    tp_process_state(tp, time);
    tp_post_events(tp, time);
    tp_post_process_state(tp, time);

    tp_clickpad_middlebutton_apply_config(tp);
    tp_apply_rotation(tp);
    tp_run_pending_rotation_change(tp);
    tp_3fg_drag_apply_config(tp);
}

/// Runs the `tp_change_rotation` of a left-handed change that happened while `tp` was borrowed (see `TpDispatch`).
fn tp_run_pending_rotation_change(tp: &mut Tp) {
    let Some(d) = tp.self_.try_pin() else { return };
    if !d.pending_rotation_change.replace(false) {
        return;
    }
    if let Some(device) = tp.device.try_pin() {
        tp_change_rotation(tp, &device, Notify::DoNotify);
    }
}

#[allow(dead_code)] // `_unused_` upstream: a debugging aid that nothing calls.
fn tp_debug_touch_state(tp: &Tp, device: &EvdevDevice) {
    let mut buf = String::new();

    for (i, t) in tp.touches.iter().enumerate() {
        if i >= tp.nfingers_down as usize {
            break;
        }
        buf.push_str(&format!(
            "slot {}: {:04}/{:04} p{:03} {} |",
            i,
            t.point.x,
            t.point.y,
            t.pressure,
            if tp_touch_active(tp, t) {
                ""
            } else {
                "inactive"
            }
        ));
    }
    if !buf.is_empty() {
        evdev_log_debug!(device, "touch state: {}\n", buf);
    }
}

fn tp_interface_process_event(tp: &mut Tp, e: &EvdevEvent, time: Usec) {
    match evdev_event_type(e) {
        EV_ABS => {
            if tp.has_mt {
                tp_process_absolute(tp, e, time);
            } else {
                tp_process_absolute_st(tp, e, time);
            }
        }
        EV_KEY => tp_process_key(tp, e, time),
        EV_MSC => tp_process_msc(tp, e, time),
        EV_SYN => tp_handle_state(tp, time),
        _ => {}
    }
}

/// `tp_interface_process`: the `process` member of the dispatch interface.
pub fn tp_interface_process(tp: &mut Tp, frame: &EvdevFrame, time: Usec) {
    let events = evdev_frame_get_events(frame);
    let Some(ev_syn) = events.last() else { return };

    if evdev_usage_enum(ev_syn.usage) == EVDEV_SYN_REPORT {
        // A SYN_REPORT 1 event is a kernel-inserted SYN_REPORT.
        // This happens most commonly on key repeat but in the
        // touchpad code this causes issues with
        // timestamp deltas (see e.g. #1145).
        //
        // Let's drop this frame, hoping it wasn't important.
        if ev_syn.value == 1 {
            return;
        }
    } else {
        tp_log_bug_libinput!(tp, "Terminating event is not a SYN_REPORT");
    }

    for e in events {
        tp_interface_process_event(tp, e, time);
    }
}

fn tp_remove_sendevents(tp: &mut Tp) {
    tp_timer_cancel(&tp.palm.trackpoint_timer);
    tp_timer_cancel(&tp.dwt.keyboard_timer);

    if tp.buttons.trackpoint.valid() && tp.palm.monitor_trackpoint {
        if let Some(l) = &tp.palm.trackpoint_listener {
            libinput_device_remove_event_listener(l);
        }
    }

    for kbd in &tp.dwt.paired_keyboard_list {
        libinput_device_remove_event_listener(&kbd.listener);
    }

    for mouse in std::mem::take(&mut tp.sendevents.external_mice_list) {
        evdev_paired_device_destroy(&mouse);
    }

    if tp.lid_switch.lid_switch.valid() {
        if let Some(l) = &tp.lid_switch.listener {
            libinput_device_remove_event_listener(l);
        }
    }

    if tp.tablet_mode_switch.tablet_mode_switch.valid() {
        if let Some(l) = &tp.tablet_mode_switch.listener {
            libinput_device_remove_event_listener(l);
        }
    }
}

/// `tp_interface_remove`
pub fn tp_interface_remove(tp: &mut Tp) {
    tp_timer_cancel(&tp.arbitration.arbitration_timer);

    for kbd in std::mem::take(&mut tp.dwt.paired_keyboard_list) {
        evdev_paired_device_destroy(&kbd);
    }
    tp.dwt.keyboard_active = false;

    tp_remove_tap(tp);
    tp_remove_buttons(tp);
    tp_remove_sendevents(tp);
    tp_remove_edge_scroll(tp);
    tp_remove_gesture(tp);
}

/// `tp_interface_destroy`
pub fn tp_interface_destroy(tp: &mut Tp) {
    tp_timer_destroy(&tp.arbitration.arbitration_timer);
    tp_timer_destroy(&tp.palm.trackpoint_timer);
    tp_timer_destroy(&tp.dwt.keyboard_timer);
    tp_timer_destroy(&tp.tap.timer);
    tp_timer_destroy(&tp.gesture.finger_count_switch_timer);
    tp_timer_destroy(&tp.gesture.hold_timer);
    tp_timer_destroy(&tp.gesture.drag_3fg_timer);
    tp_timer_destroy(&tp.gesture.drag_3fg_or_swipe_timer);
}

fn tp_release_fake_touches(tp: &mut Tp) {
    tp.fake_touches = 0;
}

fn tp_clear_state(tp: &mut Tp) {
    let now = tp_now(tp);

    // Unroll the touchpad state.
    // Release buttons first. If tp is a clickpad, the button event
    // must come before the touch up. If it isn't, the order doesn't
    // matter anyway
    //
    // Then cancel all timeouts on the taps, triggering the last set
    // of events.
    //
    // Then lift all touches so the touchpad is in a neutral state.
    //
    // Then reset thumb state.
    tp_release_all_buttons(tp, now);
    tp_release_all_taps(tp, now);

    for t in 0..tp.touches.len() {
        tp_end_sequence(tp, t, now);
    }
    tp_release_fake_touches(tp);

    tp_thumb_reset(tp);

    tp_handle_state(tp, now);
}

fn tp_suspend(tp: &mut Tp, trigger: u32) {
    if tp.suspend_reason & trigger != 0 {
        return;
    }

    if tp.suspend_reason == 0 {
        tp_clear_state(tp);

        // On devices with top softwarebuttons we don't actually suspend the
        // device, to keep the "trackpoint" buttons working. tp_post_events()
        // will only send events for the trackpoint while suspended.
        if tp.buttons.has_topbuttons {
            if let Some(device) = tp.device.try_pin() {
                crate::evdev::evdev_notify_suspended_device(&device);
            }
            // Enlarge topbutton area while suspended
            tp_init_top_softbuttons(tp, 3.0);
        } else {
            if let Some(device) = tp.device.try_pin() {
                crate::evdev::evdev_device_suspend(&device);
            }
            // PORT: the dispatch's suspend, called by evdev_device_suspend while `tp` is borrowed.
            tp_run_pending_interface_suspend(tp);
        }
    }

    // out:
    tp.suspend_reason |= trigger;
}

/// Runs the `suspend` member of the dispatch interface if evdev.c called it while `tp` was borrowed.
fn tp_run_pending_interface_suspend(tp: &mut Tp) {
    let Some(d) = tp.self_.try_pin() else { return };
    if d.pending_interface_suspend.replace(false) {
        tp_interface_suspend(tp);
    }
}

/// `tp_interface_suspend`
pub fn tp_interface_suspend(tp: &mut Tp) {
    tp_clear_state(tp);
}

fn tp_sync_touch(tp: &mut Tp, evdev: &dyn TpEvdev, t: usize, slot: u32) {
    let touch = &mut tp.touches[t];
    touch.point.x = evdev
        .fetch_slot_value(slot, code_of(EVDEV_ABS_MT_POSITION_X))
        .unwrap_or_else(|| evdev.get_event_value(EV_ABS, code_of(EVDEV_ABS_X)));
    touch.point.y = evdev
        .fetch_slot_value(slot, code_of(EVDEV_ABS_MT_POSITION_Y))
        .unwrap_or_else(|| evdev.get_event_value(EV_ABS, code_of(EVDEV_ABS_Y)));
    touch.pressure = evdev
        .fetch_slot_value(slot, code_of(EVDEV_ABS_MT_PRESSURE))
        .unwrap_or_else(|| evdev.get_event_value(EV_ABS, code_of(EVDEV_ABS_PRESSURE)));

    if let Some(v) = evdev.fetch_slot_value(slot, code_of(EVDEV_ABS_MT_TOUCH_MAJOR)) {
        touch.major = v;
    }
    if let Some(v) = evdev.fetch_slot_value(slot, code_of(EVDEV_ABS_MT_TOUCH_MINOR)) {
        touch.minor = v;
    }

    if let Some(tracking_id) = evdev.fetch_slot_value(slot, code_of(EVDEV_ABS_MT_TRACKING_ID)) {
        if tracking_id != -1 {
            tp.nactive_slots += 1;
        }
    }
}

fn tp_sync_slots(tp: &mut Tp, evdev: &dyn TpEvdev) {
    // Always sync the first touch so we get ABS_X/Y synced on
    // single-touch touchpads
    tp_sync_touch(tp, evdev, 0, 0);
    for i in 1..tp.num_slots {
        tp_sync_touch(tp, evdev, i as usize, i);
    }
}

fn tp_resume(tp: &mut Tp, trigger: u32) {
    tp.suspend_reason &= !trigger;
    if tp.suspend_reason != 0 {
        return;
    }

    if tp.buttons.has_topbuttons {
        // tap state-machine is offline while suspended, reset state
        tp_clear_state(tp);
        // restore original topbutton area size
        tp_init_top_softbuttons(tp, 1.0);
        if let Some(device) = tp.device.try_pin() {
            crate::evdev::evdev_notify_resumed_device(&device);
        }
    } else if let Some(device) = tp.device.try_pin() {
        crate::evdev::evdev_device_resume(&device);
    }

    if let Some(device) = tp.device.try_pin() {
        let evdev = device.evdev.borrow(); // leaf
        tp_sync_slots(tp, &*evdev);
    }
}

/// `tp_resume` for callers outside this file.
pub fn tp_resume_trigger(tp: &mut Tp, trigger: u32) {
    tp_resume(tp, trigger);
}

/// `tp_suspend` for callers outside this file.
pub fn tp_suspend_trigger(tp: &mut Tp, trigger: u32) {
    tp_suspend(tp, trigger);
}

fn tp_trackpoint_timeout(tp: &mut Tp, now: Usec) {
    if tp.palm.trackpoint_active {
        tp_tap_resume(tp, now);
        tp.palm.trackpoint_active = false;
    }
    tp.palm.trackpoint_event_count = 0;
}

/// `tp_trackpoint_event`: the trackpoint's event listener.
pub fn tp_trackpoint_event(tp: &mut Tp, time: Usec, event_type: LibinputEventType) {
    if !tp.palm.dwtp_enabled {
        return;
    }

    // Buttons do not count as trackpad activity, as people may use
    // the trackpoint buttons in combination with the touchpad.
    if event_type == LibinputEventType::PointerButton {
        return;
    }

    tp.palm.trackpoint_last_event_time = time;
    tp.palm.trackpoint_event_count += 1;

    // Require at least three events before enabling palm detection
    if tp.palm.trackpoint_event_count < 3 {
        tp_timer_set(
            &tp.palm.trackpoint_timer,
            usec_add(time, DEFAULT_TRACKPOINT_EVENT_TIMEOUT),
        );
        return;
    }

    if !tp.palm.trackpoint_active {
        tp_stop_actions(tp, time);
        tp.palm.trackpoint_active = true;
    }

    tp_timer_set(&tp.palm.trackpoint_timer, usec_add(time, tp.palm.timeout));
}

fn tp_keyboard_timeout(tp: &mut Tp, now: Usec) {
    if tp.dwt.dwt_enabled && tp.dwt.key_mask.iter().any(|&b| b) {
        tp_timer_set(&tp.dwt.keyboard_timer, usec_add(now, tp.dwt.timeout));
        tp.dwt.keyboard_last_press_time = now;
        tp_log_debug!(tp, "palm: keyboard timeout refresh\n");
        return;
    }

    tp_tap_resume(tp, now);

    tp.dwt.keyboard_active = false;

    tp_log_debug!(tp, "palm: keyboard timeout\n");
}

// Linux key codes (input-event-codes.h) used by the dwt key classification.
const KEY_ESC: u32 = 1;
const KEY_TAB: u32 = 15;
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_KPASTERISK: u32 = 55;
const KEY_LEFTALT: u32 = 56;
const KEY_CAPSLOCK: u32 = 58;
const KEY_F1: u32 = 59;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_RIGHTALT: u32 = 100;
const KEY_LEFTMETA: u32 = 125;
const KEY_RIGHTMETA: u32 = 126;
const KEY_COMPOSE: u32 = 127;
const KEY_FN: u32 = 0x1d0;

fn tp_key_is_shift(keycode: u32) -> bool {
    keycode == KEY_LEFTSHIFT || keycode == KEY_RIGHTSHIFT
}

fn tp_key_is_modifier(keycode: u32) -> bool {
    matches!(
        keycode,
        // Ignore modifiers to be responsive to ctrl-click, alt-tab, etc.
        KEY_LEFTCTRL
            | KEY_RIGHTCTRL
            | KEY_LEFTALT
            | KEY_RIGHTALT
            | KEY_LEFTSHIFT
            | KEY_RIGHTSHIFT
            | KEY_FN
            | KEY_CAPSLOCK
            | KEY_TAB
            | KEY_COMPOSE
            | KEY_RIGHTMETA
            | KEY_LEFTMETA
    )
}

fn tp_key_ignore_for_dwt(keycode: u32) -> bool {
    // Ignore keys not part of the "typewriter set", i.e. F-keys,
    // multimedia keys, numpad, etc.

    if tp_key_is_modifier(keycode) {
        return false;
    }

    match keycode {
        KEY_ESC | KEY_KPASTERISK => true,
        _ => keycode >= KEY_F1,
    }
}

/// `long_set_bit`/`long_clear_bit` on a key bitmask.
fn tp_key_mask_set(mask: &mut [bool], key: u32, value: bool) {
    // PORT: upstream's bitmasks hold KEY_CNT bits and keyboard events never carry a larger code.
    if let Some(bit) = mask.get_mut(key as usize) {
        *bit = value;
    }
}

/// `tp_keyboard_event`: the paired keyboard's event listener, after the event type check.
/// PORT: the listener extracts the key and its state from the `LIBINPUT_EVENT_KEYBOARD_KEY` event.
pub fn tp_keyboard_event(tp: &mut Tp, time: Usec, key: u32, pressed: bool) {
    let timeout;

    // Only trigger the timer on key down.
    if !pressed {
        tp_key_mask_set(&mut tp.dwt.key_mask, key, false);
        tp_key_mask_set(&mut tp.dwt.mod_mask, key, false);
        return;
    }

    if !tp.dwt.dwt_enabled {
        return;
    }

    if tp_key_ignore_for_dwt(key) {
        return;
    }

    // modifier keys don't trigger disable-while-typing so things like
    // ctrl+zoom or ctrl+click are possible.
    // The exception is shift which we don't trigger DWT for on its own
    // but we do trigger DWT for once we type some other key.
    let is_modifier = tp_key_is_modifier(key);
    if is_modifier {
        if !tp_key_is_shift(key) {
            tp_key_mask_set(&mut tp.dwt.mod_mask, key, true);
        }
        return;
    }

    if !tp.dwt.keyboard_active {
        // This is the first non-modifier key press. Check if the
        // modifier mask is set. If any modifier is down we don't
        // trigger dwt because it's likely to be combination like
        // Ctrl+S or similar
        if tp.dwt.mod_mask.iter().any(|&b| b) {
            return;
        }

        tp_stop_actions(tp, time);
        tp.dwt.keyboard_active = true;
        timeout = DEFAULT_KEYBOARD_ACTIVITY_TIMEOUT_1;
    } else {
        timeout = tp.dwt.timeout;
    }

    tp.dwt.keyboard_last_press_time = time;
    tp_key_mask_set(&mut tp.dwt.key_mask, key, true);
    tp_timer_set(&tp.dwt.keyboard_timer, usec_add(time, timeout));
}

/// Whether the weak device pointer points to `device` (upstream compares the raw pointers).
fn wp_is(wp: &Wp<EvdevDevice>, device: &EvdevDevice) -> bool {
    wp.try_pin().is_some_and(|d| std::ptr::eq(&*d, device))
}

fn tp_want_dwt(touchpad: &EvdevDevice, keyboard: &EvdevDevice) -> bool {
    let vendor_tp = crate::evdev::evdev_device_get_id_vendor(touchpad);
    let vendor_kbd = crate::evdev::evdev_device_get_id_vendor(keyboard);
    let product_tp = crate::evdev::evdev_device_get_id_product(touchpad);
    let product_kbd = crate::evdev::evdev_device_get_id_product(keyboard);

    // External touchpads with the same vid/pid as the keyboard are
    // considered a happy couple
    if touchpad.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 {
        return vendor_tp == vendor_kbd && product_tp == product_kbd;
    }

    if keyboard.tags.get() & EVDEV_TAG_INTERNAL_KEYBOARD != 0 {
        return true;
    }

    // keyboard is not tagged as internal keyboard and it's not part of
    // a combo
    false
}

fn tp_dwt_pair_keyboard(tp: &mut Tp, touchpad: &EvdevDevice, keyboard: &EvdevDevice) {
    if keyboard.tags.get() & EVDEV_TAG_KEYBOARD == 0 {
        return;
    }

    if !tp_want_dwt(touchpad, keyboard) {
        return;
    }

    let mut count = 0;
    for _ in &tp.dwt.paired_keyboard_list {
        count += 1;
        if count > 3 {
            evdev_log_info!(touchpad, "too many internal keyboards for dwt\n");
            break;
        }
    }

    let kbd = Rc::new(EvdevPairedDevice {
        device: Mut::new(keyboard.base.self_.get()),
        listener: libinput_device_init_event_listener(),
        flags: Mut::new(0),
    });
    let this = tp.self_.clone();
    libinput_device_add_event_listener(
        keyboard,
        &kbd.listener,
        Rc::new(move |time, event| {
            if libinput_event_get_type(event) != LibinputEventType::KeyboardKey {
                return;
            }
            let Some(kbdev) = libinput_event_get_keyboard_event(event) else {
                return;
            };
            let key = libinput_event_keyboard_get_key(kbdev);
            let pressed = libinput_event_keyboard_get_key_state(kbdev) == LibinputKeyState::Pressed;
            if let Some(d) = this.try_pin() {
                tp_keyboard_event(&mut d.tp.borrow_mut(), time, key, pressed);
            }
        }),
    );
    tp.dwt.paired_keyboard_list.insert(0, kbd);
    evdev_log_debug!(
        touchpad,
        "palm: dwt activated with {}<->{}\n",
        touchpad.devname.get(),
        keyboard.devname.get()
    );
}

fn tp_pair_trackpoint(tp: &mut Tp, touchpad: &EvdevDevice, trackpoint: &EvdevDevice) {
    let bus_trp = trackpoint.evdev.borrow().get_id_bustype();

    if trackpoint.tags.get() & EVDEV_TAG_TRACKPOINT == 0 {
        return;
    }

    let tp_is_internal = touchpad.tags.get() & EVDEV_TAG_INTERNAL_TOUCHPAD != 0;
    let trp_is_internal = bus_trp != i32::from(hypertk_evdev::BUS_USB)
        && bus_trp != i32::from(hypertk_evdev::BUS_BLUETOOTH);

    if !tp.buttons.trackpoint.valid() && tp_is_internal && trp_is_internal {
        // Don't send any pending releases to the new trackpoint
        tp.buttons.active_is_topbutton = false;
        tp.buttons.trackpoint = trackpoint.base.self_.get();
        if tp.palm.monitor_trackpoint {
            let this = tp.self_.clone();
            if let Some(listener) = &tp.palm.trackpoint_listener {
                libinput_device_add_event_listener(
                    trackpoint,
                    listener,
                    Rc::new(move |time, event| {
                        // PORT: upstream checks dwtp_enabled before the event type; both checks only
                        // PORT: return, and testing the type first keeps the buttons the touchpad forwards to
                        // PORT: the trackpoint (while `tp` is borrowed) from borrowing it again.
                        let event_type = libinput_event_get_type(event);
                        if event_type == LibinputEventType::PointerButton {
                            return;
                        }
                        if let Some(d) = this.try_pin() {
                            match d.tp.try_borrow_mut() {
                                Ok(mut tp) => tp_trackpoint_event(&mut tp, time, event_type),
                                // PORT: re-entrant call while the touchpad forwards a button to the trackpoint,
                                // PORT: see `pending_trackpoint_events`.
                                Err(_) => d.pending_trackpoint_events.push((time, event_type)),
                            }
                        }
                    }),
                );
            }
        }
    }
}

fn tp_lid_switch_event(tp: &mut Tp, state: LibinputSwitchState) {
    match state {
        LibinputSwitchState::Off => {
            tp_resume(tp, SUSPEND_LID);
            tp_log_debug!(tp, "lid: resume touchpad\n");
        }
        LibinputSwitchState::On => {
            tp_suspend(tp, SUSPEND_LID);
            tp_log_debug!(tp, "lid: suspending touchpad\n");
        }
    }
}

fn tp_tablet_mode_switch_event(tp: &mut Tp, state: LibinputSwitchState) {
    match state {
        LibinputSwitchState::Off => {
            tp_resume(tp, SUSPEND_TABLET_MODE);
            tp_log_debug!(tp, "tablet-mode: resume touchpad\n");
        }
        LibinputSwitchState::On => {
            tp_suspend(tp, SUSPEND_TABLET_MODE);
            tp_log_debug!(tp, "tablet-mode: suspending touchpad\n");
        }
    }
}

/// The listener closure of `tp_lid_switch_event`/`tp_tablet_mode_switch_event`: the event checks of the C
/// function, then the touchpad borrow.
fn tp_switch_listener(
    this: Wp<TpDispatch>,
    which: LibinputSwitch,
    f: fn(&mut Tp, LibinputSwitchState),
) -> EventListenerNotify {
    Rc::new(move |_time, event| {
        if libinput_event_get_type(event) != LibinputEventType::SwitchToggle {
            return;
        }

        let Some(swev) = libinput_event_get_switch_event(event) else {
            return;
        };
        if libinput_event_switch_get_switch(swev) != which {
            return;
        }

        let state = libinput_event_switch_get_switch_state(swev);
        if let Some(d) = this.try_pin() {
            f(&mut d.tp.borrow_mut(), state);
        }
    })
}

fn tp_pair_lid_switch(tp: &mut Tp, touchpad: &EvdevDevice, lid_switch: &EvdevDevice) {
    if lid_switch.tags.get() & EVDEV_TAG_LID_SWITCH == 0 {
        return;
    }

    if touchpad.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 {
        return;
    }

    if !tp.lid_switch.lid_switch.valid() {
        evdev_log_debug!(
            touchpad,
            "lid: activated for {}<->{}\n",
            touchpad.devname.get(),
            lid_switch.devname.get()
        );

        if let Some(listener) = &tp.lid_switch.listener {
            libinput_device_add_event_listener(
                lid_switch,
                listener,
                tp_switch_listener(tp.self_.clone(), LibinputSwitch::Lid, tp_lid_switch_event),
            );
        }
        tp.lid_switch.lid_switch = lid_switch.base.self_.get();
    }
}

fn tp_pair_tablet_mode_switch(
    tp: &mut Tp,
    touchpad: &EvdevDevice,
    tablet_mode_switch: &EvdevDevice,
) {
    if tablet_mode_switch.tags.get() & EVDEV_TAG_TABLET_MODE_SWITCH == 0 {
        return;
    }

    if tp.tablet_mode_switch.tablet_mode_switch.valid() {
        return;
    }

    if touchpad.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 {
        return;
    }

    if crate::evdev::evdev_device_has_model_quirk(touchpad, Quirk::ModelTabletModeNoSuspend) {
        return;
    }

    evdev_log_debug!(
        touchpad,
        "tablet-mode: activated for {}<->{}\n",
        touchpad.devname.get(),
        tablet_mode_switch.devname.get()
    );

    if let Some(listener) = &tp.tablet_mode_switch.listener {
        libinput_device_add_event_listener(
            tablet_mode_switch,
            listener,
            tp_switch_listener(
                tp.self_.clone(),
                LibinputSwitch::TabletMode,
                tp_tablet_mode_switch_event,
            ),
        );
    }
    tp.tablet_mode_switch.tablet_mode_switch = tablet_mode_switch.base.self_.get();

    if crate::evdev::evdev_device_switch_get_state(tablet_mode_switch, LibinputSwitch::TabletMode)
        == LibinputSwitchState::On
    {
        tp_suspend(tp, SUSPEND_TABLET_MODE);
    }
}

/// `enum notify`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notify {
    DontNotify,
    DoNotify,
}

fn tp_change_rotation(tp: &mut Tp, device: &EvdevDevice, notify: Notify) {
    let tablet_device = tp.left_handed.tablet_device.clone();

    if !tp.left_handed.must_rotate {
        return;
    }

    let touchpad_is_left = device.left_handed.borrow().enabled;
    let tablet_is_left = tp.left_handed.tablet_left_handed_state;

    tp.left_handed.want_rotate = touchpad_is_left || tablet_is_left;

    tp_apply_rotation(tp);

    if notify == Notify::DoNotify {
        if let Some(tablet_device) = tablet_device.try_pin() {
            let dispatch = tablet_device.dispatch.get();

            if dispatch.has_left_handed_toggle() {
                dispatch.left_handed_toggle(&tablet_device, tp.left_handed.want_rotate);
            }
        }
    }
}

fn tp_pair_tablet(tp: &mut Tp, touchpad: &EvdevDevice, tablet: &EvdevDevice) {
    if !tp.left_handed.must_rotate {
        return;
    }

    if tablet.seat_caps.get() & EVDEV_DEVICE_TABLET == 0 {
        return;
    }

    if libinput_device_get_device_group(touchpad) != libinput_device_get_device_group(tablet) {
        return;
    }

    tp.left_handed.tablet_device = tablet.base.self_.get();

    evdev_log_debug!(
        touchpad,
        "touchpad-rotation: {} will rotate {}\n",
        touchpad.devname.get(),
        tablet.devname.get()
    );

    if libinput_device_config_left_handed_get(tablet) != 0 {
        tp.left_handed.want_rotate = true;
        tp.left_handed.tablet_left_handed_state = true;
        tp_change_rotation(tp, touchpad, Notify::DontNotify);
    }
}

/// `tp_external_mouse_event` after the event type check: `device` is the event's device.
fn tp_external_mouse_event(tp: &mut Tp, device: &EvdevDevice) {
    for paired in tp.sendevents.external_mice_list.clone() {
        if wp_is(&paired.device.get(), device) {
            paired.flags.set(paired.flags.get() | MOUSE_HAS_SENT_EVENTS);
            // In theory we should be waiting for a neutral state here but
            // that's hopefully niche enough. tp_suspend() clears our state
            // anyway.
            if tp.sendevents.current_mode == LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE
            {
                tp_suspend(tp, SUSPEND_EXTERNAL_MOUSE);
            }
            break;
        }
    }
}

/// Runs the `tp_trackpoint_event` and `tp_external_mouse_event` calls that arrived while `tp` was borrowed (see
/// `TpDispatch`).
pub(crate) fn tp_run_pending_external_mouse_events(tp: &mut Tp, _time: Usec) {
    let Some(d) = tp.self_.try_pin() else { return };
    // PORT: the trackpoint listener is added first (tp_interface_device_added pairs the trackpoint before external
    // PORT: mice), so its calls run first; queued calls of several events are not interleaved per event.
    for (time, event_type) in d.pending_trackpoint_events.take() {
        tp_trackpoint_event(tp, time, event_type);
    }
    for device in d.pending_external_mouse_events.take() {
        if let Some(device) = device.try_pin() {
            tp_external_mouse_event(tp, &device);
        }
    }
}

fn tp_pair_external_mouse(tp: &mut Tp, mouse: &EvdevDevice) {
    if mouse.tags.get() & EVDEV_TAG_EXTERNAL_MOUSE == 0 {
        return;
    }

    let paired = Rc::new(EvdevPairedDevice {
        device: Mut::new(mouse.base.self_.get()),
        listener: libinput_device_init_event_listener(),
        flags: Mut::new(0),
    });
    let this = tp.self_.clone();
    libinput_device_add_event_listener(
        mouse,
        &paired.listener,
        Rc::new(move |_time, event| {
            let type_ = libinput_event_get_type(event) as u32;
            if type_ < LibinputEventType::PointerMotion as u32
                || type_ >= LibinputEventType::TouchDown as u32
            {
                return;
            }

            let device = libinput_event_get_device(event);
            let Some(d) = this.try_pin() else { return };
            match d.tp.try_borrow_mut() {
                Ok(mut tp) => tp_external_mouse_event(&mut tp, &device),
                // PORT: re-entrant call while the touchpad forwards a button to this device, see TpDispatch.
                Err(_) => d.pending_external_mouse_events.push(device.downgrade()),
            }
        }),
    );
    tp.sendevents.external_mice_list.insert(0, paired);
}

/// `tp_interface_device_added`
pub fn tp_interface_device_added(device: &EvdevDevice, added_device: &EvdevDevice) {
    let d = tp_dispatch_of(device);
    let mut tp = d.tp.borrow_mut();
    tp_pair_trackpoint(&mut tp, device, added_device);
    tp_dwt_pair_keyboard(&mut tp, device, added_device);
    tp_pair_lid_switch(&mut tp, device, added_device);
    tp_pair_tablet_mode_switch(&mut tp, device, added_device);
    tp_pair_tablet(&mut tp, device, added_device);
    tp_pair_external_mouse(&mut tp, added_device);
}

/// `tp_interface_device_removed`
pub fn tp_interface_device_removed(device: &EvdevDevice, removed_device: &EvdevDevice) {
    let d = tp_dispatch_of(device);
    let mut tp = d.tp.borrow_mut();

    if wp_is(&tp.buttons.trackpoint, removed_device) {
        // Clear any pending releases for the trackpoint
        if evdev_usage_ne(tp.buttons.active, 0) && tp.buttons.active_is_topbutton {
            tp.buttons.active = evdev_usage_from_uint32_t(0);
            tp.buttons.active_is_topbutton = false;
        }
        if tp.palm.monitor_trackpoint {
            if let Some(l) = &tp.palm.trackpoint_listener {
                libinput_device_remove_event_listener(l);
            }
        }
        tp.buttons.trackpoint = Wp::null();
    }

    for kbd in tp.dwt.paired_keyboard_list.clone() {
        if wp_is(&kbd.device.get(), removed_device) {
            evdev_paired_device_destroy(&kbd);
            tp.dwt.paired_keyboard_list.retain(|k| !Rc::ptr_eq(k, &kbd));
            tp.dwt.keyboard_active = false;
        }
    }

    if wp_is(&tp.lid_switch.lid_switch, removed_device) {
        if let Some(l) = &tp.lid_switch.listener {
            libinput_device_remove_event_listener(l);
        }
        tp.lid_switch.lid_switch = Wp::null();
        tp_resume(&mut tp, SUSPEND_LID);
    }

    if wp_is(&tp.tablet_mode_switch.tablet_mode_switch, removed_device) {
        if let Some(l) = &tp.tablet_mode_switch.listener {
            libinput_device_remove_event_listener(l);
        }
        tp.tablet_mode_switch.tablet_mode_switch = Wp::null();
        tp_resume(&mut tp, SUSPEND_TABLET_MODE);
    }

    let mut have_external_mouse_sending_events = false;
    for mouse in tp.sendevents.external_mice_list.clone() {
        if wp_is(&mouse.device.get(), removed_device) {
            evdev_paired_device_destroy(&mouse);
            tp.sendevents
                .external_mice_list
                .retain(|m| !Rc::ptr_eq(m, &mouse));
        } else if mouse.flags.get() & MOUSE_HAS_SENT_EVENTS != 0 {
            have_external_mouse_sending_events = true;
        }
    }
    if tp.sendevents.current_mode == LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE
        && !have_external_mouse_sending_events
    {
        tp_resume(&mut tp, SUSPEND_EXTERNAL_MOUSE);
    }

    if wp_is(&tp.left_handed.tablet_device, removed_device) {
        tp.left_handed.tablet_device = Wp::null();
        tp.left_handed.tablet_left_handed_state = false;

        // Slight awkwardness: removing the tablet causes the
        // touchpad to rotate back to normal if only the tablet was
        // set to left-handed. Niche case, nothing to worry about
        tp_change_rotation(&mut tp, device, Notify::DoNotify);
    }
}

fn evdev_tag_touchpad_internal(device: &EvdevDevice) {
    device
        .tags
        .set((device.tags.get() | EVDEV_TAG_INTERNAL_TOUCHPAD) & !EVDEV_TAG_EXTERNAL_TOUCHPAD);
}

fn evdev_tag_touchpad_external(device: &EvdevDevice) {
    device
        .tags
        .set((device.tags.get() | EVDEV_TAG_EXTERNAL_TOUCHPAD) & !EVDEV_TAG_INTERNAL_TOUCHPAD);
}

fn evdev_tag_touchpad(device: &EvdevDevice, udev_device: &hypertk_uevent::Device) {
    if let Some(prop) = udev_device.property_value("ID_INPUT_TOUCHPAD_INTEGRATION") {
        if prop == "internal" {
            evdev_tag_touchpad_internal(device);
            return;
        }

        if prop == "external" {
            evdev_tag_touchpad_external(device);
            return;
        }

        evdev_log_info!(device, "tagged with unknown value {}\n", prop);
    }

    // The hwdb is the authority on integration, these heuristics are
    // the fallback only (they precede the hwdb too).
    //
    // Simple approach:
    // Bluetooth touchpads are considered external, anything else is
    // internal. Except the ones from some vendors that only make external
    // touchpads.
    let (bustype, vendor) = {
        let evdev = device.evdev.borrow(); // leaf
        (evdev.get_id_bustype(), evdev.get_id_vendor())
    };

    if bustype == i32::from(hypertk_evdev::BUS_BLUETOOTH) {
        evdev_tag_touchpad_external(device);
    } else {
        evdev_tag_touchpad_internal(device);
    }

    // Logitech does not have internal touchpads
    if vendor == VENDOR_ID_LOGITECH {
        evdev_tag_touchpad_external(device);
    }

    // Wacom makes touchpads, but not internal ones
    if device.model_flags.get() & crate::evdev::EVDEV_MODEL_WACOM_TOUCHPAD != 0 {
        evdev_tag_touchpad_external(device);
    }

    if device.tags.get() & (EVDEV_TAG_EXTERNAL_TOUCHPAD | EVDEV_TAG_INTERNAL_TOUCHPAD) == 0 {
        evdev_log_bug_libinput!(device, "Internal or external? Please file a bug.\n");
        evdev_tag_touchpad_external(device);
    }
}

fn tp_arbitration_timeout(tp: &mut Tp, _now: Usec) {
    if tp.arbitration.state != EvdevArbitrationState::NotActive {
        tp.arbitration.state = EvdevArbitrationState::NotActive;
    }
}

/// `tp_interface_toggle_touch`: the `touch_arbitration_toggle` member of the dispatch interface.
pub fn tp_interface_toggle_touch(
    tp: &mut Tp,
    which: EvdevArbitrationState,
    _rect: Option<&PhysRect>,
    time: Usec,
) {
    if which == tp.arbitration.state {
        return;
    }

    match which {
        EvdevArbitrationState::IgnoreAll | EvdevArbitrationState::IgnoreRect => {
            tp_timer_cancel(&tp.arbitration.arbitration_timer);
            tp_clear_state(tp);
            tp.arbitration.state = which;
        }
        EvdevArbitrationState::NotActive => {
            // if in-kernel arbitration is in use and there is a touch
            // and a pen in proximity, lifting the pen out of proximity
            // causes a touch begin for the touch. On a hand-lift the
            // proximity out precedes the touch up by a few ms, so we
            // get what looks like a tap. Fix this by delaying
            // arbitration by just a little bit so that any touch in
            // event is caught as palm touch.
            tp_timer_set(&tp.arbitration.arbitration_timer, usec_add_millis(time, 90));
        }
    }
}

/// Called when the tablet toggles to left-handed
fn tp_interface_left_handed_toggled(tp: &mut Tp, device: &EvdevDevice, left_handed_enabled: bool) {
    if !tp.left_handed.tablet_device.valid() {
        return;
    }

    evdev_log_debug!(
        device,
        "touchpad-rotation: tablet is {}\n",
        if left_handed_enabled {
            "left-handed"
        } else {
            "right-handed"
        }
    );

    // Our left-handed config is independent even though rotation is
    // locked. So we rotate when either device is left-handed. But it
    // can only be actually changed when the device is in a neutral
    // state, hence the want_rotate.
    tp.left_handed.tablet_left_handed_state = left_handed_enabled;
    tp_change_rotation(tp, device, Notify::DontNotify);
}

/// `tp_interface_disable_feature`
pub fn tp_interface_disable_feature(tp: &mut Tp, feature: LibinputFeature) {
    match feature {
        LibinputFeature::TouchpadJumpDetection => tp.jump.detection_disabled = true,
        LibinputFeature::TouchpadHysteresis => tp.hysteresis.enabled = false,
        LibinputFeature::TouchpadPalmDetection => {
            tp.palm.use_mt_tool = false;
            tp.palm.use_pressure = false;
            tp.palm.use_size = false;
            tp.palm.right_edge = i32::MAX;
            tp.palm.left_edge = i32::MIN;
            tp.palm.upper_edge = i32::MIN;
        }
        _ => {}
    }
}

fn tp_init_touch(t: &mut TpTouch, index: u32) {
    t.has_ended = true;
    t.index = index;
}

fn tp_disable_abs_mt(device: &EvdevDevice) {
    let mut evdev = device.evdev.borrow_mut(); // leaf
    for code in code_of(EVDEV_ABS_MT_SLOT)..=hypertk_evdev::ABS_MAX {
        let _ = evdev.disable_event_code(EV_ABS, code);
    }
}

fn tp_init_slots(tp: &mut Tp, device: &EvdevDevice) -> bool {
    let max_touches = [
        (EVDEV_BTN_TOOL_QUINTTAP, 5),
        (EVDEV_BTN_TOOL_QUADTAP, 4),
        (EVDEV_BTN_TOOL_TRIPLETAP, 3),
        (EVDEV_BTN_TOOL_DOUBLETAP, 2),
    ];
    let mut n_btn_tool_touches = 1;

    let absinfo = device
        .evdev
        .borrow()
        .get_abs_info(code_of(EVDEV_ABS_MT_SLOT))
        .copied();
    if let Some(absinfo) = absinfo {
        tp.num_slots = (absinfo.maximum + 1) as u32;
        tp.slot = absinfo.value as u32;
        tp.has_mt = true;
    } else {
        tp.num_slots = 1;
        tp.slot = 0;
        tp.has_mt = false;
    }

    tp.semi_mt = device.evdev.borrow().has_property(INPUT_PROP_SEMI_MT);

    // Semi-mt devices are not reliable for true multitouch data, so we
    // simply pretend they're single touch touchpads with BTN_TOOL bits.
    // Synaptics:
    // Terrible resolution when two fingers are down,
    // causing scroll jumps. The single-touch emulation ABS_X/Y is
    // accurate but the ABS_MT_POSITION touchpoints report the bounding
    // box and that causes jumps. See https://bugzilla.redhat.com/1235175
    // Elantech:
    // On three-finger taps/clicks, one slot doesn't get a coordinate
    // assigned. See https://bugs.freedesktop.org/show_bug.cgi?id=93583
    // Alps:
    // If three fingers are set down in the same frame, one slot has the
    // coordinates 0/0 and may not get updated for several frames.
    // See https://bugzilla.redhat.com/show_bug.cgi?id=1295073
    //
    // The HP Pavilion DM4 touchpad has random jumps in slots, including
    // for single-finger movement. See fdo bug 91135
    if tp.semi_mt
        || crate::evdev::evdev_device_has_model_quirk(device, Quirk::ModelHpPavilionDm4Touchpad)
    {
        tp.num_slots = 1;
        tp.slot = 0;
        tp.has_mt = false;
    }

    if !tp.has_mt {
        tp_disable_abs_mt(device);
    }

    for (code, ntouches) in max_touches {
        if device.evdev.borrow().has_event_code(EV_KEY, code_of(code)) {
            n_btn_tool_touches = ntouches;
            break;
        }
    }

    tp.ntouches = tp.num_slots.max(n_btn_tool_touches);
    tp.touches = vec![TpTouch::default(); tp.ntouches as usize];

    for i in 0..tp.ntouches {
        tp_init_touch(&mut tp.touches[i as usize], i);
    }

    tp_sync_slots(tp, &*device.evdev.borrow());

    // Some touchpads don't reset BTN_TOOL_FINGER on touch up and only
    // change to/from it when BTN_TOOL_DOUBLETAP is set. This causes us
    // to ignore the first touches events until a two-finger gesture is
    // performed.
    if device
        .evdev
        .borrow()
        .get_event_value(EV_KEY, code_of(EVDEV_BTN_TOOL_FINGER))
        != 0
    {
        tp_fake_finger_set(tp, evdev_usage_from(EVDEV_BTN_TOOL_FINGER), true);
    }

    true
}

fn tp_init_accel(tp: &mut Tp, which: LibinputConfigAccelProfile) -> bool {
    let res_x = tp.absinfo_x.resolution;
    let res_y = tp.absinfo_y.resolution;

    // Not all touchpads report the same amount of units/mm (resolution).
    // Normalize motion events to the default mouse DPI as base
    // (unaccelerated) speed. This also evens out any differences in x
    // and y resolution, so that a circle on the
    // touchpad does not turn into an ellipse on the screen.
    tp.accel.x_scale_coeff = (DEFAULT_MOUSE_DPI / 25.4) / res_x as f64;
    tp.accel.y_scale_coeff = (DEFAULT_MOUSE_DPI / 25.4) / res_y as f64;
    tp.accel.xy_scale_coeff = 1.0 * res_x as f64 / res_y as f64;

    // PORT: a bare `Tp` in unit tests has no device to hold the filter.
    let Some(device) = tp.device.try_pin() else {
        return true;
    };
    let dpi = device.dpi.get();
    let use_v_avg = device.use_velocity_averaging.get();

    let filter = if which == LibinputConfigAccelProfile::Flat {
        crate::filter::create_pointer_accelerator_filter_touchpad_flat(dpi)
    } else if which == LibinputConfigAccelProfile::Custom {
        crate::filter::create_custom_accelerator_filter()
    } else if crate::evdev::evdev_device_has_model_quirk(&device, Quirk::ModelLenovoX230)
        || device.model_flags.get() & crate::evdev::EVDEV_MODEL_LENOVO_X220_TOUCHPAD_FW81 != 0
    {
        crate::filter::create_pointer_accelerator_filter_lenovo_x230(dpi, use_v_avg)
    } else {
        let mut eds_threshold = usec_from_uint64_t(0);
        let mut eds_value = usec_from_uint64_t(0);

        if device.evdev.borrow().get_id_bustype() == i32::from(hypertk_evdev::BUS_BLUETOOTH) {
            eds_threshold = usec_from_millis(50);
            eds_value = usec_from_millis(10);
        }
        crate::filter::create_pointer_accelerator_filter_touchpad(
            dpi,
            eds_threshold,
            eds_value,
            use_v_avg,
        )
    };

    crate::evdev::evdev_device_init_pointer_acceleration(&device, filter);

    // PORT: `device->pointer.config.set_profile = tp_accel_config_set_profile` is installed by
    // PORT: tp_init (`TpAccelConfig`), not here: this function also runs inside that config call.

    true
}

/// `device->pointer.config` with the touchpad's `set_profile` (`tp_accel_config_set_profile`);
/// every other member is the evdev one.
pub struct TpAccelConfig {
    pub tp: Wp<TpDispatch>,
}

impl ConfigAccel for TpAccelConfig {
    fn available(&self, device: &EvdevDevice) -> i32 {
        crate::evdev::EvdevAccelConfig.available(device)
    }
    fn set_speed(&self, device: &EvdevDevice, speed: f64) -> LibinputConfigStatus {
        crate::evdev::EvdevAccelConfig.set_speed(device, speed)
    }
    fn get_speed(&self, device: &EvdevDevice) -> f64 {
        crate::evdev::EvdevAccelConfig.get_speed(device)
    }
    fn get_default_speed(&self, device: &EvdevDevice) -> f64 {
        crate::evdev::EvdevAccelConfig.get_default_speed(device)
    }
    fn get_profiles(&self, device: &EvdevDevice) -> u32 {
        crate::evdev::EvdevAccelConfig.get_profiles(device)
    }
    fn set_profile(
        &self,
        device: &EvdevDevice,
        profile: LibinputConfigAccelProfile,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();

        let Some(filter) = device.pointer.filter.take() else {
            return LibinputConfigStatus::Unsupported;
        };
        if crate::filter::filter_get_type(&*filter) == profile {
            device.pointer.filter.set(Some(filter));
            return LibinputConfigStatus::Success;
        }

        let speed = crate::filter::filter_get_speed(&*filter);

        if tp_init_accel(&mut tp, profile) {
            tp_accel_config_set_speed(device, speed);
            crate::filter::filter_destroy(Some(filter));
        } else {
            device.pointer.filter.set(Some(filter));
            return LibinputConfigStatus::Unsupported;
        }

        LibinputConfigStatus::Success
    }
    fn get_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        crate::evdev::EvdevAccelConfig.get_profile(device)
    }
    fn get_default_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        crate::evdev::EvdevAccelConfig.get_default_profile(device)
    }
    fn set_accel_config(
        &self,
        device: &EvdevDevice,
        accel_config: &LibinputConfigAccel,
    ) -> LibinputConfigStatus {
        crate::evdev::EvdevAccelConfig.set_accel_config(device, accel_config)
    }
}

fn tp_accel_config_set_speed(device: &EvdevDevice, speed: f64) -> LibinputConfigStatus {
    let mut filter = device.pointer.filter.borrow_mut(); // leaf
    let Some(filter) = filter.as_mut() else {
        return LibinputConfigStatus::Invalid;
    };
    if !crate::filter::filter_set_speed(&mut **filter, speed) {
        return LibinputConfigStatus::Invalid;
    }
    LibinputConfigStatus::Success
}

fn tp_scroll_get_methods(tp: &Tp) -> u32 {
    let mut methods = LibinputConfigScrollMethod::Edge as u32;

    // Any movement with more than one finger has random cursor
    // jumps. Don't allow for 2fg scrolling on this device, see
    // fdo bug 91135
    if tp.model_flags_hp_pavilion_dm4() {
        return LibinputConfigScrollMethod::Edge as u32;
    }

    if tp.ntouches >= 2 {
        methods |= LibinputConfigScrollMethod::TwoFg as u32;
    }

    methods
}

impl Tp {
    fn model_flags_hp_pavilion_dm4(&self) -> bool {
        // PORT: evdev_device_has_model_quirk(QUIRK_MODEL_HP_PAVILION_DM4_TOUCHPAD); resolved lazily.
        self.device.try_pin().is_some_and(|d| {
            crate::libinput::libinput_device_has_model_quirk(&d, Quirk::ModelHpPavilionDm4Touchpad)
        })
    }
}

fn tp_scroll_get_default_method(tp: &Tp) -> LibinputConfigScrollMethod {
    let methods = tp_scroll_get_methods(tp);

    let method = if methods & LibinputConfigScrollMethod::TwoFg as u32 != 0 {
        LibinputConfigScrollMethod::TwoFg
    } else {
        LibinputConfigScrollMethod::Edge
    };

    if methods & method as u32 == 0 {
        tp_log_bug_libinput!(tp, "invalid default scroll method {}\n", method as u32);
    }
    method
}

/// The touchpad's `ConfigScrollMethod` (`tp->scroll.config_method`).
pub struct TpScrollConfig {
    pub tp: Wp<TpDispatch>,
}

impl crate::libinput_private::ConfigScrollMethod for TpScrollConfig {
    fn get_methods(&self, _device: &EvdevDevice) -> u32 {
        tp_scroll_get_methods(&self.tp.pin().tp.borrow())
    }
    fn set_method(
        &self,
        _device: &EvdevDevice,
        method: LibinputConfigScrollMethod,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();
        let time = tp_now(&tp);

        if method == tp.scroll.method {
            return LibinputConfigStatus::Success;
        }

        tp_edge_scroll_stop_events(&mut tp, time);
        tp_gesture_stop_twofinger_scroll(&mut tp, time);

        tp.scroll.method = method;

        LibinputConfigStatus::Success
    }
    fn get_method(&self, _device: &EvdevDevice) -> LibinputConfigScrollMethod {
        self.tp.pin().tp.borrow().scroll.method
    }
    fn get_default_method(&self, _device: &EvdevDevice) -> LibinputConfigScrollMethod {
        tp_scroll_get_default_method(&self.tp.pin().tp.borrow())
    }
    fn set_button(&self, _device: &EvdevDevice, _button: u32) -> LibinputConfigStatus {
        LibinputConfigStatus::Unsupported
    }
    fn get_button(&self, _device: &EvdevDevice) -> u32 {
        0
    }
    fn get_default_button(&self, _device: &EvdevDevice) -> u32 {
        0
    }
    fn set_button_lock(
        &self,
        _device: &EvdevDevice,
        _state: crate::libinput::LibinputConfigScrollButtonLockState,
    ) -> LibinputConfigStatus {
        LibinputConfigStatus::Unsupported
    }
    fn get_button_lock(
        &self,
        _device: &EvdevDevice,
    ) -> crate::libinput::LibinputConfigScrollButtonLockState {
        crate::libinput::LibinputConfigScrollButtonLockState::Disabled
    }
    fn get_default_button_lock(
        &self,
        _device: &EvdevDevice,
    ) -> crate::libinput::LibinputConfigScrollButtonLockState {
        crate::libinput::LibinputConfigScrollButtonLockState::Disabled
    }
}

/// `tp_scroll_config_natural_get_default`
fn tp_scroll_config_natural_get_default(device: &EvdevDevice) -> i32 {
    (crate::evdev::evdev_device_has_model_quirk(device, Quirk::ModelAppleTouchpad)
        || crate::evdev::evdev_device_has_model_quirk(device, Quirk::ModelAppleTouchpadOnebutton))
        as i32
}

/// `device->scroll.config_natural` with the touchpad's `get_default_enabled`; every other member is the evdev one.
pub struct TpNaturalScrollConfig;

impl ConfigNaturalScroll for TpNaturalScrollConfig {
    fn has(&self, device: &EvdevDevice) -> i32 {
        crate::evdev::EvdevNaturalScrollConfig.has(device)
    }
    fn set_enabled(&self, device: &EvdevDevice, enabled: i32) -> LibinputConfigStatus {
        crate::evdev::EvdevNaturalScrollConfig.set_enabled(device, enabled)
    }
    fn get_enabled(&self, device: &EvdevDevice) -> i32 {
        crate::evdev::EvdevNaturalScrollConfig.get_enabled(device)
    }
    fn get_default_enabled(&self, device: &EvdevDevice) -> i32 {
        tp_scroll_config_natural_get_default(device)
    }
}

fn tp_init_scroll(tp: &mut Tp, device: &EvdevDevice) {
    tp_edge_scroll_init(tp);

    crate::evdev::evdev_init_natural_scroll(device);
    // Override natural scroll config for Apple touchpads
    device
        .base
        .config
        .natural_scroll
        .set(Some(Rc::new(TpNaturalScrollConfig)));
    device.scroll.borrow_mut().natural_scrolling_enabled =
        tp_scroll_config_natural_get_default(device) != 0;

    tp.scroll.method = tp_scroll_get_default_method(tp);
    device
        .base
        .config
        .scroll_method
        .set(Some(Rc::new(TpScrollConfig {
            tp: tp.self_.clone(),
        })));

    // In mm for touchpads with valid resolution, see tp_init_accel()
    let mut scroll = device.scroll.borrow_mut(); // leaf
    scroll.threshold = 0.0;
    scroll.direction_lock_threshold = 5.0;
}

/// The touchpad's `ConfigDwt` (`tp->dwt.config`).
pub struct TpDwtConfig {
    pub tp: Wp<TpDispatch>,
}

fn tp_dwt_default_enabled(_tp: &Tp) -> bool {
    true
}

fn tp_dwt_config_get_default_timeout(_device: &EvdevDevice) -> Usec {
    DEFAULT_KEYBOARD_ACTIVITY_TIMEOUT_2
}

impl ConfigDwt for TpDwtConfig {
    fn is_available(&self, _device: &EvdevDevice) -> i32 {
        1
    }
    fn set_enabled(
        &self,
        _device: &EvdevDevice,
        enable: LibinputConfigDwtState,
    ) -> LibinputConfigStatus {
        // PORT: the INVALID return for out-of-range enum values cannot happen in Rust.
        self.tp.pin().tp.borrow_mut().dwt.dwt_enabled = enable == LibinputConfigDwtState::Enabled;

        LibinputConfigStatus::Success
    }
    fn get_enabled(&self, _device: &EvdevDevice) -> LibinputConfigDwtState {
        if self.tp.pin().tp.borrow().dwt.dwt_enabled {
            LibinputConfigDwtState::Enabled
        } else {
            LibinputConfigDwtState::Disabled
        }
    }
    fn get_default_enabled(&self, _device: &EvdevDevice) -> LibinputConfigDwtState {
        if tp_dwt_default_enabled(&self.tp.pin().tp.borrow()) {
            LibinputConfigDwtState::Enabled
        } else {
            LibinputConfigDwtState::Disabled
        }
    }
    fn set_timeout(&self, _device: &EvdevDevice, timeout: Usec) -> LibinputConfigStatus {
        if usec_cmp(timeout, usec_from_millis(100)) < 0
            || usec_cmp(timeout, usec_from_millis(5000)) > 0
        {
            return LibinputConfigStatus::Invalid;
        }

        self.tp.pin().tp.borrow_mut().dwt.timeout = timeout;

        LibinputConfigStatus::Success
    }
    fn get_timeout(&self, _device: &EvdevDevice) -> Usec {
        self.tp.pin().tp.borrow().dwt.timeout
    }
    fn get_default_timeout(&self, device: &EvdevDevice) -> Usec {
        tp_dwt_config_get_default_timeout(device)
    }
}

/// The touchpad's `ConfigDwtp` (`tp->palm.config`).
pub struct TpDwtpConfig {
    pub tp: Wp<TpDispatch>,
}

fn tp_dwtp_default_enabled(_tp: &Tp) -> bool {
    true
}

fn tp_dwtp_config_get_default_timeout(_device: &EvdevDevice) -> Usec {
    DEFAULT_TRACKPOINT_ACTIVITY_TIMEOUT
}

impl ConfigDwtp for TpDwtpConfig {
    fn is_available(&self, _device: &EvdevDevice) -> i32 {
        1
    }
    fn set_enabled(
        &self,
        _device: &EvdevDevice,
        enable: LibinputConfigDwtpState,
    ) -> LibinputConfigStatus {
        // PORT: the INVALID return for out-of-range enum values cannot happen in Rust.
        self.tp.pin().tp.borrow_mut().palm.dwtp_enabled =
            enable == LibinputConfigDwtpState::Enabled;

        LibinputConfigStatus::Success
    }
    fn get_enabled(&self, _device: &EvdevDevice) -> LibinputConfigDwtpState {
        if self.tp.pin().tp.borrow().palm.dwtp_enabled {
            LibinputConfigDwtpState::Enabled
        } else {
            LibinputConfigDwtpState::Disabled
        }
    }
    fn get_default_enabled(&self, _device: &EvdevDevice) -> LibinputConfigDwtpState {
        if tp_dwtp_default_enabled(&self.tp.pin().tp.borrow()) {
            LibinputConfigDwtpState::Enabled
        } else {
            LibinputConfigDwtpState::Disabled
        }
    }
    fn set_timeout(&self, _device: &EvdevDevice, timeout: Usec) -> LibinputConfigStatus {
        if usec_cmp(timeout, usec_from_millis(100)) < 0
            || usec_cmp(timeout, usec_from_millis(5000)) > 0
        {
            return LibinputConfigStatus::Invalid;
        }

        self.tp.pin().tp.borrow_mut().palm.timeout = timeout;

        LibinputConfigStatus::Success
    }
    fn get_timeout(&self, _device: &EvdevDevice) -> Usec {
        self.tp.pin().tp.borrow().palm.timeout
    }
    fn get_default_timeout(&self, device: &EvdevDevice) -> Usec {
        tp_dwtp_config_get_default_timeout(device)
    }
}

fn tp_is_tpkb_combo_below(device: &EvdevDevice) -> bool {
    let mut rc = false;

    let Some(q) = crate::libinput::libinput_device_get_quirks(device) else {
        return false;
    };

    if let Some(prop) = quirks_get_string(&q, Quirk::AttrTpkbcomboLayout) {
        rc = parse_tpkbcombo_layout_poperty(Some(&prop)) == Some(TpkbcomboLayout::Below);
    }

    rc
}

fn tp_is_tablet(device: &EvdevDevice) -> bool {
    device.tags.get() & EVDEV_TAG_TABLET_TOUCHPAD != 0
}

fn tp_init_dwt(tp: &mut Tp, device: &EvdevDevice) {
    if device.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 && !tp_is_tpkb_combo_below(device) {
        return;
    }

    tp.dwt.dwt_enabled = tp_dwt_default_enabled(tp);
    tp.dwt.timeout = tp_dwt_config_get_default_timeout(device);
    device.base.config.dwt.set(Some(Rc::new(TpDwtConfig {
        tp: tp.self_.clone(),
    })));
}

fn tp_init_dwtp(tp: &mut Tp, device: &EvdevDevice) {
    tp.palm.dwtp_enabled = tp_dwtp_default_enabled(tp);

    if device.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 {
        return;
    }

    tp.palm.timeout = tp_dwtp_config_get_default_timeout(device);
    device.base.config.dwtp.set(Some(Rc::new(TpDwtpConfig {
        tp: tp.self_.clone(),
    })));
}

fn tp_init_palmdetect_edge(tp: &mut Tp, device: &EvdevDevice) {
    let mut mm = PhysCoords { x: 0.0, y: 0.0 };

    if device.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0 && !tp_is_tpkb_combo_below(device) {
        return;
    }

    // Edge palm detection hurts more than it helps on Apple touchpads.
    if crate::evdev::evdev_device_has_model_quirk(device, Quirk::ModelAppleTouchpad) {
        return;
    }

    // PORT: upstream ignores the return value of evdev_device_get_size and reads uninitialized
    // PORT: doubles on failure; the touchpad always has a resolution by now (tp_init_default_resolution).
    let (width, height) = crate::evdev::evdev_device_get_size(device).unwrap_or((0.0, 0.0));

    // Enable edge palm detection on touchpads >= 70 mm. Anything
    // smaller probably won't need it, until we find out it does
    if width < 70.0 {
        return;
    }

    // palm edges are 8% of the width on each side
    mm.x = 8.0f64.min(width * 0.08);
    let edges = crate::evdev::evdev_device_mm_to_units(device, &mm);
    tp.palm.left_edge = edges.x;

    mm.x = width - 8.0f64.min(width * 0.08);
    let edges = crate::evdev::evdev_device_mm_to_units(device, &mm);
    tp.palm.right_edge = edges.x;

    if !tp.buttons.has_topbuttons && height > 55.0 {
        // top edge is 5% of the height
        mm.y = height * 0.05;
        let edges = crate::evdev::evdev_device_mm_to_units(device, &mm);
        tp.palm.upper_edge = edges.y;
    }
}

fn tp_read_palm_pressure_prop(_tp: &Tp, device: &EvdevDevice) -> i32 {
    const DEFAULT_PALM_THRESHOLD: u32 = 130;
    let mut threshold = DEFAULT_PALM_THRESHOLD;

    let Some(q) = crate::libinput::libinput_device_get_quirks(device) else {
        return threshold as i32;
    };

    if let Some(v) = quirks_get_uint32(&q, Quirk::AttrPalmPressureThreshold) {
        threshold = v;
    }

    threshold as i32
}

fn tp_init_palmdetect_pressure(tp: &mut Tp, device: &EvdevDevice) {
    if !device
        .evdev
        .borrow()
        .has_event_code(EV_ABS, code_of(EVDEV_ABS_MT_PRESSURE))
    {
        tp.palm.use_pressure = false;
        return;
    }

    tp.palm.pressure_threshold = tp_read_palm_pressure_prop(tp, device);
    if tp.palm.pressure_threshold != 0 {
        tp.palm.use_pressure = true;

        evdev_log_debug!(
            device,
            "palm: pressure threshold is {}\n",
            tp.palm.pressure_threshold
        );
    }
}

fn tp_init_palmdetect_size(tp: &mut Tp, device: &EvdevDevice) {
    let Some(q) = crate::libinput::libinput_device_get_quirks(device) else {
        return;
    };

    if let Some(threshold) = quirks_get_uint32(&q, Quirk::AttrPalmSizeThreshold) {
        if threshold != 0 {
            tp.palm.use_size = true;
            tp.palm.size_threshold = threshold as i32;
        }
    }
}

fn tp_init_palmdetect_arbitration(tp: &mut Tp, _device: &EvdevDevice) {
    tp.arbitration.arbitration_timer = tp_timer_new(tp, "arbitration", tp_arbitration_timeout);
    tp.arbitration.state = EvdevArbitrationState::NotActive;
}

fn tp_init_palmdetect(tp: &mut Tp, device: &EvdevDevice) {
    tp.palm.right_edge = i32::MAX;
    tp.palm.left_edge = i32::MIN;
    tp.palm.upper_edge = i32::MIN;

    tp_init_palmdetect_arbitration(tp, device);

    if device.tags.get() & EVDEV_TAG_EXTERNAL_TOUCHPAD != 0
        && !tp_is_tpkb_combo_below(device)
        && !tp_is_tablet(device)
    {
        return;
    }

    if !tp_is_tablet(device) {
        tp.palm.monitor_trackpoint = true;
    }

    if device
        .evdev
        .borrow()
        .has_event_code(EV_ABS, code_of(EVDEV_ABS_MT_TOOL_TYPE))
    {
        tp.palm.use_mt_tool = true;
    }

    if !tp_is_tablet(device) {
        tp_init_palmdetect_edge(tp, device);
    }
    tp_init_palmdetect_pressure(tp, device);
    tp_init_palmdetect_size(tp, device);
}

fn tp_init_sendevents(tp: &mut Tp, _device: &EvdevDevice) {
    tp.sendevents.external_mice_list.clear();

    tp.palm.trackpoint_timer = tp_timer_new(tp, "trackpoint", tp_trackpoint_timeout);
    tp.dwt.keyboard_timer = tp_timer_new(tp, "keyboard", tp_keyboard_timeout);
}

fn tp_pass_sanity_check(_tp: &Tp, device: &EvdevDevice) -> bool {
    let ok = {
        let evdev = device.evdev.borrow(); // leaf
        evdev.has_event_code(EV_ABS, code_of(EVDEV_ABS_X))
            && evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_TOUCH))
            && evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_TOOL_FINGER))
    };
    if ok {
        return true;
    }

    // error:
    evdev_log_bug_kernel!(device, "device failed touchpad sanity checks\n");
    false
}

fn tp_init_default_resolution(_tp: &mut Tp, device: &EvdevDevice) {
    // 1 under palm detection
    const TOUCHPAD_WIDTH_MM: i32 = 69;
    const TOUCHPAD_HEIGHT_MM: i32 = 50;

    if !device.abs.borrow().is_fake_resolution {
        return;
    }

    // we only get here if
    // - the touchpad provides no resolution
    // - the udev hwdb didn't override the resolution
    // - no ATTR_SIZE_HINT is set
    //
    // The majority of touchpads that triggers all these conditions
    // are old ones, so let's assume a small touchpad size and assume
    // that.
    evdev_log_info!(
        device,
        "no resolution or size hints, assuming a size of {}x{}mm\n",
        TOUCHPAD_WIDTH_MM,
        TOUCHPAD_HEIGHT_MM
    );

    let dimensions = device.abs.borrow().dimensions;
    let xres = dimensions.x / TOUCHPAD_WIDTH_MM;
    let yres = dimensions.y / TOUCHPAD_HEIGHT_MM;
    {
        let mut evdev = device.evdev.borrow_mut(); // leaf
        evdev.set_abs_resolution(code_of(EVDEV_ABS_X), xres);
        evdev.set_abs_resolution(code_of(EVDEV_ABS_Y), yres);
        evdev.set_abs_resolution(code_of(EVDEV_ABS_MT_POSITION_X), xres);
        evdev.set_abs_resolution(code_of(EVDEV_ABS_MT_POSITION_Y), yres);
    }
    let mut abs = device.abs.borrow_mut(); // leaf
    // PORT: `device->abs.absinfo_x/y` point into libevdev upstream; the copies get the new resolution too.
    abs.absinfo_x.resolution = xres;
    abs.absinfo_y.resolution = yres;
    abs.is_fake_resolution = false;
}

fn tp_init_hysteresis(tp: &mut Tp) {
    let ax = tp.absinfo_x;
    let ay = tp.absinfo_y;

    let xmargin = if ax.fuzz != 0 {
        ax.fuzz
    } else {
        ax.resolution / 4
    };
    let ymargin = if ay.fuzz != 0 {
        ay.fuzz
    } else {
        ay.resolution / 4
    };

    tp.hysteresis.margin.x = xmargin;
    tp.hysteresis.margin.y = ymargin;
    tp.hysteresis.enabled = ax.fuzz != 0 || ay.fuzz != 0;
    if tp.hysteresis.enabled {
        tp_log_debug!(
            tp,
            "hysteresis enabled. See {}/touchpad-jitter.html for details\n",
            crate::libinput::HTTP_DOC_LINK
        );
    }
}

fn tp_init_pressure(tp: &mut Tp, device: &EvdevDevice) {
    let code = if tp.has_mt {
        EVDEV_ABS_MT_PRESSURE
    } else {
        EVDEV_ABS_PRESSURE
    };
    if !device.evdev.borrow().has_event_code(EV_ABS, code_of(code)) {
        tp.pressure.use_pressure = false;
        return;
    }

    let abs = device.evdev.borrow().get_abs_info(code_of(code)).copied();
    let abs = abs.expect("pressure axis without absinfo");

    let (hi, lo);
    let q = crate::libinput::libinput_device_get_quirks(device);
    if let Some(r) = q
        .as_deref()
        .and_then(|q| quirks_get_range(q, Quirk::AttrPressureRange))
    {
        hi = r.upper;
        lo = r.lower;

        if hi == 0 && lo == 0 {
            evdev_log_info!(device, "pressure-based touch detection disabled\n");
            return;
        }
    } else {
        let range = absinfo_range(&abs);

        // Approximately the synaptics defaults
        hi = (abs.minimum as f64 + 0.12 * range) as i32;
        lo = (abs.minimum as f64 + 0.10 * range) as i32;
    }

    if hi > abs.maximum || hi < abs.minimum || lo > abs.maximum || lo < abs.minimum {
        evdev_log_bug_libinput!(
            device,
            "discarding out-of-bounds pressure range {}:{}\n",
            hi,
            lo
        );
        return;
    }

    tp.pressure.use_pressure = true;
    tp.pressure.high = hi;
    tp.pressure.low = lo;

    evdev_log_debug!(
        device,
        "using pressure-based touch detection ({}:{})\n",
        lo,
        hi
    );
}

fn tp_init_touch_size(tp: &mut Tp, device: &EvdevDevice) -> bool {
    if !device
        .evdev
        .borrow()
        .has_event_code(EV_ABS, code_of(EVDEV_ABS_MT_TOUCH_MAJOR))
    {
        return false;
    }

    let q = crate::libinput::libinput_device_get_quirks(device);
    let (hi, lo);
    if let Some(r) = q
        .as_deref()
        .and_then(|q| quirks_get_range(q, Quirk::AttrTouchSizeRange))
    {
        hi = r.upper;
        lo = r.lower;
    } else {
        return false;
    }

    if device.evdev.borrow().get_num_slots() < 5 {
        evdev_log_bug_libinput!(device, "Expected 5+ slots for touch size detection\n");
        return false;
    }

    if hi == 0 && lo == 0 {
        evdev_log_info!(device, "touch size based touch detection disabled\n");
        return false;
    }

    // Thresholds apply for both major or minor
    tp.touch_size.low = lo;
    tp.touch_size.high = hi;
    tp.touch_size.use_touch_size = true;

    evdev_log_debug!(device, "using size-based touch detection ({}:{})\n", hi, lo);
    true
}

fn tp_init_pressurepad(_tp: &mut Tp, device: &EvdevDevice) {
    // On traditional touchpads, the pressure value equals contact
    // size. On PressurePads, pressure is a real physical axis for the
    // force down. So we disable it here because we don't do anything
    // with it anyway and using it for touch size messes things up.
    //
    // The kernel/udev set the resolution to non-zero on those devices
    // to indicate that the value is in a known axis space.
    //
    // See also #562
    let mut evdev = device.evdev.borrow_mut(); // leaf
    if evdev.has_property(INPUT_PROP_PRESSUREPAD)
        || evdev.get_abs_resolution(code_of(EVDEV_ABS_MT_PRESSURE)) != 0
    {
        let _ = evdev.disable_event_code(EV_ABS, code_of(EVDEV_ABS_MT_PRESSURE));
        let _ = evdev.disable_event_code(EV_ABS, code_of(EVDEV_ABS_PRESSURE));
    }
}

fn tp_init(tp: &mut Tp, device: &EvdevDevice) -> bool {
    let use_touch_size;

    tp.device = device.base.self_.get();
    tp.dwt.paired_keyboard_list.clear();

    if !tp_pass_sanity_check(tp, device) {
        return false;
    }

    tp_init_default_resolution(tp, device);
    // PORT: refresh the absinfo copies (`device->abs.absinfo_x/y` upstream) after the default resolution.
    {
        let abs = device.abs.borrow(); // leaf
        tp.absinfo_x = abs.absinfo_x;
        tp.absinfo_y = abs.absinfo_y;
    }
    tp_init_pressurepad(tp, device);

    // PORT: `device->model_flags` bits this file reads, resolved once (see TpModelFlags).
    tp_read_model_flags(tp, device);

    if !tp_init_slots(tp, device) {
        return false;
    }

    crate::evdev::evdev_device_init_abs_range_warnings(device);
    use_touch_size = tp_init_touch_size(tp, device);

    if !use_touch_size {
        tp_init_pressure(tp, device);
    }

    // 5 warnings per 24 hours should be enough
    ratelimit_init(&mut tp.jump.warning, usec_from_hours(24), 5);

    // Set the dpi to that of the x axis, because that's what we normalize
    // to when needed
    device
        .dpi
        .set((tp.absinfo_x.resolution as f64 * 25.4) as i32);

    tp_init_hysteresis(tp);

    if !tp_init_accel(tp, LibinputConfigAccelProfile::Adaptive) {
        return false;
    }
    // PORT: `device->pointer.config.set_profile = tp_accel_config_set_profile` (tp_init_accel upstream; it is
    // PORT: installed here because tp_init_accel also runs inside that config call).
    device.base.config.accel.set(Some(Rc::new(TpAccelConfig {
        tp: tp.self_.clone(),
    })));

    tp_init_tap(tp, &*device.evdev.borrow());
    tp_init_buttons(tp, &*device.evdev.borrow());
    tp_init_dwt(tp, device);
    tp_init_dwtp(tp, device);
    tp_init_palmdetect(tp, device);
    tp_init_sendevents(tp, device);
    tp_init_scroll(tp, device);
    tp_init_gesture(tp);
    tp_init_thumb(
        tp,
        &*device.evdev.borrow(),
        crate::libinput::libinput_device_get_quirks(device).as_deref(),
    );

    // Lenovo X1 Gen6 buffers the events in a weird way, making jump
    // detection impossible. See
    // https://gitlab.freedesktop.org/libinput/libinput/-/issues/506
    if crate::evdev::evdev_device_has_model_quirk(device, Quirk::ModelLenovoX1gen6Touchpad) {
        tp.jump.detection_disabled = true;
    }

    device
        .seat_caps
        .set(device.seat_caps.get() | EVDEV_DEVICE_POINTER);
    if tp.gesture.enabled {
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_GESTURE);
    }

    true
}

/// Resolves `TpModelFlags` from `device->model_flags`.
fn tp_read_model_flags(tp: &mut Tp, device: &EvdevDevice) {
    let flags = device.model_flags.get();
    tp.model_flags = TpModelFlags {
        synaptics_serial_touchpad: flags & crate::evdev::EVDEV_MODEL_SYNAPTICS_SERIAL_TOUCHPAD != 0,
        alps_serial_touchpad: flags & crate::evdev::EVDEV_MODEL_ALPS_SERIAL_TOUCHPAD != 0,
        lenovo_t450_touchpad: flags & crate::evdev::EVDEV_MODEL_LENOVO_T450_TOUCHPAD != 0,
        wacom_touchpad: flags & crate::evdev::EVDEV_MODEL_WACOM_TOUCHPAD != 0,
        test_device: flags & crate::evdev::EVDEV_MODEL_TEST_DEVICE != 0,
        apple_touchpad_onebutton: flags & crate::evdev::EVDEV_MODEL_APPLE_TOUCHPAD_ONEBUTTON != 0,
    };
}

fn tp_sendevents_get_modes(device: &EvdevDevice) -> u32 {
    let mut modes = LIBINPUT_CONFIG_SEND_EVENTS_DISABLED;

    if device.tags.get() & EVDEV_TAG_INTERNAL_TOUCHPAD != 0 {
        modes |= LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE;
    }

    modes
}

fn tp_suspend_conditional(tp: &mut Tp, device: &EvdevDevice) {
    let seat = device.base.seat.get();
    for d in seat.devices_list.snapshot() {
        if d.tags.get() & EVDEV_TAG_EXTERNAL_MOUSE != 0 {
            tp_suspend(tp, SUSPEND_EXTERNAL_MOUSE);
            break;
        }
    }
}

/// The touchpad's `ConfigSendEvents` (`tp->sendevents.config`).
pub struct TpSendeventsConfig {
    pub tp: Wp<TpDispatch>,
}

impl ConfigSendEvents for TpSendeventsConfig {
    fn get_modes(&self, device: &EvdevDevice) -> u32 {
        tp_sendevents_get_modes(device)
    }
    fn set_mode(&self, device: &EvdevDevice, mode: u32) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();

        // DISABLED overrides any DISABLED_ON_
        let mode = if mode & LIBINPUT_CONFIG_SEND_EVENTS_DISABLED != 0
            && mode & LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE != 0
        {
            mode & !LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE
        } else {
            mode
        };

        if mode == tp.sendevents.current_mode {
            return LibinputConfigStatus::Success;
        }

        match mode {
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED => {
                tp_resume(&mut tp, SUSPEND_SENDEVENTS);
                tp_resume(&mut tp, SUSPEND_EXTERNAL_MOUSE);
            }
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED => {
                tp_suspend(&mut tp, SUSPEND_SENDEVENTS);
                tp_resume(&mut tp, SUSPEND_EXTERNAL_MOUSE);
            }
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE => {
                tp_suspend_conditional(&mut tp, device);
                tp_resume(&mut tp, SUSPEND_SENDEVENTS);
            }
            _ => return LibinputConfigStatus::Unsupported,
        }

        tp.sendevents.current_mode = mode;

        LibinputConfigStatus::Success
    }
    fn get_mode(&self, _device: &EvdevDevice) -> u32 {
        self.tp.pin().tp.borrow().sendevents.current_mode
    }
    fn get_default_mode(&self, _device: &EvdevDevice) -> u32 {
        LIBINPUT_CONFIG_SEND_EVENTS_ENABLED
    }
}

fn tp_change_to_left_handed(device: &EvdevDevice) {
    let d = tp_dispatch_of(device);

    let lh = device.left_handed.get();
    if lh.want_enabled == lh.enabled {
        return;
    }

    match d.tp.try_borrow_mut() {
        Ok(mut tp) => {
            if tp.buttons.state & 0x3 != 0 {
                // BTN_LEFT|BTN_RIGHT
                return;
            }

            // tapping and clickfinger aren't affected by left-handed config,
            // so checking physical buttons is enough

            device.left_handed.borrow_mut().enabled = lh.want_enabled;
            tp_change_rotation(&mut tp, device, Notify::DoNotify);
        }
        Err(_) => {
            // PORT: called by evdev_pointer_post_button from inside a button notification of this
            // PORT: touchpad (see TpDispatch::buttons_state_copy).
            if d.buttons_state_copy.get() & 0x3 != 0 {
                // BTN_LEFT|BTN_RIGHT
                return;
            }

            device.left_handed.borrow_mut().enabled = lh.want_enabled;
            // PORT: tp_change_rotation needs `Tp`, which the button notification has borrowed: see
            // PORT: `pending_rotation_change`.
            d.pending_rotation_change.set(true);
        }
    }
}

fn tp_requires_rotation(_tp: &Tp, device: &EvdevDevice) -> bool {
    use crate::libwacom::libinput_libwacom_db;

    if device.tags.get() & EVDEV_TAG_TABLET_TOUCHPAD == 0 {
        return false;
    }

    let Some(db) = libinput_libwacom_db(&crate::evdev::evdev_libinput_context(device)) else {
        return false;
    };

    let vid = crate::evdev::evdev_device_get_id_vendor(device);
    let pid = crate::evdev::evdev_device_get_id_product(device);

    // Check if we have a device with the same vid/pid. If not,
    // we need to loop through all devices and check their paired
    // device.
    if let Some(dev) = db.find_by_ids(vid, pid) {
        return dev.is_reversible();
    }

    // PORT: upstream asks `libwacom_is_reversible` of its `dev` variable, which is NULL in this loop: with
    // PORT: libwacom 2.20.1 that call crashes (SIGSEGV), it does not return false. With the shipped data this branch
    // PORT: is not reached (every PairedID is the touchscreen of a display tablet that is not reversible, and
    // PORT: none of them is tagged as a touchpad). The entry that lists the pair is asked here, which is what the
    // PORT: loop is meant to do.
    db.devices()
        .find(|dev| {
            dev.paired_match()
                .is_some_and(|p| p.vendor_id == vid && p.product_id == pid)
        })
        .is_some_and(|dev| dev.is_reversible())
}

fn tp_init_left_handed(tp: &mut Tp, device: &EvdevDevice) {
    let mut want_left_handed = true;

    tp.left_handed.must_rotate = tp_requires_rotation(tp, device);

    if device.model_flags.get() & crate::evdev::EVDEV_MODEL_APPLE_TOUCHPAD_ONEBUTTON != 0 {
        want_left_handed = false;
    }
    if want_left_handed {
        crate::evdev::evdev_init_left_handed(device, tp_change_to_left_handed);
    }
}

/// `evdev_mt_touchpad_create`: builds the touchpad dispatch for `device`; null where upstream returns NULL.
pub fn evdev_mt_touchpad_create(device: &EvdevDevice) -> Sp<dyn EvdevDispatch> {
    evdev_tag_touchpad(device, &device.udev_device);

    let abs = *device.abs.borrow();
    let dispatch: Sp<TpDispatch> = make_shared_cyclic(|this: &Wp<TpDispatch>| TpDispatch {
        tp: RefCell::new(Tp {
            self_: this.clone(),
            absinfo_x: abs.absinfo_x,
            absinfo_y: abs.absinfo_y,
            ..Tp::default()
        }),
        base_sendevents: EvdevDispatchSendevents::default(),
        pending_interface_suspend: Cell::new(false),
        pending_external_mouse_events: Mut::new(Vec::new()),
        pending_trackpoint_events: Mut::new(Vec::new()),
        buttons_state_copy: Cell::new(0),
        pending_rotation_change: Cell::new(false),
    });

    {
        let mut tp = dispatch.tp.borrow_mut();
        // PORT: the listeners and key bitmasks embedded in `struct tp_dispatch` upstream.
        tp.dwt.key_mask = vec![false; KEY_CNT];
        tp.dwt.mod_mask = vec![false; KEY_CNT];
        tp.palm.trackpoint_listener = Some(libinput_device_init_event_listener());
        tp.lid_switch.listener = Some(libinput_device_init_event_listener());
        tp.tablet_mode_switch.listener = Some(libinput_device_init_event_listener());

        if !tp_init(&mut tp, device) {
            tp_interface_destroy(&mut tp);
            return Sp::null();
        }
    }

    device
        .base
        .config
        .sendevents
        .set(Some(Rc::new(TpSendeventsConfig {
            tp: dispatch.downgrade(),
        })));

    let mut tp = dispatch.tp.borrow_mut();
    tp.sendevents.current_mode = LIBINPUT_CONFIG_SEND_EVENTS_ENABLED;

    tp_init_left_handed(&mut tp, device);
    drop(tp);

    upcast!(dispatch, dyn EvdevDispatch)
}

/// Builds a bare touchpad state without a device, as the unit tests of the touchpad files use.
#[cfg(test)]
pub(crate) fn tp_new_for_test(num_slots: u32, ntouches: u32) -> Tp {
    let absinfo = InputAbsinfo {
        minimum: 0,
        maximum: 4000,
        resolution: 40,
        ..InputAbsinfo::default()
    };
    let mut tp = Tp {
        absinfo_x: absinfo,
        absinfo_y: InputAbsinfo {
            maximum: 3000,
            ..absinfo
        },
        ..Tp::default()
    };
    tp.num_slots = num_slots;
    tp.ntouches = ntouches;
    tp.has_mt = num_slots > 1;
    tp.touches = vec![TpTouch::default(); ntouches as usize];
    for i in 0..ntouches {
        tp_init_touch(&mut tp.touches[i as usize], i);
        tp.touches[i as usize].scroll.direction = -1;
    }
    tp.palm.right_edge = i32::MAX;
    tp.palm.left_edge = i32::MIN;
    tp.palm.upper_edge = i32::MIN;
    tp.scroll.right_edge = i32::MAX;
    tp.scroll.bottom_edge = i32::MAX;
    tp.scroll.method = LibinputConfigScrollMethod::TwoFg;
    tp.buttons.bottom_area.top_edge = i32::MAX;
    tp.buttons.top_area.bottom_edge = i32::MIN;
    tp_init_accel(&mut tp, LibinputConfigAccelProfile::Adaptive);
    tp_thumb_reset(&mut tp);
    // tp_init() always initializes the gesture state; without it a 2-finger touch on a bare
    // touchpad goes straight to SCROLL_START without gesture touches.
    tp_init_gesture(&mut tp);
    tp.tap.enabled = true;
    tp.tap.drag_enabled = true;
    tp
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Feeds one evdev frame (`(usage, value)` pairs, SYN_REPORT appended) to the touchpad.
    pub(crate) fn frame(tp: &mut Tp, events: &[(u32, i32)], time: Usec) {
        let mut f = evdev_frame_new(events.len() + 1);
        for &(usage, value) in events {
            evdev_frame_append_one(&mut f, evdev_usage_from(usage), value).unwrap();
        }
        evdev_frame_append_one(&mut f, evdev_usage_from(EVDEV_SYN_REPORT), 0).unwrap();
        tp_interface_process(tp, &f, time);
    }

    pub(crate) fn ms(v: u64) -> Usec {
        Usec(v * 1000)
    }

    /// One finger down in `slot` at (x, y).
    pub(crate) fn touch_down(tp: &mut Tp, slot: i32, x: i32, y: i32, time: Usec) {
        let finger = if slot == 0 {
            EVDEV_BTN_TOOL_FINGER
        } else {
            EVDEV_BTN_TOOL_DOUBLETAP
        };
        let mut ev = vec![
            (EVDEV_ABS_MT_SLOT, slot),
            (EVDEV_ABS_MT_TRACKING_ID, slot + 1),
            (EVDEV_ABS_MT_POSITION_X, x),
            (EVDEV_ABS_MT_POSITION_Y, y),
            (EVDEV_BTN_TOUCH, 1),
        ];
        if slot == 1 {
            ev.push((EVDEV_BTN_TOOL_FINGER, 0));
        }
        ev.push((finger, 1));
        frame(tp, &ev, time);
    }

    pub(crate) fn touch_move(tp: &mut Tp, slot: i32, x: i32, y: i32, time: Usec) {
        frame(
            tp,
            &[
                (EVDEV_ABS_MT_SLOT, slot),
                (EVDEV_ABS_MT_POSITION_X, x),
                (EVDEV_ABS_MT_POSITION_Y, y),
            ],
            time,
        );
    }

    pub(crate) fn touch_up(tp: &mut Tp, slot: i32, remaining: i32, time: Usec) {
        let mut ev = vec![(EVDEV_ABS_MT_SLOT, slot), (EVDEV_ABS_MT_TRACKING_ID, -1)];
        match remaining {
            0 => {
                ev.push((EVDEV_BTN_TOOL_FINGER, 0));
                ev.push((EVDEV_BTN_TOOL_DOUBLETAP, 0));
                ev.push((EVDEV_BTN_TOUCH, 0));
            }
            1 => {
                ev.push((EVDEV_BTN_TOOL_DOUBLETAP, 0));
                ev.push((EVDEV_BTN_TOOL_FINGER, 1));
            }
            _ => {}
        }
        frame(tp, &ev, time);
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn touchpad_fake_finger_count() {
        let mut tp = tp_new_for_test(2, 5);
        assert_eq!(tp_fake_finger_count(&tp), 0);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOUCH), true);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOOL_FINGER), true);
        assert_eq!(tp_fake_finger_count(&tp), 1);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOOL_FINGER), false);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOOL_TRIPLETAP), true);
        assert_eq!(tp_fake_finger_count(&tp), 3);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOOL_QUINTTAP), true);
        assert_eq!(tp_fake_finger_count(&tp), FAKE_FINGER_OVERFLOW);
        tp_fake_finger_set(&mut tp, evdev_usage_from(EVDEV_BTN_TOUCH), false);
        assert_ne!(tp_fake_finger_count(&tp), FAKE_FINGER_OVERFLOW);
    }

    #[test]
    fn touchpad_touch_begin_update_end() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        touch_down(&mut tp, 0, 1000, 1000, ms(10));
        assert_eq!(tp.nfingers_down, 1);
        assert_eq!(tp.touches[0].state, TouchState::Update);
        // the first frame after a finger-count change resets the motion history again
        touch_move(&mut tp, 0, 1010, 1000, ms(22));
        assert_eq!(tp_get_delta(&tp.touches[0]), DeviceCoords { x: 0, y: 0 });
        touch_move(&mut tp, 0, 1020, 1000, ms(34));
        assert_eq!(tp.touches[0].point, DeviceCoords { x: 1020, y: 1000 });
        assert_eq!(tp_get_delta(&tp.touches[0]), DeviceCoords { x: 10, y: 0 });
        touch_up(&mut tp, 0, 0, ms(46));
        assert_eq!(tp.nfingers_down, 0);
        assert_eq!(tp.touches[0].state, TouchState::None);
    }

    #[test]
    fn touchpad_two_fingers() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        touch_down(&mut tp, 0, 1000, 1000, ms(10));
        touch_down(&mut tp, 1, 2000, 1000, ms(22));
        assert_eq!(tp.nfingers_down, 2);
        touch_up(&mut tp, 1, 1, ms(34));
        assert_eq!(tp.nfingers_down, 1);
        touch_up(&mut tp, 0, 0, ms(46));
        assert_eq!(tp.nfingers_down, 0);
    }

    #[test]
    fn touchpad_kernel_syn_report_dropped() {
        let mut tp = tp_new_for_test(2, 5);
        let mut f = evdev_frame_new(4);
        evdev_frame_append_one(&mut f, evdev_usage_from(EVDEV_BTN_TOUCH), 1).unwrap();
        evdev_frame_append_one(&mut f, evdev_usage_from(EVDEV_SYN_REPORT), 1).unwrap();
        tp_interface_process(&mut tp, &f, ms(10));
        assert_eq!(tp.fake_touches, 0);
    }

    #[test]
    fn touchpad_palm_detect_edge() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        tp.palm.left_edge = 200;
        tp.palm.right_edge = 3800;
        touch_down(&mut tp, 0, 100, 1500, ms(10));
        assert_eq!(tp.touches[0].palm.state, TouchPalmState::Edge);
        assert!(!tp_touch_active(&tp, &tp.touches[0]));
        touch_up(&mut tp, 0, 0, ms(22));
        touch_down(&mut tp, 0, 2000, 1500, ms(500));
        assert_eq!(tp.touches[0].palm.state, TouchPalmState::None);
    }

    #[test]
    fn unit_palm_pressure_state_is_sticky() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        tp.palm.use_pressure = true;
        tp.palm.pressure_threshold = 100;
        touch_down(&mut tp, 0, 1000, 1000, ms(10));
        frame(&mut tp, &[(EVDEV_ABS_MT_PRESSURE, 150)], ms(22));
        assert_eq!(tp.touches[0].palm.state, TouchPalmState::Pressure);
        // pressure palms are never released
        frame(&mut tp, &[(EVDEV_ABS_MT_PRESSURE, 10)], ms(34));
        assert_eq!(tp.touches[0].palm.state, TouchPalmState::Pressure);
    }

    #[test]
    fn touchpad_hysteresis_center() {
        let input = DeviceCoords { x: 10, y: 0 };
        let center = DeviceCoords { x: 0, y: 0 };
        let margin = DeviceCoords { x: 20, y: 20 };
        assert_eq!(evdev_hysteresis(&input, &center, &margin), center);
        let input = DeviceCoords { x: 50, y: 0 };
        assert_eq!(
            evdev_hysteresis(&input, &center, &margin),
            DeviceCoords { x: 30, y: 0 }
        );
    }

    #[test]
    fn touchpad_jump_detection() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        touch_down(&mut tp, 0, 1000, 1000, ms(10));
        touch_move(&mut tp, 0, 1010, 1000, ms(22));
        touch_move(&mut tp, 0, 1020, 1000, ms(34));
        // 40 units/mm: 3000 units = 75mm in one frame is a jump
        touch_move(&mut tp, 0, 4000, 1000, ms(46));
        assert_eq!(tp_get_delta(&tp.touches[0]), DeviceCoords { x: 0, y: 0 });
    }
}
