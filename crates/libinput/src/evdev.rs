// Ported from libinput 1.31.3 (MIT):
//   src/evdev.h
//   src/evdev.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct evdev_device` is reached through `Sp<EvdevDevice>`; every member written after creation is a `Mut`.
// PORT: `struct libevdev *` is `Libevdev` (= `Mut<hypertk_evdev::Evdev>`), so plugins can change the capabilities in `device_new`.
// PORT: `struct evdev_dispatch` + `struct evdev_dispatch_interface` are the `EvdevDispatch` trait held as `Sp<dyn EvdevDispatch>`;
// PORT: optional (NULL-able) interface members default to no-ops, the ones callers test for have a `has_*` method.
// PORT: `abs.absinfo_x/absinfo_y` are copies taken when upstream takes the pointers; `abs.has_absinfo` replaces the NULL checks.
// PORT: the `libinput_device_config_*` structs embedded upstream are unit structs implementing the config traits.
// PORT: the evdev_log_* macros take Rust format strings.
// PORT: libwacom is read by the `libwacom` module (its data files, no C library).

use crate::evdev_frame::*;
use crate::libinput::*;
use crate::libinput_feature::LibinputFeature;
use crate::libinput_log::{log_is_logged, log_msg};
use crate::libinput_plugin_system::{
    libinput_plugin_system_notify_device_ignored, libinput_plugin_system_notify_device_new,
    libinput_plugin_system_notify_evdev_frame,
};
use crate::libinput_private::*;
use crate::quirks::{
    Quirk, quirk_get_name, quirks_get_bool, quirks_get_dimensions, quirks_get_double,
    quirks_get_string, quirks_get_tuples,
};
use crate::timer::{
    LibinputTimer, TIMER_FLAG_ALLOW_NEGATIVE, TIMER_FLAG_NONE, libinput_timer_cancel,
    libinput_timer_destroy, libinput_timer_init, libinput_timer_set_flags,
};
use crate::util_bits::bit;
use crate::util_input_event::{
    InputAbsinfo, InputEvent, absinfo_convert_to_mm, absinfo_range, absinfo_scale_axis,
    input_event_time,
};
use crate::util_matrix::*;
use crate::util_prop_parsers::{
    EVENT_CODE_UNDEFINED, SwitchReliability, parse_boolean_property, parse_calibration_property,
    parse_mouse_dpi_property, parse_mouse_wheel_click_angle_property,
    parse_switch_reliability_property,
};
use crate::util_ratelimit::{Ratelimit, RatelimitState, ratelimit_init, ratelimit_test};
use crate::util_strings::{safe_atoi, str_sanitize};
use crate::util_time::*;
use hypertk_evdev as ev;
use hyperwm_utils::memory::{Castable, Mut, Object, Pinned, Sp, Wp, make_shared_cyclic};
use std::fmt;
use std::os::fd::{BorrowedFd, RawFd};
use std::rc::Rc;

/// `struct libevdev`: the evdev state of the device.
// PORT: a `Mut` around hypertk-evdev's `Evdev` because libevdev's setters are called through shared pointers.
pub type Libevdev = Mut<ev::Evdev>;

/// The fake resolution value for abs devices without resolution
pub const EVDEV_FAKE_RESOLUTION: i32 = 1;

const DEFAULT_WHEEL_CLICK_ANGLE: i32 = 15;
fn default_button_scroll_timeout() -> Usec {
    usec_from_millis(200)
}

// enum evdev_event_type
pub const EVDEV_NONE: u32 = 0;
pub const EVDEV_ABSOLUTE_TOUCH_DOWN: u32 = bit(0);
pub const EVDEV_ABSOLUTE_MOTION: u32 = bit(1);
pub const EVDEV_ABSOLUTE_TOUCH_UP: u32 = bit(2);
pub const EVDEV_ABSOLUTE_MT: u32 = bit(3);
pub const EVDEV_KEY: u32 = bit(4);
pub const EVDEV_RELATIVE_MOTION: u32 = bit(5);
pub const EVDEV_BUTTON: u32 = bit(6);

// enum evdev_device_seat_capability
pub const EVDEV_DEVICE_NO_CAPABILITIES: u32 = 0;
pub const EVDEV_DEVICE_POINTER: u32 = bit(0);
pub const EVDEV_DEVICE_KEYBOARD: u32 = bit(1);
pub const EVDEV_DEVICE_TOUCH: u32 = bit(2);
pub const EVDEV_DEVICE_TABLET: u32 = bit(3);
pub const EVDEV_DEVICE_TABLET_PAD: u32 = bit(4);
pub const EVDEV_DEVICE_GESTURE: u32 = bit(5);
pub const EVDEV_DEVICE_SWITCH: u32 = bit(6);

// enum evdev_device_tags
pub const EVDEV_TAG_NONE: u32 = 0;
pub const EVDEV_TAG_EXTERNAL_MOUSE: u32 = bit(0);
pub const EVDEV_TAG_INTERNAL_TOUCHPAD: u32 = bit(1);
pub const EVDEV_TAG_EXTERNAL_TOUCHPAD: u32 = bit(2);
pub const EVDEV_TAG_TRACKPOINT: u32 = bit(3);
pub const EVDEV_TAG_KEYBOARD: u32 = bit(4);
pub const EVDEV_TAG_LID_SWITCH: u32 = bit(5);
pub const EVDEV_TAG_INTERNAL_KEYBOARD: u32 = bit(6);
pub const EVDEV_TAG_EXTERNAL_KEYBOARD: u32 = bit(7);
pub const EVDEV_TAG_TABLET_MODE_SWITCH: u32 = bit(8);
pub const EVDEV_TAG_TABLET_TOUCHPAD: u32 = bit(9);
pub const EVDEV_TAG_VIRTUAL: u32 = bit(10);
pub const EVDEV_TAG_KEYPAD_SLIDE_SWITCH: u32 = bit(11);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvdevMiddlebuttonState {
    #[default]
    Idle,
    LeftDown,
    RightDown,
    Middle,
    LeftUpPending,
    RightUpPending,
    IgnoreLr,
    IgnoreL,
    IgnoreR,
    Passthrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvdevMiddlebuttonEvent {
    LDown,
    RDown,
    Other,
    LUp,
    RUp,
    Timeout,
    AllUp,
}

// enum evdev_device_model
pub const EVDEV_MODEL_DEFAULT: u32 = 0;
pub const EVDEV_MODEL_WACOM_TOUCHPAD: u32 = bit(1);
pub const EVDEV_MODEL_SYNAPTICS_SERIAL_TOUCHPAD: u32 = bit(2);
pub const EVDEV_MODEL_ALPS_SERIAL_TOUCHPAD: u32 = bit(3);
pub const EVDEV_MODEL_LENOVO_T450_TOUCHPAD: u32 = bit(4);
pub const EVDEV_MODEL_APPLE_TOUCHPAD_ONEBUTTON: u32 = bit(5);
pub const EVDEV_MODEL_LENOVO_SCROLLPOINT: u32 = bit(6);
// udev tags, not true quirks
pub const EVDEV_MODEL_TEST_DEVICE: u32 = bit(20);
pub const EVDEV_MODEL_TRACKBALL: u32 = bit(21);
pub const EVDEV_MODEL_LENOVO_X220_TOUCHPAD_FW81: u32 = bit(22);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvdevButtonScrollState {
    #[default]
    Idle,
    /// button is down
    ButtonDown,
    /// ready for scroll events
    Ready,
    /// have sent scroll events
    Scrolling,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvdevButtonScrollLockState {
    #[default]
    Disabled,
    Idle,
    Firstdown,
    Firstup,
    Seconddown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvdevArbitrationState {
    #[default]
    NotActive,
    IgnoreAll,
    IgnoreRect,
}

// enum evdev_device_udev_tags
const EVDEV_UDEV_TAG_NONE: u32 = 0;
const EVDEV_UDEV_TAG_INPUT: u32 = bit(0);
const EVDEV_UDEV_TAG_KEYBOARD: u32 = bit(1);
const EVDEV_UDEV_TAG_MOUSE: u32 = bit(2);
const EVDEV_UDEV_TAG_TOUCHPAD: u32 = bit(3);
const EVDEV_UDEV_TAG_TOUCHSCREEN: u32 = bit(4);
const EVDEV_UDEV_TAG_TABLET: u32 = bit(5);
const EVDEV_UDEV_TAG_JOYSTICK: u32 = bit(6);
const EVDEV_UDEV_TAG_ACCELEROMETER: u32 = bit(7);
const EVDEV_UDEV_TAG_TABLET_PAD: u32 = bit(8);
const EVDEV_UDEV_TAG_POINTINGSTICK: u32 = bit(9);
const EVDEV_UDEV_TAG_TRACKBALL: u32 = bit(10);
const EVDEV_UDEV_TAG_SWITCH: u32 = bit(11);

const EVDEV_UDEV_TAG_MATCHES: [(&str, u32); 13] = [
    ("ID_INPUT", EVDEV_UDEV_TAG_INPUT),
    ("ID_INPUT_KEYBOARD", EVDEV_UDEV_TAG_KEYBOARD),
    ("ID_INPUT_KEY", EVDEV_UDEV_TAG_KEYBOARD),
    ("ID_INPUT_MOUSE", EVDEV_UDEV_TAG_MOUSE),
    ("ID_INPUT_TOUCHPAD", EVDEV_UDEV_TAG_TOUCHPAD),
    ("ID_INPUT_TOUCHSCREEN", EVDEV_UDEV_TAG_TOUCHSCREEN),
    ("ID_INPUT_TABLET", EVDEV_UDEV_TAG_TABLET),
    ("ID_INPUT_TABLET_PAD", EVDEV_UDEV_TAG_TABLET_PAD),
    ("ID_INPUT_JOYSTICK", EVDEV_UDEV_TAG_JOYSTICK),
    ("ID_INPUT_ACCELEROMETER", EVDEV_UDEV_TAG_ACCELEROMETER),
    ("ID_INPUT_POINTINGSTICK", EVDEV_UDEV_TAG_POINTINGSTICK),
    ("ID_INPUT_TRACKBALL", EVDEV_UDEV_TAG_TRACKBALL),
    ("ID_INPUT_SWITCH", EVDEV_UDEV_TAG_SWITCH),
];

const WELL_KNOWN_KEYBOARD_KEYS: [u16; 10] = [
    ev::KEY_LEFTCTRL,
    ev::KEY_CAPSLOCK,
    ev::KEY_NUMLOCK,
    ev::KEY_INSERT,
    ev::KEY_MUTE,
    ev::KEY_CALC,
    ev::KEY_FILE,
    ev::KEY_MAIL,
    ev::KEY_PLAYPAUSE,
    ev::KEY_BRIGHTNESSDOWN,
];

// The filter API (filter.h) used by the evdev code.
pub use crate::filter::{
    FilterScrollType, filter_dispatch, filter_dispatch_constant, filter_dispatch_scroll,
};
use crate::filter::{
    create_custom_accelerator_filter, create_pointer_accelerator_filter_flat,
    create_pointer_accelerator_filter_linear, create_pointer_accelerator_filter_linear_low_dpi,
    create_pointer_accelerator_filter_trackpoint,
    create_pointer_accelerator_filter_trackpoint_flat, filter_get_speed, filter_get_type,
    filter_set_accel_config, filter_set_speed,
};
pub use crate::filter_private::{DEFAULT_MOUSE_DPI, MotionFilter};

// ---------------------------------------------------------------- structs

#[derive(Clone, Copy, Debug, Default)]
pub struct EvdevWarningRange {
    pub min: DeviceCoords,
    pub max: DeviceCoords,
    pub range_warn_limit: Ratelimit,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EvdevDeviceAbs {
    pub absinfo_x: InputAbsinfo,
    pub absinfo_y: InputAbsinfo,
    /// PORT: true where upstream's `absinfo_x`/`absinfo_y` pointers are non-NULL.
    pub has_absinfo: bool,
    pub is_fake_resolution: bool,
    pub apply_calibration: bool,
    pub calibration: Matrix,
    /// from LIBINPUT_CALIBRATION_MATRIX
    pub default_calibration: Matrix,
    /// as supplied by the caller
    pub usermatrix: Matrix,
    pub dimensions: DeviceCoords,
    pub warning_range: EvdevWarningRange,
}

pub type ChangeFunc = fn(&EvdevDevice);

#[derive(Clone)]
pub struct EvdevDeviceScroll {
    pub timer: Sp<LibinputTimer>,
    /// Currently enabled method, button
    pub method: LibinputConfigScrollMethod,
    pub button: EvdevUsage,
    pub button_down_time: Usec,
    /// set during device init, used at runtime to delay changes until all buttons are up
    pub want_method: LibinputConfigScrollMethod,
    pub want_button: EvdevUsage,
    /// Checks if buttons are down and commits the setting
    pub change_scroll_method: Option<ChangeFunc>,
    pub button_scroll_state: EvdevButtonScrollState,
    pub threshold: f64,
    pub direction_lock_threshold: f64,
    pub direction: u32,
    pub buildup: NormalizedCoords,
    /// set during device init if we want natural scrolling, used at runtime to enable/disable the feature
    pub natural_scrolling_enabled: bool,
    /// set during device init to invert direction of horizontal scrolling
    pub invert_horizontal_scrolling: bool,
    /// angle per REL_WHEEL click in degrees
    pub wheel_click_angle: WheelAngle,
    pub lock_state: EvdevButtonScrollLockState,
    pub want_lock_enabled: bool,
    pub lock_enabled: bool,
}

impl Default for EvdevDeviceScroll {
    fn default() -> Self {
        Self {
            timer: Sp::null(),
            method: LibinputConfigScrollMethod::NoScroll,
            button: EvdevUsage(0),
            button_down_time: Usec(0),
            want_method: LibinputConfigScrollMethod::NoScroll,
            want_button: EvdevUsage(0),
            change_scroll_method: None,
            button_scroll_state: EvdevButtonScrollState::Idle,
            threshold: 0.0,
            direction_lock_threshold: 0.0,
            direction: 0,
            buildup: NormalizedCoords::default(),
            natural_scrolling_enabled: false,
            invert_horizontal_scrolling: false,
            wheel_click_angle: WheelAngle::default(),
            lock_state: EvdevButtonScrollLockState::Disabled,
            want_lock_enabled: false,
            lock_enabled: false,
        }
    }
}

#[derive(Default)]
pub struct EvdevDevicePointer {
    pub filter: Mut<Option<Box<dyn MotionFilter>>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EvdevDeviceLeftHanded {
    /// left-handed currently enabled
    pub enabled: bool,
    /// set during device init if we want left_handed config, used at runtime to delay the effect until buttons are up
    pub want_enabled: bool,
    /// Checks if buttons are down and commits the setting
    pub change_to_enabled: Option<ChangeFunc>,
}

#[derive(Clone, Default)]
pub struct EvdevDeviceMiddlebutton {
    /// middle-button emulation enabled
    pub enabled: bool,
    pub enabled_default: bool,
    pub want_enabled: bool,
    pub state: EvdevMiddlebuttonState,
    pub timer: Sp<LibinputTimer>,
    pub button_mask: u32,
    pub first_event_time: Usec,
}

/// `struct evdev_device`
pub struct EvdevDevice {
    /// `struct libinput_device base`
    pub base: LibinputDevice,
    pub source: Mut<Option<Rc<LibinputSource>>>,
    pub dispatch: Mut<Sp<dyn EvdevDispatch>>,
    pub evdev: Libevdev,
    pub udev_device: hypertk_uevent::Device,
    pub output_name: Mut<Option<String>>,
    pub devname: Mut<String>,
    pub log_prefix_name: Mut<String>,
    pub sysname: String,
    pub was_removed: Mut<bool>,
    pub fd: Mut<RawFd>,
    pub seat_caps: Mut<u32>,
    pub tags: Mut<u32>,
    pub is_mt: Mut<bool>,
    pub is_suspended: Mut<bool>,
    /// HW resolution
    pub dpi: Mut<i32>,
    /// trackpoint constant multiplier
    pub trackpoint_multiplier: Mut<f64>,
    /// whether averaging should be applied on velocity calculation
    pub use_velocity_averaging: Mut<bool>,
    /// ratelimit for SYN_DROPPED logging
    pub syn_drop_limit: Mut<Ratelimit>,
    /// ratelimit for delayd processing logging
    pub delay_warning_limit: Mut<Ratelimit>,
    /// ratelimit for REL_* events from non-pointer devices
    pub nonpointer_rel_limit: Mut<Ratelimit>,
    pub model_flags: Mut<u32>,
    pub abs: Mut<EvdevDeviceAbs>,
    pub scroll: Mut<EvdevDeviceScroll>,
    pub pointer: EvdevDevicePointer,
    /// Key counter used for multiplexing button events internally in libinput.
    pub key_count: Mut<[u8; KEY_CNT]>,
    pub left_handed: Mut<EvdevDeviceLeftHanded>,
    pub middlebutton: Mut<EvdevDeviceMiddlebutton>,
}

impl Object for EvdevDevice {
    /// `libinput_device_unref` at refcount zero.
    fn destructor(&self) {
        crate::libinput::libinput_device_destroy(self);
    }
}

/// The result of `evdev_device_create` (upstream: a device, `EVDEV_UNHANDLED_DEVICE` or NULL).
pub enum EvdevDeviceCreate {
    Device(Sp<EvdevDevice>),
    Unhandled,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvdevDispatchType {
    Fallback,
    Touchpad,
    Tablet,
    TabletPad,
    Totem,
}

/// The `sendevents` member of `struct evdev_dispatch`; the config table lives in `device.base.config.sendevents`.
pub struct EvdevDispatchSendevents {
    pub current_mode: Mut<u32>,
}

impl Default for EvdevDispatchSendevents {
    fn default() -> Self {
        Self {
            current_mode: Mut::new(LIBINPUT_CONFIG_SEND_EVENTS_ENABLED),
        }
    }
}

/// `struct evdev_dispatch` with its `struct evdev_dispatch_interface`.
#[allow(unused_variables)]
pub trait EvdevDispatch: Castable {
    /// `dispatch_type`
    fn dispatch_type(&self) -> EvdevDispatchType;
    /// `sendevents`
    fn sendevents(&self) -> &EvdevDispatchSendevents;
    /// Process an evdev input event.
    fn process(&self, device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec);
    /// Device is being suspended
    fn suspend(&self, device: &EvdevDevice) {}
    /// Device is being removed (may be NULL)
    fn remove(&self) {}
    /// Destroy an event dispatch handler and free all its resources.
    fn destroy(&self) {}
    /// A new device was added
    fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {}
    /// A device was removed
    fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {}
    /// A device was suspended
    fn device_suspended(&self, device: &EvdevDevice, suspended_device: &EvdevDevice) {}
    /// A device was resumed
    fn device_resumed(&self, device: &EvdevDevice, resumed_device: &EvdevDevice) {}
    /// Called immediately after the LIBINPUT_EVENT_DEVICE_ADDED event was sent
    fn post_added(&self, device: &EvdevDevice) {}
    /// Whether `touch_arbitration_toggle` is implemented.
    fn has_touch_arbitration_toggle(&self) -> bool {
        false
    }
    /// For touch arbitration, called on the device that should enable/disable touch capabilities.
    fn touch_arbitration_toggle(
        &self,
        device: &EvdevDevice,
        which: EvdevArbitrationState,
        rect: Option<&PhysRect>,
        now: Usec,
    ) {
    }
    /// Whether `touch_arbitration_update_rect` is implemented.
    fn has_touch_arbitration_update_rect(&self) -> bool {
        false
    }
    /// Called when touch arbitration is on, updates the area where touch arbitration should apply.
    fn touch_arbitration_update_rect(&self, device: &EvdevDevice, rect: &PhysRect, now: Usec) {}
    /// Return the state of the given switch
    fn get_switch_state(&self, which: LibinputSwitch) -> LibinputSwitchState {
        panic!("get_switch_state is not implemented by this dispatch");
    }
    /// Whether `left_handed_toggle` is implemented.
    fn has_left_handed_toggle(&self) -> bool {
        false
    }
    fn left_handed_toggle(&self, device: &EvdevDevice, left_handed_enabled: bool) {}
    fn disable_feature(&self, feature: LibinputFeature) {}
}

pub fn evdev_verify_dispatch_type(dispatch: &dyn EvdevDispatch, type_: EvdevDispatchType) {
    if dispatch.dispatch_type() != type_ {
        std::process::abort();
    }
}

/// `struct evdev_paired_device`
pub struct EvdevPairedDevice {
    pub device: Mut<Wp<EvdevDevice>>,
    pub listener: Rc<LibinputEventListener>,
    /// generic flags used by the caller
    pub flags: Mut<u32>,
}

/// `evdev_paired_device_destroy`: the caller removes the entry from its list.
pub fn evdev_paired_device_destroy(device: &EvdevPairedDevice) {
    device.device.set(Wp::null());
    libinput_device_remove_event_listener(&device.listener);
}

// ---------------------------------------------------------------- inline helpers of evdev.h

pub fn evdev_libinput_context(device: &EvdevDevice) -> Pinned<Libinput> {
    device.base.seat.pin().libinput.pin()
}

pub fn evdev_device_disable_feature(device: &EvdevDevice, feature: LibinputFeature) {
    let dispatch = device.dispatch.get();
    if dispatch.valid() {
        dispatch.disable_feature(feature);
    }
}

pub fn evdev_device_has_model_quirk(device: &EvdevDevice, model_quirk: Quirk) -> bool {
    libinput_device_has_model_quirk(device, model_quirk)
}

pub fn evdev_convert_xy_to_mm(device: &EvdevDevice, x: i32, y: i32) -> PhysCoords {
    let abs = device.abs.get();
    PhysCoords {
        x: absinfo_convert_to_mm(&abs.absinfo_x, x as f64),
        y: absinfo_convert_to_mm(&abs.absinfo_y, y as f64),
    }
}

pub fn evdev_to_left_handed(device: &EvdevDevice, button: EvdevUsage) -> EvdevUsage {
    if device.left_handed.borrow().enabled {
        if evdev_usage_eq(button, EVDEV_BTN_LEFT) {
            return evdev_usage_from(EVDEV_BTN_RIGHT);
        } else if evdev_usage_eq(button, EVDEV_BTN_RIGHT) {
            return evdev_usage_from(EVDEV_BTN_LEFT);
        }
    }
    button
}

/// Apply a hysteresis filtering to the coordinate in, based on the current hysteresis center and
/// the margin. If 'in' is within 'margin' of center, return the center (and thus filter the
/// motion). If 'in' is outside, return a point on the edge of the new margin (which is an ellipse,
/// usually a circle).
pub fn evdev_hysteresis(
    in_: &DeviceCoords,
    center: &DeviceCoords,
    margin: &DeviceCoords,
) -> DeviceCoords {
    let dx = in_.x - center.x;
    let dy = in_.y - center.y;
    let dx2 = dx * dx;
    let dy2 = dy * dy;
    let a = margin.x;
    let b = margin.y;

    if a == 0 || b == 0 {
        return *in_;
    }

    // Basic equation for an ellipse of radii a,b:
    //   x²/a² + y²/b² = 1
    // But we start by making a scaled ellipse passing through the relative finger location
    // (dx,dy). So the scale of this ellipse is the ratio of finger_distance to margin_distance:
    //   dx²/a² + dy²/b² = normalized_finger_distance²
    let normalized_finger_distance =
        (dx2 as f64 / (a * a) as f64 + dy2 as f64 / (b * b) as f64).sqrt();

    // Which means anything less than 1 is within the elliptical margin
    if normalized_finger_distance < 1.0 {
        return *center;
    }

    let finger_distance = ((dx2 + dy2) as f64).sqrt();
    let margin_distance = finger_distance / normalized_finger_distance;

    // Now calculate the x,y coordinates on the edge of the margin ellipse where it intersects
    // the finger vector. Shortcut: We achieve this by finding the point with the same gradient
    // as dy/dx.
    let (lag_x, lag_y);
    if dx != 0 {
        let gradient = dy as f64 / dx as f64;
        lag_x = margin_distance / (gradient * gradient + 1.0).sqrt();
        lag_y = ((margin_distance + lag_x) * (margin_distance - lag_x)).sqrt();
    } else {
        // Infinite gradient
        lag_x = 0.0;
        lag_y = margin_distance;
    }

    // 'result' is the centre of an ellipse (radii a,b) which has been dragged by the finger
    // moving inside it to 'in'. The finger is now touching the margin ellipse at some point:
    // (±lag_x,±lag_y)
    DeviceCoords {
        x: if dx >= 0 {
            (in_.x as f64 - lag_x) as i32
        } else {
            (in_.x as f64 + lag_x) as i32
        },
        y: if dy >= 0 {
            (in_.y as f64 - lag_y) as i32
        } else {
            (in_.y as f64 + lag_y) as i32
        },
    }
}

fn evdev_log_prefix(device: &EvdevDevice, priority: LibinputLogPriority) -> String {
    // Anything info and above is user-visible, use the device name
    if priority > LibinputLogPriority::Debug {
        format!("{}: ", device.log_prefix_name.get())
    } else {
        String::new()
    }
}

pub fn evdev_log_msg(
    device: &EvdevDevice,
    priority: LibinputLogPriority,
    args: fmt::Arguments<'_>,
) {
    let libinput = evdev_libinput_context(device);
    if !log_is_logged(&libinput, priority) {
        return;
    }
    log_msg(
        &libinput,
        priority,
        format_args!(
            "{:<7} - {}{}",
            evdev_device_get_sysname(device),
            evdev_log_prefix(device, priority),
            args
        ),
    );
}

pub fn evdev_log_msg_ratelimit(
    device: &EvdevDevice,
    ratelimit: &Mut<Ratelimit>,
    priority: LibinputLogPriority,
    args: fmt::Arguments<'_>,
) {
    let libinput = evdev_libinput_context(device);
    if !log_is_logged(&libinput, priority) {
        return;
    }

    let state = ratelimit_test(&mut ratelimit.borrow_mut());
    if state == RatelimitState::Exceeded {
        return;
    }

    log_msg(
        &libinput,
        priority,
        format_args!(
            "{:<7} - {}{}",
            evdev_device_get_sysname(device),
            evdev_log_prefix(device, priority),
            args
        ),
    );

    if state == RatelimitState::Threshold {
        let r = ratelimit.get();
        let ht = to_human_time(r.interval);
        evdev_log_msg(
            device,
            priority,
            format_args!(
                "WARNING: log rate limit exceeded ({} msgs per {}{}). Discarding future messages.\n",
                r.burst, ht.value, ht.unit
            ),
        );
    }
}

#[macro_export]
macro_rules! evdev_log_debug {
    ($d:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_info {
    ($d:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_error {
    ($d:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_kernel {
    ($d:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_libinput {
    ($d:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_client {
    ($d:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg(&$d, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("client bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_debug_ratelimit {
    ($d:expr, $r:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_info_ratelimit {
    ($d:expr, $r:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_error_ratelimit {
    ($d:expr, $r:expr, $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_kernel_ratelimit {
    ($d:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_libinput_ratelimit {
    ($d:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! evdev_log_bug_client_ratelimit {
    ($d:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::evdev::evdev_log_msg_ratelimit(&$d, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("client bug: ", $fmt) $($arg)*)) };
}

fn evdev_not_abs(device: &EvdevDevice) -> bool {
    if !device.abs.borrow().has_absinfo {
        log_bug_libinput!(
            evdev_libinput_context(device),
            "{}: is not an abs device\n",
            device.devname.get()
        );
        return true;
    }
    false
}

/// Convert the pair of delta coordinates in device space to mm.
pub fn evdev_device_unit_delta_to_mm(device: &EvdevDevice, units: &DeviceCoords) -> PhysCoords {
    if evdev_not_abs(device) {
        return PhysCoords::default();
    }
    let abs = device.abs.get();
    PhysCoords {
        x: units.x as f64 / abs.absinfo_x.resolution as f64,
        y: units.y as f64 / abs.absinfo_y.resolution as f64,
    }
}

/// Convert the pair of coordinates in device space to mm. This takes the axis min into account,
/// i.e. a unit of min is equivalent to 0 mm.
pub fn evdev_device_units_to_mm(device: &EvdevDevice, units: &DeviceCoords) -> PhysCoords {
    if evdev_not_abs(device) {
        return PhysCoords::default();
    }
    let abs = device.abs.get();
    // PORT: upstream divides two ints here (integer division); kept.
    PhysCoords {
        x: ((units.x - abs.absinfo_x.minimum) / abs.absinfo_x.resolution) as f64,
        y: ((units.y - abs.absinfo_y.minimum) / abs.absinfo_y.resolution) as f64,
    }
}

/// Convert the pair of coordinates in mm to device units. This takes the axis min into account,
/// i.e. 0 mm  is equivalent to the min.
pub fn evdev_device_mm_to_units(device: &EvdevDevice, mm: &PhysCoords) -> DeviceCoords {
    if evdev_not_abs(device) {
        return DeviceCoords::default();
    }
    let abs = device.abs.get();
    DeviceCoords {
        x: (mm.x * abs.absinfo_x.resolution as f64 + abs.absinfo_x.minimum as f64) as i32,
        y: (mm.y * abs.absinfo_y.resolution as f64 + abs.absinfo_y.minimum as f64) as i32,
    }
}

pub fn evdev_phys_rect_to_units(device: &EvdevDevice, mm: &PhysRect) -> DeviceCoordRect {
    if evdev_not_abs(device) {
        return DeviceCoordRect::default();
    }
    let abs = device.abs.get();
    DeviceCoordRect {
        x: (mm.x * abs.absinfo_x.resolution as f64 + abs.absinfo_x.minimum as f64) as i32,
        y: (mm.y * abs.absinfo_y.resolution as f64 + abs.absinfo_y.minimum as f64) as i32,
        w: (mm.w * abs.absinfo_x.resolution as f64) as i32,
        h: (mm.h * abs.absinfo_y.resolution as f64) as i32,
    }
}

pub fn evdev_device_init_abs_range_warnings(device: &EvdevDevice) {
    let mut abs = device.abs.borrow_mut(); // leaf
    let x = abs.absinfo_x;
    let y = abs.absinfo_y;
    let width = abs.dimensions.x;
    let height = abs.dimensions.y;

    abs.warning_range.min.x = (x.minimum as f64 - 0.05 * width as f64) as i32;
    abs.warning_range.min.y = (y.minimum as f64 - 0.05 * height as f64) as i32;
    abs.warning_range.max.x = (x.maximum as f64 + 0.05 * width as f64) as i32;
    abs.warning_range.max.y = (y.maximum as f64 + 0.05 * height as f64) as i32;

    // One warning every 5 min is enough
    ratelimit_init(
        &mut abs.warning_range.range_warn_limit,
        usec_from_seconds(3000),
        1,
    );
}

pub fn evdev_device_check_abs_axis_range(device: &EvdevDevice, usage: EvdevUsage, value: i32) {
    let range = device.abs.borrow().warning_range;
    let (min, max) = match evdev_usage_enum(usage) {
        EVDEV_ABS_X | EVDEV_ABS_MT_POSITION_X => (range.min.x, range.max.x),
        EVDEV_ABS_Y | EVDEV_ABS_MT_POSITION_Y => (range.min.y, range.max.y),
        _ => return,
    };

    if value < min || value > max {
        let libinput = evdev_libinput_context(device);
        let mut limit = range.range_warn_limit;
        log_info_ratelimit!(
            libinput,
            &mut limit,
            "Axis {:#x} value {} is outside expected range [{}, {}]\nSee {}/absolute-coordinate-ranges.html for details\n",
            evdev_usage_enum(usage),
            value,
            min,
            max,
            HTTP_DOC_LINK
        );
        device.abs.borrow_mut().warning_range.range_warn_limit = limit;
    }
}

/// `HTTP_DOC_LINK` (config.h): the documentation of this libinput version, defined once in libinput.rs.
pub use crate::libinput::HTTP_DOC_LINK;

pub fn evdev_device_is_virtual(device: &EvdevDevice) -> bool {
    device.tags.get() & EVDEV_TAG_VIRTUAL != 0
}

pub fn keycode_from_usage(usage: EvdevUsage) -> Keycode {
    let type_ = evdev_usage_type(usage);
    assert_eq!(type_, ev::EV_KEY);
    Keycode(evdev_usage_code(usage) as u32)
}

pub fn button_code_from_usage(usage: EvdevUsage) -> ButtonCode {
    let type_ = evdev_usage_type(usage);
    assert_eq!(type_, ev::EV_KEY);
    ButtonCode(evdev_usage_code(usage) as u32)
}

fn has_code(device: &EvdevDevice, type_: u16, code: u16) -> bool {
    device.evdev.borrow().has_event_code(type_, code)
}

fn abs_info(device: &EvdevDevice, code: u16) -> Option<InputAbsinfo> {
    device.evdev.borrow().get_abs_info(code).copied()
}

// ---------------------------------------------------------------- evdev.c

fn parse_udev_flag(
    device: &EvdevDevice,
    udev_device: &hypertk_uevent::Device,
    property: &str,
) -> bool {
    let Some(val) = udev_device.property_value(property) else {
        return false;
    };

    match parse_boolean_property(Some(val)) {
        Some(b) => b,
        None => {
            evdev_log_error!(
                device,
                "property {} has invalid value '{}'\n",
                property,
                val
            );
            false
        }
    }
}

pub fn evdev_update_key_down_count(device: &EvdevDevice, usage: EvdevUsage, pressed: i32) -> i32 {
    let mut key_count = 0;
    assert!(evdev_usage_ge(usage, EVDEV_KEY_RESERVED) && evdev_usage_le(usage, EVDEV_KEY_MAX));

    let code = evdev_usage_code(usage) as usize;

    if pressed != 0 {
        let mut kc = device.key_count.borrow_mut(); // leaf
        kc[code] = kc[code].wrapping_add(1);
        key_count = kc[code] as i32;
    } else {
        let current = device.key_count.borrow()[code];
        if current > 0 {
            let mut kc = device.key_count.borrow_mut(); // leaf
            kc[code] -= 1;
            key_count = kc[code] as i32;
        } else {
            evdev_log_bug_libinput!(
                device,
                "releasing key {} ({:#x}) with count {}\n",
                ev::event_code_get_name(ev::EV_KEY, code as u16).unwrap_or("?"),
                evdev_usage_as_uint32_t(usage),
                current
            );
        }
    }

    if key_count > 32 {
        evdev_log_bug_libinput!(
            device,
            "key count for {} reached abnormal values\n",
            ev::event_code_get_name(ev::EV_KEY, code as u16).unwrap_or("?")
        );
    }

    key_count
}

pub fn evdev_device_switch_get_state(
    device: &EvdevDevice,
    sw: LibinputSwitch,
) -> LibinputSwitchState {
    let dispatch = device.dispatch.get();
    dispatch.get_switch_state(sw)
}

pub fn evdev_pointer_notify_physical_button(
    device: &EvdevDevice,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    if crate::evdev_middle_button::evdev_middlebutton_filter_button(device, time, button, state) {
        return;
    }

    evdev_pointer_notify_button(device, time, button, state);
}

fn evdev_pointer_post_button(
    device: &EvdevDevice,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    let down_count = evdev_update_key_down_count(device, button, state as i32);

    if (state == LibinputButtonState::Pressed && down_count == 1)
        || (state == LibinputButtonState::Released && down_count == 0)
    {
        pointer_notify_button(device, time, button_code_from_usage(button), state);

        if state == LibinputButtonState::Released {
            let change_to_enabled = device.left_handed.borrow().change_to_enabled;
            if let Some(f) = change_to_enabled {
                f(device);
            }

            let change_scroll_method = device.scroll.borrow().change_scroll_method;
            if let Some(f) = change_scroll_method {
                f(device);
            }
        }
    }
}

fn evdev_button_scroll_timeout(device: &EvdevDevice, _time: Usec) {
    device.scroll.borrow_mut().button_scroll_state = EvdevButtonScrollState::Ready;
}

fn evdev_button_scroll_button(device: &EvdevDevice, time: Usec, is_press: bool) {
    // Where the button lock is enabled, we wrap the buttons into their own little state machine
    // and filter out the events.
    let lock_state = device.scroll.borrow().lock_state;
    match lock_state {
        EvdevButtonScrollLockState::Disabled => {}
        EvdevButtonScrollLockState::Idle => {
            assert!(is_press);
            device.scroll.borrow_mut().lock_state = EvdevButtonScrollLockState::Firstdown;
            evdev_log_debug!(device, "scroll lock: first down\n");
            // handle event
        }
        EvdevButtonScrollLockState::Firstdown => {
            assert!(!is_press);
            device.scroll.borrow_mut().lock_state = EvdevButtonScrollLockState::Firstup;
            evdev_log_debug!(device, "scroll lock: first up\n");
            return; // filter release event
        }
        EvdevButtonScrollLockState::Firstup => {
            assert!(is_press);
            device.scroll.borrow_mut().lock_state = EvdevButtonScrollLockState::Seconddown;
            evdev_log_debug!(device, "scroll lock: second down\n");
            return; // filter press event
        }
        EvdevButtonScrollLockState::Seconddown => {
            assert!(!is_press);
            device.scroll.borrow_mut().lock_state = EvdevButtonScrollLockState::Idle;
            evdev_log_debug!(device, "scroll lock: idle\n");
            // handle event
        }
    }

    if is_press {
        let scroll_button = device.scroll.borrow().button;
        if evdev_usage_lt(scroll_button, EVDEV_BTN_LEFT + 5) {
            // For mouse buttons 1-5 (0x110 to 0x114) we apply a timeout before scrolling since
            // the button could also be used for regular clicking.
            let mut flags = TIMER_FLAG_NONE;

            device.scroll.borrow_mut().button_scroll_state = EvdevButtonScrollState::ButtonDown;

            // Special case: if middle button emulation is enabled and our scroll button is the
            // left or right button, we only get here *after* the middle button timeout has
            // expired for that button press. The time passed is the button-down time though
            // (which is in the past), so we have to allow for a negative timer to be set.
            if device.middlebutton.borrow().enabled
                && (evdev_usage_eq(scroll_button, EVDEV_BTN_LEFT)
                    || evdev_usage_eq(scroll_button, EVDEV_BTN_RIGHT))
            {
                flags = TIMER_FLAG_ALLOW_NEGATIVE;
            }

            let timer = device.scroll.borrow().timer.clone();
            libinput_timer_set_flags(
                &timer,
                usec_add(time, default_button_scroll_timeout()),
                flags,
            );
        } else {
            // For extra mouse buttons numbered 6 or more (0x115+) we assume it is dedicated
            // exclusively to scrolling, so we don't apply the timeout in order to provide
            // immediate scrolling responsiveness.
            device.scroll.borrow_mut().button_scroll_state = EvdevButtonScrollState::Ready;
        }
        device.scroll.borrow_mut().button_down_time = time;
        evdev_log_debug!(device, "btnscroll: down\n");
    } else {
        let timer = device.scroll.borrow().timer.clone();
        libinput_timer_cancel(&timer);
        let (state, down_time, button) = {
            let s = device.scroll.borrow(); // leaf
            (s.button_scroll_state, s.button_down_time, s.button)
        };
        match state {
            EvdevButtonScrollState::Idle => {
                evdev_log_bug_libinput!(device, "invalid state IDLE for button up\n");
            }
            EvdevButtonScrollState::ButtonDown | EvdevButtonScrollState::Ready => {
                evdev_log_debug!(device, "btnscroll: cancel\n");

                // If the button is released quickly enough or without scroll events, emit the
                // button press/release events.
                evdev_pointer_post_button(device, down_time, button, LibinputButtonState::Pressed);
                evdev_pointer_post_button(device, time, button, LibinputButtonState::Released);
            }
            EvdevButtonScrollState::Scrolling => {
                evdev_log_debug!(device, "btnscroll: up\n");
                evdev_stop_scroll(device, time, LibinputPointerAxisSource::Continuous);
            }
        }

        device.scroll.borrow_mut().button_scroll_state = EvdevButtonScrollState::Idle;
    }
}

pub fn evdev_pointer_notify_button(
    device: &EvdevDevice,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    let (method, scroll_button) = {
        let s = device.scroll.borrow(); // leaf
        (s.method, s.button)
    };
    if method == LibinputConfigScrollMethod::OnButtonDown
        && evdev_usage_cmp(button, scroll_button) == 0
    {
        evdev_button_scroll_button(device, time, state == LibinputButtonState::Pressed);
        return;
    }

    evdev_pointer_post_button(device, time, button, state);
}

pub fn evdev_device_led_update(device: &EvdevDevice, leds: u32) {
    let map: [(u32, u16); 5] = [
        (LIBINPUT_LED_NUM_LOCK, ev::LED_NUML),
        (LIBINPUT_LED_CAPS_LOCK, ev::LED_CAPSL),
        (LIBINPUT_LED_SCROLL_LOCK, ev::LED_SCROLLL),
        (LIBINPUT_LED_COMPOSE, ev::LED_COMPOSE),
        (LIBINPUT_LED_KANA, ev::LED_KANA),
    ];

    if device.seat_caps.get() & EVDEV_DEVICE_KEYBOARD == 0 {
        return;
    }

    let mut evs = [InputEvent::default(); 6];
    for (i, (libinput_led, evdev_led)) in map.iter().enumerate() {
        evs[i].type_ = ev::EV_LED;
        evs[i].code = *evdev_led;
        evs[i].value = (leds & libinput_led != 0) as i32;
    }
    evs[5].type_ = ev::EV_SYN;
    evs[5].code = ev::SYN_REPORT;

    // PORT: write(2) on device->fd goes through hypertk-evdev so simulated devices receive it too.
    let _ = device.evdev.borrow().write_events(&evs); // no, we really don't care about the return value
}

pub fn evdev_transform_absolute(device: &EvdevDevice, point: &mut DeviceCoords) {
    let abs = device.abs.borrow(); // leaf
    if !abs.apply_calibration {
        return;
    }
    matrix_mult_vec(&abs.calibration, &mut point.x, &mut point.y);
}

pub fn evdev_transform_relative(device: &EvdevDevice, point: &mut DeviceCoords) {
    let abs = device.abs.borrow(); // leaf
    if !abs.apply_calibration {
        return;
    }
    let mut rel_matrix = Matrix::default();
    matrix_to_relative(&mut rel_matrix, &abs.calibration);
    matrix_mult_vec(&rel_matrix, &mut point.x, &mut point.y);
}

pub fn evdev_device_transform_x(device: &EvdevDevice, x: f64, width: u32) -> f64 {
    absinfo_scale_axis(&device.abs.borrow().absinfo_x, x, width as f64)
}

pub fn evdev_device_transform_y(device: &EvdevDevice, y: f64, height: u32) -> f64 {
    absinfo_scale_axis(&device.abs.borrow().absinfo_y, y, height as f64)
}

pub fn evdev_notify_axis_legacy_wheel(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta_in: &NormalizedCoords,
    discrete_in: &DiscreteCoords,
) {
    let mut delta = *delta_in;
    let mut discrete = *discrete_in;
    let scroll = device.scroll.borrow().clone();

    if scroll.invert_horizontal_scrolling {
        delta.x *= -1.0;
        discrete.x *= -1;
    }

    if scroll.natural_scrolling_enabled {
        delta.x *= -1.0;
        delta.y *= -1.0;
        discrete.x *= -1;
        discrete.y *= -1;
    }

    pointer_notify_axis_legacy_wheel(device, time, axes, &delta, &discrete);
}

pub fn evdev_notify_axis_wheel(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta_in: &NormalizedCoords,
    v120_in: &WheelV120,
) {
    let mut delta = *delta_in;
    let mut v120 = *v120_in;
    let scroll = device.scroll.borrow().clone();

    if scroll.invert_horizontal_scrolling {
        delta.x *= -1.0;
        v120.x *= -1;
    }

    if scroll.natural_scrolling_enabled {
        delta.x *= -1.0;
        delta.y *= -1.0;
        v120.x *= -1;
        v120.y *= -1;
    }

    pointer_notify_axis_wheel(device, time, axes, &delta, &v120);
}

pub fn evdev_notify_axis_finger(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta_in: &NormalizedCoords,
) {
    let mut delta = *delta_in;

    if device.scroll.borrow().natural_scrolling_enabled {
        delta.x *= -1.0;
        delta.y *= -1.0;
    }

    pointer_notify_axis_finger(device, time, axes, &delta);
}

pub fn evdev_notify_axis_continous(
    device: &EvdevDevice,
    time: Usec,
    axes: u32,
    delta_in: &NormalizedCoords,
) {
    let mut delta = *delta_in;

    if device.scroll.borrow().natural_scrolling_enabled {
        delta.x *= -1.0;
        delta.y *= -1.0;
    }

    pointer_notify_axis_continuous(device, time, axes, &delta);
}

fn evdev_tag_external_mouse(device: &EvdevDevice, _udev_device: &hypertk_uevent::Device) {
    let bustype = device.evdev.borrow().get_id_bustype();
    if bustype == ev::BUS_USB as i32 || bustype == ev::BUS_BLUETOOTH as i32 {
        device
            .tags
            .set(device.tags.get() | EVDEV_TAG_EXTERNAL_MOUSE);
    }
}

fn evdev_tag_trackpoint(device: &EvdevDevice, udev_device: &hypertk_uevent::Device) {
    if !device
        .evdev
        .borrow()
        .has_property(ev::INPUT_PROP_POINTING_STICK)
        && !parse_udev_flag(device, udev_device, "ID_INPUT_POINTINGSTICK")
    {
        return;
    }

    device.tags.set(device.tags.get() | EVDEV_TAG_TRACKPOINT);

    let q = libinput_device_get_quirks(device);
    if let Some(prop) = q
        .as_ref()
        .and_then(|q| quirks_get_string(q, Quirk::AttrTrackpointIntegration))
    {
        if prop == "internal" {
            // noop, this is the default anyway
        } else if prop == "external" {
            device
                .tags
                .set(device.tags.get() | EVDEV_TAG_EXTERNAL_MOUSE);
            evdev_log_info!(device, "is an external pointing stick\n");
        } else {
            evdev_log_info!(device, "tagged with unknown value {}\n", prop);
        }
    }
}

fn evdev_tag_keyboard_internal(device: &EvdevDevice) {
    device
        .tags
        .set((device.tags.get() | EVDEV_TAG_INTERNAL_KEYBOARD) & !EVDEV_TAG_EXTERNAL_KEYBOARD);
}

fn evdev_tag_keyboard_external(device: &EvdevDevice) {
    device
        .tags
        .set((device.tags.get() | EVDEV_TAG_EXTERNAL_KEYBOARD) & !EVDEV_TAG_INTERNAL_KEYBOARD);
}

fn evdev_tag_keyboard(device: &EvdevDevice, _udev_device: &hypertk_uevent::Device) {
    if !device.evdev.borrow().has_event_type(ev::EV_KEY) {
        return;
    }

    for code in ev::KEY_Q..=ev::KEY_P {
        if !has_code(device, ev::EV_KEY, code) {
            return;
        }
    }

    let q = libinput_device_get_quirks(device);
    if let Some(prop) = q
        .as_ref()
        .and_then(|q| quirks_get_string(q, Quirk::AttrKeyboardIntegration))
    {
        if prop == "internal" {
            evdev_tag_keyboard_internal(device);
        } else if prop == "external" {
            evdev_tag_keyboard_external(device);
        } else {
            evdev_log_info!(device, "tagged with unknown value {}\n", prop);
        }
    }

    device.tags.set(device.tags.get() | EVDEV_TAG_KEYBOARD);
}

fn evdev_tag_tablet_touchpad(device: &EvdevDevice) {
    device
        .tags
        .set(device.tags.get() | EVDEV_TAG_TABLET_TOUCHPAD);
}

/// The calibration config of `evdev_init_calibration`.
pub struct EvdevCalibrationConfig;

impl ConfigCalibration for EvdevCalibrationConfig {
    fn has_matrix(&self, device: &EvdevDevice) -> i32 {
        device.abs.borrow().has_absinfo as i32
    }

    fn set_matrix(&self, device: &EvdevDevice, matrix: &[f32; 6]) -> LibinputConfigStatus {
        evdev_device_calibrate(device, matrix);
        LibinputConfigStatus::Success
    }

    fn get_matrix(&self, device: &EvdevDevice, matrix: &mut [f32; 6]) -> i32 {
        let abs = device.abs.borrow(); // leaf
        matrix_to_farray6(&abs.usermatrix, matrix);
        !matrix_is_identity(&abs.usermatrix) as i32
    }

    fn get_default_matrix(&self, device: &EvdevDevice, matrix: &mut [f32; 6]) -> i32 {
        let abs = device.abs.borrow(); // leaf
        matrix_to_farray6(&abs.default_calibration, matrix);
        !matrix_is_identity(&abs.default_calibration) as i32
    }
}

/// The send-events config of `evdev_init_sendevents`.
pub struct EvdevSendeventsConfig;

impl ConfigSendEvents for EvdevSendeventsConfig {
    fn get_modes(&self, _device: &EvdevDevice) -> u32 {
        LIBINPUT_CONFIG_SEND_EVENTS_DISABLED
    }

    fn set_mode(&self, device: &EvdevDevice, mode: u32) -> LibinputConfigStatus {
        let dispatch = device.dispatch.get();

        if mode == dispatch.sendevents().current_mode.get() {
            return LibinputConfigStatus::Success;
        }

        match mode {
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED => {
                evdev_device_resume(device);
            }
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED => evdev_device_suspend(device),
            // no support for combined modes yet
            _ => return LibinputConfigStatus::Unsupported,
        }

        dispatch.sendevents().current_mode.set(mode);

        LibinputConfigStatus::Success
    }

    fn get_mode(&self, device: &EvdevDevice) -> u32 {
        device.dispatch.get().sendevents().current_mode.get()
    }

    fn get_default_mode(&self, _device: &EvdevDevice) -> u32 {
        LIBINPUT_CONFIG_SEND_EVENTS_ENABLED
    }
}

/// The left-handed config of `evdev_init_left_handed`.
pub struct EvdevLeftHandedConfig;

impl ConfigLeftHanded for EvdevLeftHandedConfig {
    fn has(&self, _device: &EvdevDevice) -> i32 {
        // This is only hooked up when we have left-handed configuration, so we can hardcode 1 here
        1
    }

    fn set(&self, device: &EvdevDevice, left_handed: i32) -> LibinputConfigStatus {
        device.left_handed.borrow_mut().want_enabled = left_handed != 0;

        let f = device.left_handed.borrow().change_to_enabled;
        if let Some(f) = f {
            f(device);
        }

        LibinputConfigStatus::Success
    }

    fn get(&self, device: &EvdevDevice) -> i32 {
        // return the wanted configuration, even if it hasn't taken effect yet!
        device.left_handed.borrow().want_enabled as i32
    }

    fn get_default(&self, _device: &EvdevDevice) -> i32 {
        0
    }
}

pub fn evdev_init_left_handed(device: &EvdevDevice, change_to_left_handed: ChangeFunc) {
    device
        .base
        .config
        .left_handed
        .set(Some(Rc::new(EvdevLeftHandedConfig)));
    let mut lh = device.left_handed.borrow_mut(); // leaf
    lh.enabled = false;
    lh.want_enabled = false;
    lh.change_to_enabled = Some(change_to_left_handed);
}

fn call_change_scroll_method(device: &EvdevDevice) {
    let f = device.scroll.borrow().change_scroll_method;
    if let Some(f) = f {
        f(device);
    }
}

/// The scroll-method config of `evdev_init_button_scroll`.
pub struct EvdevScrollConfig;

impl ConfigScrollMethod for EvdevScrollConfig {
    fn get_methods(&self, _device: &EvdevDevice) -> u32 {
        LibinputConfigScrollMethod::OnButtonDown as u32
    }

    fn set_method(
        &self,
        device: &EvdevDevice,
        method: LibinputConfigScrollMethod,
    ) -> LibinputConfigStatus {
        device.scroll.borrow_mut().want_method = method;
        call_change_scroll_method(device);
        LibinputConfigStatus::Success
    }

    fn get_method(&self, device: &EvdevDevice) -> LibinputConfigScrollMethod {
        // return the wanted configuration, even if it hasn't taken effect yet!
        device.scroll.borrow().want_method
    }

    fn get_default_method(&self, device: &EvdevDevice) -> LibinputConfigScrollMethod {
        evdev_scroll_get_default_method(device)
    }

    fn set_button(&self, device: &EvdevDevice, button: u32) -> LibinputConfigStatus {
        device.scroll.borrow_mut().want_button = evdev_usage_from_code(ev::EV_KEY as u32, button);
        call_change_scroll_method(device);
        LibinputConfigStatus::Success
    }

    fn get_button(&self, device: &EvdevDevice) -> u32 {
        // return the wanted configuration, even if it hasn't taken effect yet!
        evdev_usage_code(device.scroll.borrow().want_button) as u32
    }

    fn get_default_button(&self, device: &EvdevDevice) -> u32 {
        evdev_scroll_get_default_button(device)
    }

    fn set_button_lock(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigScrollButtonLockState,
    ) -> LibinputConfigStatus {
        match state {
            LibinputConfigScrollButtonLockState::Disabled => {
                device.scroll.borrow_mut().want_lock_enabled = false
            }
            LibinputConfigScrollButtonLockState::Enabled => {
                device.scroll.borrow_mut().want_lock_enabled = true
            }
        }
        // PORT: the INVALID return for out-of-range enum values cannot happen in Rust.

        call_change_scroll_method(device);

        LibinputConfigStatus::Success
    }

    fn get_button_lock(&self, device: &EvdevDevice) -> LibinputConfigScrollButtonLockState {
        if device.scroll.borrow().lock_state == EvdevButtonScrollLockState::Disabled {
            return LibinputConfigScrollButtonLockState::Disabled;
        }
        LibinputConfigScrollButtonLockState::Enabled
    }

    fn get_default_button_lock(
        &self,
        _device: &EvdevDevice,
    ) -> LibinputConfigScrollButtonLockState {
        LibinputConfigScrollButtonLockState::Disabled
    }
}

fn evdev_scroll_get_default_method(device: &EvdevDevice) -> LibinputConfigScrollMethod {
    if device.tags.get() & EVDEV_TAG_TRACKPOINT != 0 {
        return LibinputConfigScrollMethod::OnButtonDown;
    }

    // Mice without a scroll wheel but with middle button have on-button scrolling by default
    if !has_code(device, ev::EV_REL, ev::REL_WHEEL)
        && !has_code(device, ev::EV_REL, ev::REL_HWHEEL)
        && has_code(device, ev::EV_KEY, ev::BTN_MIDDLE)
    {
        return LibinputConfigScrollMethod::OnButtonDown;
    }

    LibinputConfigScrollMethod::NoScroll
}

fn evdev_scroll_get_default_button(device: &EvdevDevice) -> u32 {
    if has_code(device, ev::EV_KEY, ev::BTN_MIDDLE) {
        return ev::BTN_MIDDLE as u32;
    }

    for code in ev::BTN_SIDE..=ev::BTN_TASK {
        if has_code(device, ev::EV_KEY, code) {
            return code as u32;
        }
    }

    if has_code(device, ev::EV_KEY, ev::BTN_RIGHT) {
        return ev::BTN_RIGHT as u32;
    }

    0
}

pub fn evdev_set_button_scroll_lock_enabled(device: &EvdevDevice, enabled: bool) {
    device.scroll.borrow_mut().lock_state = if enabled {
        EvdevButtonScrollLockState::Idle
    } else {
        EvdevButtonScrollLockState::Disabled
    };
}

pub fn evdev_init_button_scroll(device: &EvdevDevice, change_scroll_method: ChangeFunc) {
    let timer_name = format!("{} btnscroll", evdev_device_get_sysname(device));
    let weak = device.base.self_.get();
    let timer = libinput_timer_init(
        &evdev_libinput_context(device),
        &timer_name,
        Rc::new(move |time| {
            if let Some(d) = weak.try_pin() {
                evdev_button_scroll_timeout(&d, time);
            }
        }),
    );
    device.scroll.borrow_mut().timer = timer;
    device
        .base
        .config
        .scroll_method
        .set(Some(Rc::new(EvdevScrollConfig)));
    let method = evdev_scroll_get_default_method(device);
    let button = evdev_usage_from_code(ev::EV_KEY as u32, evdev_scroll_get_default_button(device));
    let mut s = device.scroll.borrow_mut(); // leaf
    s.method = method;
    s.want_method = s.method;
    s.button = button;
    s.want_button = s.button;
    s.change_scroll_method = Some(change_scroll_method);
}

/// `evdev_init_calibration`: the config table is a unit struct, so the dispatch's member is not needed.
pub fn evdev_init_calibration(device: &EvdevDevice) {
    device
        .base
        .config
        .calibration
        .set(Some(Rc::new(EvdevCalibrationConfig)));
}

pub fn evdev_init_sendevents(device: &EvdevDevice, dispatch: &dyn EvdevDispatch) {
    device
        .base
        .config
        .sendevents
        .set(Some(Rc::new(EvdevSendeventsConfig)));
    dispatch
        .sendevents()
        .current_mode
        .set(LIBINPUT_CONFIG_SEND_EVENTS_ENABLED);
}

/// The natural-scroll config of `evdev_init_natural_scroll`.
pub struct EvdevNaturalScrollConfig;

impl ConfigNaturalScroll for EvdevNaturalScrollConfig {
    fn has(&self, _device: &EvdevDevice) -> i32 {
        1
    }

    fn set_enabled(&self, device: &EvdevDevice, enabled: i32) -> LibinputConfigStatus {
        device.scroll.borrow_mut().natural_scrolling_enabled = enabled != 0;
        LibinputConfigStatus::Success
    }

    fn get_enabled(&self, device: &EvdevDevice) -> i32 {
        device.scroll.borrow().natural_scrolling_enabled as i32
    }

    fn get_default_enabled(&self, _device: &EvdevDevice) -> i32 {
        // Overridden in evdev-mt-touchpad.c for Apple touchpads.
        0
    }
}

pub fn evdev_init_natural_scroll(device: &EvdevDevice) {
    device.scroll.borrow_mut().natural_scrolling_enabled = false;
    device
        .base
        .config
        .natural_scroll
        .set(Some(Rc::new(EvdevNaturalScrollConfig)));
}

/// Fake MT devices have the ABS_MT_SLOT bit set because of the limited ABS_* range - they aren't
/// MT devices, they just have too many ABS_ axes
pub fn evdev_is_fake_mt_device(device: &EvdevDevice) -> bool {
    let evdev = device.evdev.borrow(); // leaf
    evdev.has_event_code(ev::EV_ABS, ev::ABS_MT_SLOT) && evdev.get_num_slots() == -1
}

pub fn evdev_read_switch_reliability_prop(device: &EvdevDevice) -> SwitchReliability {
    let q = libinput_device_get_quirks(device);
    let prop = q
        .as_ref()
        .and_then(|q| quirks_get_string(q, Quirk::AttrLidSwitchReliability));
    let r;
    match prop {
        None => r = SwitchReliability::Reliable,
        Some(prop) => match parse_switch_reliability_property(Some(&prop)) {
            None => {
                evdev_log_error!(
                    device,
                    "{}: switch reliability set to unknown value '{}'\n",
                    device.devname.get(),
                    prop
                );
                r = SwitchReliability::Reliable;
            }
            Some(v) => {
                r = v;
                if r == SwitchReliability::WriteOpen {
                    evdev_log_info!(device, "will write switch open events\n");
                }
            }
        },
    }
    r
}

fn evdev_device_dispatch_frame(libinput: &Libinput, device: &EvdevDevice, frame: &EvdevFrame) {
    let sp = device.base.self_.lock();
    if !sp.valid() {
        return;
    }
    // PORT: the plugin system takes the frame by value: pass a copy with the same capacity (upstream
    // PORT: passes the frame itself, which plugins may grow up to its max_size); the caller resets its own.
    libinput_plugin_system_notify_evdev_frame(&libinput.plugin_system, &sp, frame.clone());
}

/// `base.inject_evdev_frame` (`libinput_device_dispatch_frame`).
fn libinput_device_dispatch_frame(device: &EvdevDevice, frame: &mut EvdevFrame) {
    let libinput = evdev_libinput_context(device);
    evdev_device_dispatch_frame(&libinput, device, frame);
}

fn evdev_sync_device(libinput: &Libinput, device: &EvdevDevice) -> Result<(), ev::Errno> {
    let maxevents = 256;
    let mut frame = evdev_frame_new(maxevents);

    let mut rc;
    loop {
        rc = device.evdev.borrow_mut().next_event(ev::ReadFlag::SYNC);
        let Ok((_, e)) = rc else { break };

        // No ENOMEM check here because >maxevents really should never happen
        let _ = evdev_frame_append_input_event(&mut frame, &e);
        if !matches!(rc, Ok((ev::ReadStatus::Sync, _))) {
            break;
        }
    }

    evdev_device_dispatch_frame(libinput, device, &frame);

    match rc {
        Err(ev::Errno::AGAIN) | Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

fn evdev_note_time_delay(device: &EvdevDevice, e: &InputEvent) {
    let libinput = evdev_libinput_context(device);
    let eventtime = input_event_time(e);

    // if we have a current libinput_dispatch() snapshot, compare our event time with the one
    // from the snapshot. If we have more than 10ms delay, complain about it. This catches delays
    // in processing where there is no steady event flow and thus SYN_DROPPED may not get hit by
    // the kernel despite us being too slow.
    let dispatch_time = libinput.dispatch_time.get();
    if usec_is_zero(dispatch_time) || usec_cmp(eventtime, dispatch_time) > 0 {
        return;
    }

    let tdelta = usec_to_millis(usec_delta(dispatch_time, eventtime));
    if tdelta > 20 {
        evdev_log_bug_client_ratelimit!(
            device,
            &device.delay_warning_limit,
            "event processing lagging behind by {}ms, your system is too slow\n",
            tdelta
        );
    }
}

fn evdev_device_dispatch(device: &EvdevDevice) {
    let libinput = evdev_libinput_context(device);
    let mut once = false;
    let mut frame = evdev_frame_new(64);

    // If the compositor is repainting, this function is called only once per frame and we have
    // to process all the events available on the fd, otherwise there will be input lag.
    let mut rc: Result<ev::ReadStatus, ev::Errno>;
    loop {
        let r = device.evdev.borrow_mut().next_event(ev::ReadFlag::NORMAL);
        match r {
            Ok((ev::ReadStatus::Sync, mut e)) => {
                evdev_log_info_ratelimit!(
                    device,
                    &device.syn_drop_limit,
                    "SYN_DROPPED event - some input events have been lost.\n"
                );

                // send one more sync event so we handle all currently pending events before we
                // sync up to the current state
                e.code = ev::SYN_REPORT;

                if evdev_frame_append_input_event(&mut frame, &e) == Err(ev::Errno::NOMEM) {
                    evdev_log_bug_libinput!(device, "event frame overflow, discarding events.\n");
                }
                evdev_device_dispatch_frame(&libinput, device, &frame);
                let _ = evdev_frame_reset(&mut frame);

                rc = evdev_sync_device(&libinput, device).map(|_| ev::ReadStatus::Success);
            }
            Ok((ev::ReadStatus::Success, e)) => {
                if !once {
                    evdev_note_time_delay(device, &e);
                    once = true;
                }

                if evdev_frame_append_input_event(&mut frame, &e) == Err(ev::Errno::NOMEM) {
                    evdev_log_bug_libinput!(device, "event frame overflow, discarding events.\n");
                }
                if e.type_ == ev::EV_SYN && e.code == ev::SYN_REPORT {
                    evdev_device_dispatch_frame(&libinput, device, &frame);
                    let _ = evdev_frame_reset(&mut frame);
                }
                rc = Ok(ev::ReadStatus::Success);
            }
            Err(ev::Errno::NODEV) => {
                evdev_device_remove(device);
                return;
            }
            Err(e) => rc = Err(e),
        }
        if rc != Ok(ev::ReadStatus::Success) {
            break;
        }
    }

    // This should never happen, the kernel flushes only on SYN_REPORT
    if evdev_frame_get_count(&frame) > 1 {
        evdev_log_bug_kernel!(device, "event frame missing SYN_REPORT, forcing frame.\n");
        evdev_device_dispatch_frame(&libinput, device, &frame);
    }

    if rc != Err(ev::Errno::AGAIN) && rc != Err(ev::Errno::INTR) {
        if let Some(source) = device.source.take() {
            libinput_remove_source(&libinput, &source);
        }
    }
}

fn evdev_init_accel(device: &EvdevDevice, which: LibinputConfigAccelProfile) -> bool {
    let mut filter: Option<Box<dyn MotionFilter>> = None;

    if which == LibinputConfigAccelProfile::Custom {
        filter = Some(create_custom_accelerator_filter());
    } else if device.tags.get() & EVDEV_TAG_TRACKPOINT != 0 {
        if which == LibinputConfigAccelProfile::Flat {
            filter = Some(create_pointer_accelerator_filter_trackpoint_flat(
                device.trackpoint_multiplier.get(),
            ));
        } else {
            filter = Some(create_pointer_accelerator_filter_trackpoint(
                device.trackpoint_multiplier.get(),
                device.use_velocity_averaging.get(),
            ));
        }
    } else if which == LibinputConfigAccelProfile::Flat {
        filter = Some(create_pointer_accelerator_filter_flat(device.dpi.get()));
    } else if device.dpi.get() < DEFAULT_MOUSE_DPI {
        filter = Some(create_pointer_accelerator_filter_linear_low_dpi(
            device.dpi.get(),
            device.use_velocity_averaging.get(),
        ));
    }

    if filter.is_none() {
        filter = Some(create_pointer_accelerator_filter_linear(
            device.dpi.get(),
            device.use_velocity_averaging.get(),
        ));
    }

    let Some(filter) = filter else {
        return false;
    };

    evdev_device_init_pointer_acceleration(device, filter);

    true
}

/// The accel config of `evdev_device_init_pointer_acceleration`.
pub struct EvdevAccelConfig;

impl ConfigAccel for EvdevAccelConfig {
    fn available(&self, _device: &EvdevDevice) -> i32 {
        // this function is only called if we set up ptraccel, so we can reply with a resounding "Yes"
        1
    }

    fn set_speed(&self, device: &EvdevDevice, speed: f64) -> LibinputConfigStatus {
        evdev_accel_config_set_speed(device, speed)
    }

    fn get_speed(&self, device: &EvdevDevice) -> f64 {
        device
            .pointer
            .filter
            .borrow()
            .as_ref()
            .map_or(0.0, |f| filter_get_speed(&**f))
    }

    fn get_default_speed(&self, _device: &EvdevDevice) -> f64 {
        0.0
    }

    fn get_profiles(&self, device: &EvdevDevice) -> u32 {
        if device.pointer.filter.borrow().is_none() {
            return LibinputConfigAccelProfile::None as u32;
        }

        LibinputConfigAccelProfile::Adaptive as u32
            | LibinputConfigAccelProfile::Flat as u32
            | LibinputConfigAccelProfile::Custom as u32
    }

    fn set_profile(
        &self,
        device: &EvdevDevice,
        profile: LibinputConfigAccelProfile,
    ) -> LibinputConfigStatus {
        let Some(filter) = device.pointer.filter.take() else {
            return LibinputConfigStatus::Unsupported;
        };
        if filter_get_type(&*filter) == profile {
            device.pointer.filter.set(Some(filter));
            return LibinputConfigStatus::Success;
        }

        let speed = filter_get_speed(&*filter);

        if evdev_init_accel(device, profile) {
            evdev_accel_config_set_speed(device, speed);
            drop(filter); // filter_destroy
        } else {
            device.pointer.filter.set(Some(filter));
            return LibinputConfigStatus::Unsupported;
        }

        LibinputConfigStatus::Success
    }

    fn get_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        device
            .pointer
            .filter
            .borrow()
            .as_ref()
            .map_or(LibinputConfigAccelProfile::None, |f| filter_get_type(&**f))
    }

    fn get_default_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        if device.pointer.filter.borrow().is_none() {
            return LibinputConfigAccelProfile::None;
        }

        // No device has a flat profile as default
        LibinputConfigAccelProfile::Adaptive
    }

    fn set_accel_config(
        &self,
        device: &EvdevDevice,
        accel_config: &LibinputConfigAccel,
    ) -> LibinputConfigStatus {
        assert_eq!(self.get_profile(device), accel_config.profile);

        let mut filter = device.pointer.filter.borrow_mut(); // leaf
        let Some(filter) = filter.as_mut() else {
            return LibinputConfigStatus::Invalid;
        };
        if !filter_set_accel_config(&mut **filter, accel_config) {
            return LibinputConfigStatus::Invalid;
        }

        LibinputConfigStatus::Success
    }
}

fn evdev_accel_config_set_speed(device: &EvdevDevice, speed: f64) -> LibinputConfigStatus {
    let mut filter = device.pointer.filter.borrow_mut(); // leaf
    let Some(filter) = filter.as_mut() else {
        return LibinputConfigStatus::Invalid;
    };
    if !filter_set_speed(&mut **filter, speed) {
        return LibinputConfigStatus::Invalid;
    }
    LibinputConfigStatus::Success
}

pub fn evdev_device_init_pointer_acceleration(device: &EvdevDevice, filter: Box<dyn MotionFilter>) {
    device.pointer.filter.set(Some(filter));

    if device.base.config.accel.borrow().is_none() {
        device
            .base
            .config
            .accel
            .set(Some(Rc::new(EvdevAccelConfig)));

        let default_speed = 0.0; // evdev_accel_config_get_default_speed
        evdev_accel_config_set_speed(device, default_speed);
    }
}

fn evdev_read_wheel_click_prop(device: &EvdevDevice, prop: &str, angle: &mut f64) -> bool {
    *angle = DEFAULT_WHEEL_CLICK_ANGLE as f64;
    let Some(prop) = device.udev_device.property_value(prop) else {
        return false;
    };

    let val = parse_mouse_wheel_click_angle_property(Some(prop));
    if val != 0 {
        *angle = val as f64;
        return true;
    }

    evdev_log_error!(
        device,
        "mouse wheel click angle is present but invalid, using {} degrees instead\n",
        DEFAULT_WHEEL_CLICK_ANGLE
    );

    false
}

fn evdev_read_wheel_click_count_prop(device: &EvdevDevice, prop: &str, angle: &mut f64) -> bool {
    let Some(prop) = device.udev_device.property_value(prop) else {
        return false;
    };

    // PORT: upstream parses the count with the angle parser too; kept.
    let val = parse_mouse_wheel_click_angle_property(Some(prop));
    if val != 0 {
        *angle = 360.0 / val as f64;
        return true;
    }

    evdev_log_error!(
        device,
        "mouse wheel click count is present but invalid, using {} degrees for angle instead instead\n",
        DEFAULT_WHEEL_CLICK_ANGLE
    );
    *angle = DEFAULT_WHEEL_CLICK_ANGLE as f64;

    false
}

fn evdev_read_wheel_click_props(device: &EvdevDevice) -> WheelAngle {
    let mut angles = WheelAngle::default();
    let wheel_count = "MOUSE_WHEEL_CLICK_COUNT";
    let wheel_angle = "MOUSE_WHEEL_CLICK_ANGLE";
    let hwheel_count = "MOUSE_WHEEL_CLICK_COUNT_HORIZONTAL";
    let hwheel_angle = "MOUSE_WHEEL_CLICK_ANGLE_HORIZONTAL";

    // CLICK_COUNT overrides CLICK_ANGLE
    if evdev_read_wheel_click_count_prop(device, wheel_count, &mut angles.y)
        || evdev_read_wheel_click_prop(device, wheel_angle, &mut angles.y)
    {
        evdev_log_debug!(device, "wheel: vert click angle: {:.2}\n", angles.y);
    }
    if evdev_read_wheel_click_count_prop(device, hwheel_count, &mut angles.x)
        || evdev_read_wheel_click_prop(device, hwheel_angle, &mut angles.x)
    {
        evdev_log_debug!(device, "wheel: horizontal click angle: {:.2}\n", angles.x);
    } else {
        angles.x = angles.y;
    }

    angles
}

fn evdev_get_trackpoint_multiplier(device: &EvdevDevice) -> f64 {
    let mut multiplier = 1.0;

    if device.tags.get() & EVDEV_TAG_TRACKPOINT == 0 {
        return 1.0;
    }

    if let Some(q) = libinput_device_get_quirks(device) {
        if let Some(m) = quirks_get_double(&q, Quirk::AttrTrackpointMultiplier) {
            multiplier = m;
        }
    }

    if multiplier <= 0.0 {
        evdev_log_bug_libinput!(
            device,
            "trackpoint multiplier {:.2} is invalid\n",
            multiplier
        );
        multiplier = 1.0;
    }

    if multiplier != 1.0 {
        evdev_log_info!(device, "trackpoint multiplier is {:.2}\n", multiplier);
    }

    multiplier
}

fn evdev_need_velocity_averaging(device: &EvdevDevice) -> bool {
    let mut use_velocity_averaging = false; // default off unless we have quirk
    if let Some(q) = libinput_device_get_quirks(device) {
        if let Some(v) = quirks_get_bool(&q, Quirk::AttrUseVelocityAveraging) {
            use_velocity_averaging = v;
        }
    }

    if use_velocity_averaging {
        evdev_log_info!(device, "velocity averaging is turned on\n");
    }

    use_velocity_averaging
}

fn evdev_read_dpi_prop(device: &EvdevDevice) -> i32 {
    let mut dpi = DEFAULT_MOUSE_DPI;

    if device.tags.get() & EVDEV_TAG_TRACKPOINT != 0 {
        return DEFAULT_MOUSE_DPI;
    }

    if let Some(mouse_dpi) = device.udev_device.property_value("MOUSE_DPI") {
        dpi = parse_mouse_dpi_property(Some(mouse_dpi));
        if dpi == 0 {
            evdev_log_error!(
                device,
                "mouse DPI property is present but invalid, using {} DPI instead\n",
                DEFAULT_MOUSE_DPI
            );
            dpi = DEFAULT_MOUSE_DPI;
        }
        evdev_log_info!(device, "device set to {} DPI\n", dpi);
    }

    dpi
}

fn evdev_read_model_flags(device: &EvdevDevice) -> u32 {
    let model_map: [(Quirk, u32); 7] = [
        (Quirk::ModelWacomTouchpad, EVDEV_MODEL_WACOM_TOUCHPAD),
        (
            Quirk::ModelSynapticsSerialTouchpad,
            EVDEV_MODEL_SYNAPTICS_SERIAL_TOUCHPAD,
        ),
        (
            Quirk::ModelAlpsSerialTouchpad,
            EVDEV_MODEL_ALPS_SERIAL_TOUCHPAD,
        ),
        (
            Quirk::ModelLenovoT450Touchpad,
            EVDEV_MODEL_LENOVO_T450_TOUCHPAD,
        ),
        (Quirk::ModelTrackball, EVDEV_MODEL_TRACKBALL),
        (
            Quirk::ModelAppleTouchpadOnebutton,
            EVDEV_MODEL_APPLE_TOUCHPAD_ONEBUTTON,
        ),
        (
            Quirk::ModelLenovoScrollpoint,
            EVDEV_MODEL_LENOVO_SCROLLPOINT,
        ),
    ];
    let mut model_flags = 0;
    let mut all_model_flags = 0;

    if let Some(q) = libinput_device_get_quirks(device) {
        for (quirk, model) in model_map {
            // Check for flag re-use
            assert_eq!(all_model_flags & model, 0);
            all_model_flags |= model;

            if let Some(is_set) = quirks_get_bool(&q, quirk) {
                if is_set {
                    evdev_log_debug!(
                        device,
                        "tagged as {}\n",
                        quirk_get_name(quirk).unwrap_or("?")
                    );
                    model_flags |= model;
                } else {
                    evdev_log_debug!(
                        device,
                        "untagged as {}\n",
                        quirk_get_name(quirk).unwrap_or("?")
                    );
                    model_flags &= !model;
                }
            }
        }
    }

    if parse_udev_flag(device, &device.udev_device, "ID_INPUT_TRACKBALL") {
        evdev_log_debug!(device, "tagged as trackball\n");
        model_flags |= EVDEV_MODEL_TRACKBALL;
    }

    // Device is 6 years old at the time of writing this and this was one of the few udev
    // properties that wasn't reserved for private usage, so we need to keep this for backwards
    // compat.
    if parse_udev_flag(
        device,
        &device.udev_device,
        "LIBINPUT_MODEL_LENOVO_X220_TOUCHPAD_FW81",
    ) {
        evdev_log_debug!(device, "tagged as trackball\n");
        model_flags |= EVDEV_MODEL_LENOVO_X220_TOUCHPAD_FW81;
    }

    if parse_udev_flag(device, &device.udev_device, "LIBINPUT_TEST_DEVICE") {
        evdev_log_debug!(device, "is a test device\n");
        model_flags |= EVDEV_MODEL_TEST_DEVICE;
    }

    model_flags
}

fn evdev_read_attr_res_prop(device: &EvdevDevice) -> Option<(usize, usize)> {
    let q = libinput_device_get_quirks(device)?;
    quirks_get_dimensions(&q, Quirk::AttrResolutionHint).map(|dim| (dim.x, dim.y))
}

fn evdev_read_attr_size_prop(device: &EvdevDevice) -> Option<(usize, usize)> {
    let q = libinput_device_get_quirks(device)?;
    quirks_get_dimensions(&q, Quirk::AttrSizeHint).map(|dim| (dim.x, dim.y))
}

/// Return 1 if the device is set to the fake resolution or 0 otherwise
fn evdev_fix_abs_resolution(device: &EvdevDevice, xcode: u16, ycode: u16) -> i32 {
    let mut xres = EVDEV_FAKE_RESOLUTION as usize;
    let mut yres = EVDEV_FAKE_RESOLUTION as usize;

    if !(xcode == ev::ABS_X && ycode == ev::ABS_Y)
        && !(xcode == ev::ABS_MT_POSITION_X && ycode == ev::ABS_MT_POSITION_Y)
    {
        evdev_log_bug_libinput!(device, "invalid x/y code combination {}/{}\n", xcode, ycode);
        return 0;
    }

    let absx = abs_info(device, xcode).unwrap_or_default();
    let absy = abs_info(device, ycode).unwrap_or_default();

    if absx.resolution != 0 || absy.resolution != 0 {
        return 0;
    }

    // Note: we *do not* override resolutions if provided by the kernel. If a device needs this,
    // add it to 60-evdev.hwdb. The libinput property is only for general size hints where we can
    // make educated guesses but don't know better.
    if let Some((x, y)) = evdev_read_attr_res_prop(device) {
        xres = x;
        yres = y;
    } else if let Some((widthmm, heightmm)) = evdev_read_attr_size_prop(device) {
        xres = (absinfo_range(&absx) / widthmm as f64) as usize;
        yres = (absinfo_range(&absy) / heightmm as f64) as usize;
    }

    {
        let mut evdev = device.evdev.borrow_mut(); // leaf
        evdev.set_abs_resolution(xcode, xres as i32);
        evdev.set_abs_resolution(ycode, yres as i32);
    }

    (xres == EVDEV_FAKE_RESOLUTION as usize) as i32
}

fn evdev_device_get_udev_tags(device: &EvdevDevice, udev_device: &hypertk_uevent::Device) -> u32 {
    let mut tags = EVDEV_UDEV_TAG_NONE;
    let mut udev_device = Some(udev_device.clone());

    let mut i = 0;
    while i < 2 {
        let Some(d) = udev_device else { break };
        for (name, tag) in EVDEV_UDEV_TAG_MATCHES {
            if parse_udev_flag(device, &d, name) {
                tags |= tag;
            }
        }
        udev_device = d.parent();
        i += 1;
    }

    tags
}

fn evdev_fix_android_mt(device: &EvdevDevice) {
    if has_code(device, ev::EV_ABS, ev::ABS_X) || has_code(device, ev::EV_ABS, ev::ABS_Y) {
        return;
    }

    if !has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_X)
        || !has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_Y)
        || evdev_is_fake_mt_device(device)
    {
        return;
    }

    let mtx = abs_info(device, ev::ABS_MT_POSITION_X).unwrap_or_default();
    let mty = abs_info(device, ev::ABS_MT_POSITION_Y).unwrap_or_default();
    let mut evdev = device.evdev.borrow_mut(); // leaf
    let _ = evdev.enable_event_code(ev::EV_ABS, ev::ABS_X, Some(ev::CodeData::Abs(mtx)));
    let _ = evdev.enable_event_code(ev::EV_ABS, ev::ABS_Y, Some(ev::CodeData::Abs(mty)));
}

fn evdev_check_min_max(device: &EvdevDevice, code: u16) -> bool {
    if !has_code(device, ev::EV_ABS, code) {
        return true;
    }

    let absinfo = abs_info(device, code).unwrap_or_default();
    let name = ev::event_code_get_name(ev::EV_ABS, code).unwrap_or("?");

    if (absinfo.maximum as i64 - absinfo.minimum as i64) as u64 > (i32::MAX / 2) as u64 {
        evdev_log_bug_kernel!(
            device,
            "kernel axis range [{}, {}] on {} too extreme\n",
            absinfo.minimum,
            absinfo.maximum,
            name
        );
        return false;
    }

    if absinfo.minimum == absinfo.maximum {
        // Some devices have a sort-of legitimate min/max of 0 for ABS_MISC and above (e.g. Roccat
        // Kone XTD). Don't ignore them, simply disable the axes so we won't get events, we don't
        // know what to do with them anyway.
        if absinfo.minimum == 0 && (ev::ABS_MISC..ev::ABS_MT_SLOT).contains(&code) {
            evdev_log_info!(
                device,
                "disabling EV_ABS {:#x} on device (min == max == 0)\n",
                code
            );
            let _ = device
                .evdev
                .borrow_mut()
                .disable_event_code(ev::EV_ABS, code);
        } else {
            evdev_log_bug_kernel!(device, "device has min == max on {}\n", name);
            return false;
        }
    } else if absinfo.minimum > absinfo.maximum {
        evdev_log_bug_kernel!(device, "device has min > max on {}\n", name);
        return false;
    }

    if absinfo.resolution < 0 {
        evdev_log_bug_kernel!(device, "kernel resolution is negative on {}\n", name);
        return false;
    }

    true
}

fn evdev_reject_device(device: &EvdevDevice) -> bool {
    if has_code(device, ev::EV_ABS, ev::ABS_X) ^ has_code(device, ev::EV_ABS, ev::ABS_Y) {
        return true;
    }

    if has_code(device, ev::EV_REL, ev::REL_X) ^ has_code(device, ev::EV_REL, ev::REL_Y) {
        return true;
    }

    if !evdev_is_fake_mt_device(device)
        && (has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_X)
            ^ has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_Y))
    {
        return true;
    }

    if has_code(device, ev::EV_ABS, ev::ABS_X) {
        let absx = abs_info(device, ev::ABS_X).unwrap_or_default();
        let absy = abs_info(device, ev::ABS_Y).unwrap_or_default();
        if (absx.resolution == 0 && absy.resolution != 0)
            || (absx.resolution != 0 && absy.resolution == 0)
        {
            evdev_log_bug_kernel!(device, "kernel has only x or y resolution, not both.\n");
            return true;
        }
    }

    if !evdev_is_fake_mt_device(device) && has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_X) {
        let absx = abs_info(device, ev::ABS_MT_POSITION_X).unwrap_or_default();
        let absy = abs_info(device, ev::ABS_MT_POSITION_Y).unwrap_or_default();
        if (absx.resolution == 0 && absy.resolution != 0)
            || (absx.resolution != 0 && absy.resolution == 0)
        {
            evdev_log_bug_kernel!(device, "kernel has only x or y MT resolution, not both.\n");
            return true;
        }
    }

    for code in 0..ev::ABS_CNT {
        match code {
            ev::ABS_MISC | ev::ABS_MT_SLOT | ev::ABS_MT_TOOL_TYPE => {}
            _ => {
                if !evdev_check_min_max(device, code) {
                    return true;
                }
            }
        }
    }

    false
}

fn evdev_set_absinfo_xy(device: &EvdevDevice, xcode: u16, ycode: u16) {
    let x = abs_info(device, xcode).unwrap_or_default();
    let y = abs_info(device, ycode).unwrap_or_default();
    let mut abs = device.abs.borrow_mut(); // leaf
    abs.absinfo_x = x;
    abs.absinfo_y = y;
    abs.has_absinfo = true;
    abs.dimensions.x = (absinfo_range(&x) as i32).abs();
    abs.dimensions.y = (absinfo_range(&y) as i32).abs();
}

fn evdev_extract_abs_axes(device: &EvdevDevice, udev_tags: u32) {
    if !has_code(device, ev::EV_ABS, ev::ABS_X) || !has_code(device, ev::EV_ABS, ev::ABS_Y) {
        return;
    }

    if evdev_fix_abs_resolution(device, ev::ABS_X, ev::ABS_Y) != 0 {
        device.abs.borrow_mut().is_fake_resolution = true;
    }

    if udev_tags & (EVDEV_UDEV_TAG_TOUCHPAD | EVDEV_UDEV_TAG_TOUCHSCREEN) != 0 {
        let fuzz = evdev_read_fuzz_prop(device, ev::ABS_X as u32);
        device.evdev.borrow_mut().set_abs_fuzz(ev::ABS_X, fuzz);
        let fuzz = evdev_read_fuzz_prop(device, ev::ABS_Y as u32);
        device.evdev.borrow_mut().set_abs_fuzz(ev::ABS_Y, fuzz);
    }

    evdev_set_absinfo_xy(device, ev::ABS_X, ev::ABS_Y);

    if evdev_is_fake_mt_device(device)
        || !has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_X)
        || !has_code(device, ev::EV_ABS, ev::ABS_MT_POSITION_Y)
    {
        return;
    }

    if evdev_fix_abs_resolution(device, ev::ABS_MT_POSITION_X, ev::ABS_MT_POSITION_Y) != 0 {
        device.abs.borrow_mut().is_fake_resolution = true;
    }

    let fuzz = evdev_read_fuzz_prop(device, ev::ABS_MT_POSITION_X as u32);
    if fuzz != 0 {
        device
            .evdev
            .borrow_mut()
            .set_abs_fuzz(ev::ABS_MT_POSITION_X, fuzz);
    }
    let fuzz = evdev_read_fuzz_prop(device, ev::ABS_MT_POSITION_Y as u32);
    if fuzz != 0 {
        device
            .evdev
            .borrow_mut()
            .set_abs_fuzz(ev::ABS_MT_POSITION_Y, fuzz);
    }

    evdev_set_absinfo_xy(device, ev::ABS_MT_POSITION_X, ev::ABS_MT_POSITION_Y);
    device.is_mt.set(true);
}

fn evdev_disable_accelerometer_axes(device: &EvdevDevice) {
    let mut evdev = device.evdev.borrow_mut(); // leaf
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::ABS_X);
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::ABS_Y);
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::ABS_Z);

    // PORT: upstream disables EV_ABS codes with the REL_* values (0, 1, 2); kept.
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::REL_X);
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::REL_Y);
    let _ = evdev.disable_event_code(ev::EV_ABS, ev::REL_Z);
}

fn evdev_device_is_joystick_or_gamepad(device: &EvdevDevice) -> bool {
    // The EVDEV_UDEV_TAG_JOYSTICK is set when a joystick or gamepad button is found. However, it
    // can not be used to identify joysticks or gamepads because there are keyboards that also
    // have it. Even worse, many joysticks also map KEY_* and thus are tagged as keyboards.
    //
    // In order to be able to detect joysticks and gamepads and differentiate them from
    // keyboards, apply the following rules:
    //
    //  1. The device is tagged as joystick but not as tablet
    //  2. The device doesn't have 4 well-known keyboard keys
    //  3. It has at least 2 joystick buttons
    //  4. It doesn't have 10 keyboard keys
    let udev_tags = evdev_device_get_udev_tags(device, &device.udev_device);
    let has_joystick_tags = (udev_tags & EVDEV_UDEV_TAG_JOYSTICK != 0)
        && (udev_tags & EVDEV_UDEV_TAG_TABLET == 0)
        && (udev_tags & EVDEV_UDEV_TAG_TABLET_PAD == 0);

    if !has_joystick_tags {
        return false;
    }

    let num_well_known_keys = WELL_KNOWN_KEYBOARD_KEYS
        .iter()
        .filter(|&&code| has_code(device, ev::EV_KEY, code))
        .count();

    if num_well_known_keys >= 4 {
        // should not have 4 well-known keys
        return false;
    }

    let mut num_joystick_btns = (ev::BTN_JOYSTICK..ev::BTN_DIGI)
        .filter(|&c| has_code(device, ev::EV_KEY, c))
        .count();
    num_joystick_btns += (ev::BTN_TRIGGER_HAPPY..=ev::BTN_TRIGGER_HAPPY40)
        .filter(|&c| has_code(device, ev::EV_KEY, c))
        .count();

    if num_joystick_btns < 2 {
        // require at least 2 joystick buttons
        return false;
    }

    let mut num_keys = (ev::KEY_ESC..=ev::KEY_MICMUTE)
        .filter(|&c| has_code(device, ev::EV_KEY, c))
        .count();
    num_keys += (ev::KEY_OK..=ev::KEY_LIGHTS_TOGGLE)
        .filter(|&c| has_code(device, ev::EV_KEY, c))
        .count();
    num_keys += (ev::KEY_ALS_TOGGLE..ev::BTN_TRIGGER_HAPPY)
        .filter(|&c| has_code(device, ev::EV_KEY, c))
        .count();

    if num_keys >= 10 {
        // should not have 10 keyboard keys
        return false;
    }

    true
}

fn evdev_configure_device(device: &EvdevDevice, mut udev_tags: u32) -> Sp<dyn EvdevDispatch> {
    // Ignore pure accelerometers, but accept devices that are accelerometers with other axes
    if udev_tags == (EVDEV_UDEV_TAG_INPUT | EVDEV_UDEV_TAG_ACCELEROMETER) {
        evdev_log_info!(device, "device is an accelerometer, ignoring\n");
        return Sp::null();
    }

    if udev_tags & EVDEV_UDEV_TAG_ACCELEROMETER != 0 {
        evdev_disable_accelerometer_axes(device);
    }

    if evdev_device_is_joystick_or_gamepad(device) {
        evdev_log_info!(device, "device is a joystick or a gamepad, ignoring\n");
        return Sp::null();
    }

    if evdev_reject_device(device) {
        evdev_log_info!(device, "was rejected\n");
        return Sp::null();
    }

    if !evdev_is_fake_mt_device(device) {
        evdev_fix_android_mt(device);
    }

    if has_code(device, ev::EV_ABS, ev::ABS_X) {
        evdev_extract_abs_axes(device, udev_tags);

        if evdev_is_fake_mt_device(device) {
            udev_tags &= !EVDEV_UDEV_TAG_TOUCHSCREEN;
        }
    }

    if evdev_device_has_model_quirk(device, Quirk::ModelDellCanvasTotem) {
        let dispatch = crate::evdev_totem::evdev_totem_create(device);
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_TABLET);
        evdev_log_info!(device, "device is a totem\n");
        return dispatch;
    }

    // libwacom assigns touchpad (or touchscreen) _and_ tablet to the tablet touch bits, so make
    // sure we don't initialize the tablet interface for the touch device
    let tablet_tags = EVDEV_UDEV_TAG_TABLET | EVDEV_UDEV_TAG_TOUCHPAD | EVDEV_UDEV_TAG_TOUCHSCREEN;

    // libwacom assigns tablet _and_ tablet_pad to the pad devices
    if udev_tags & EVDEV_UDEV_TAG_TABLET_PAD != 0 {
        let dispatch = crate::evdev_tablet_pad::evdev_tablet_pad_create(device);
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_TABLET_PAD);
        evdev_log_info!(device, "device is a tablet pad\n");
        return dispatch;
    }

    if (udev_tags & tablet_tags) == EVDEV_UDEV_TAG_TABLET {
        let dispatch = crate::evdev_tablet::evdev_tablet_create(device);
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_TABLET);
        evdev_log_info!(device, "device is a tablet\n");
        return dispatch;
    }

    if udev_tags & EVDEV_UDEV_TAG_TOUCHPAD != 0 {
        if udev_tags & EVDEV_UDEV_TAG_TABLET != 0 {
            evdev_tag_tablet_touchpad(device);
        }
        // whether velocity should be averaged, false by default
        device
            .use_velocity_averaging
            .set(evdev_need_velocity_averaging(device));
        let dispatch = crate::evdev_mt_touchpad::evdev_mt_touchpad_create(device);
        evdev_log_info!(device, "device is a touchpad\n");
        return dispatch;
    }

    if udev_tags & EVDEV_UDEV_TAG_MOUSE != 0 || udev_tags & EVDEV_UDEV_TAG_POINTINGSTICK != 0 {
        evdev_tag_external_mouse(device, &device.udev_device);
        evdev_tag_trackpoint(device, &device.udev_device);
        if device.tags.get() & EVDEV_TAG_TRACKPOINT != 0 {
            device
                .trackpoint_multiplier
                .set(evdev_get_trackpoint_multiplier(device));
        } else {
            device.dpi.set(evdev_read_dpi_prop(device));
        }
        // whether velocity should be averaged, false by default
        device
            .use_velocity_averaging
            .set(evdev_need_velocity_averaging(device));

        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_POINTER);

        evdev_log_info!(device, "device is a pointer\n");

        // want left-handed config option
        device.left_handed.borrow_mut().want_enabled = true;
        // want natural-scroll config option
        device.scroll.borrow_mut().natural_scrolling_enabled = true;
        // want button scrolling config option
        if has_code(device, ev::EV_REL, ev::REL_X) || has_code(device, ev::EV_REL, ev::REL_Y) {
            device.scroll.borrow_mut().want_button = evdev_usage_from_code(ev::EV_KEY as u32, 1);
        }
    }

    if udev_tags & EVDEV_UDEV_TAG_KEYBOARD != 0 {
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_KEYBOARD);
        evdev_log_info!(device, "device is a keyboard\n");

        // want natural-scroll config option
        if has_code(device, ev::EV_REL, ev::REL_WHEEL)
            || has_code(device, ev::EV_REL, ev::REL_HWHEEL)
        {
            device.scroll.borrow_mut().natural_scrolling_enabled = true;
            device
                .seat_caps
                .set(device.seat_caps.get() | EVDEV_DEVICE_POINTER);
        }

        evdev_tag_keyboard(device, &device.udev_device);
    }

    if udev_tags & EVDEV_UDEV_TAG_TOUCHSCREEN != 0 {
        device
            .seat_caps
            .set(device.seat_caps.get() | EVDEV_DEVICE_TOUCH);
        evdev_log_info!(device, "device is a touch device\n");
    }

    if udev_tags & EVDEV_UDEV_TAG_SWITCH != 0 {
        if has_code(device, ev::EV_SW, ev::SW_LID) {
            device
                .seat_caps
                .set(device.seat_caps.get() | EVDEV_DEVICE_SWITCH);
            device.tags.set(device.tags.get() | EVDEV_TAG_LID_SWITCH);
        }

        if has_code(device, ev::EV_SW, ev::SW_TABLET_MODE) {
            if evdev_device_has_model_quirk(device, Quirk::ModelTabletModeSwitchUnreliable) {
                evdev_log_info!(
                    device,
                    "device is an unreliable tablet mode switch, filtering events.\n"
                );
                let _ = device
                    .evdev
                    .borrow_mut()
                    .disable_event_code(ev::EV_SW, ev::SW_TABLET_MODE);
            } else {
                device
                    .tags
                    .set(device.tags.get() | EVDEV_TAG_TABLET_MODE_SWITCH);
                device
                    .seat_caps
                    .set(device.seat_caps.get() | EVDEV_DEVICE_SWITCH);
            }
        }

        if has_code(device, ev::EV_SW, ev::SW_KEYPAD_SLIDE) {
            device
                .seat_caps
                .set(device.seat_caps.get() | EVDEV_DEVICE_SWITCH);
            device
                .tags
                .set(device.tags.get() | EVDEV_TAG_KEYPAD_SLIDE_SWITCH);
        }

        if device.seat_caps.get() & EVDEV_DEVICE_SWITCH != 0 {
            evdev_log_info!(device, "device is a switch device\n");
        }
    }

    if device.seat_caps.get() & EVDEV_DEVICE_POINTER != 0
        && has_code(device, ev::EV_REL, ev::REL_X)
        && has_code(device, ev::EV_REL, ev::REL_Y)
        && !evdev_init_accel(device, LibinputConfigAccelProfile::Adaptive)
    {
        evdev_log_error!(device, "failed to initialize pointer acceleration\n");
        return Sp::null();
    }

    if evdev_device_has_model_quirk(device, Quirk::ModelInvertHorizontalScrolling) {
        device.scroll.borrow_mut().invert_horizontal_scrolling = true;
    }

    crate::evdev_fallback::fallback_dispatch_create(device)
}

fn evdev_notify_added_device(device: &EvdevDevice) {
    let seat = device.base.seat.get();
    for d in seat.devices_list.snapshot() {
        if std::ptr::eq(&*d, device) {
            continue;
        }

        let d_dispatch = d.dispatch.get();
        let dispatch = device.dispatch.get();

        // Notify existing device d about addition of device
        d_dispatch.device_added(&d, device);

        // Notify new device about existing device d
        dispatch.device_added(device, &d);

        // Notify new device if existing device d is suspended
        if d.is_suspended.get() {
            dispatch.device_suspended(device, &d);
        }
    }

    notify_added_device(device);

    let dispatch = device.dispatch.get();
    dispatch.post_added(device);
}

fn evdev_device_have_same_syspath(udev_device: &hypertk_uevent::Device, fd: RawFd) -> bool {
    // SAFETY-free: the fd stays open for the duration of this call.
    let fd = unsafe_borrow_fd(fd);
    let Ok(st) = rustix::fs::fstat(fd) else {
        return false;
    };

    // PORT: a socket is the test harness's simulated evdev node (hypertk-evdev SimDevice), which
    // PORT: has no device number; real evdev nodes are character devices and are checked as upstream.
    if rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Socket {
        return true;
    }

    let Ok(udev_device_new) =
        hypertk_uevent::Device::new_from_devnum(udev_device.udev(), 'c', st.st_rdev)
    else {
        return false;
    };

    udev_device_new.syspath() == udev_device.syspath()
}

/// Borrows a raw fd owned by the caller for the duration of a call.
fn unsafe_borrow_fd<'a>(fd: RawFd) -> BorrowedFd<'a> {
    // SAFETY: every caller passes an fd it keeps open across the borrow (the device fd from
    // open_restricted, closed only through close_restricted after the last use).
    unsafe { BorrowedFd::borrow_raw(fd) }
}

fn evdev_set_device_group(device: &EvdevDevice, udev_device: &hypertk_uevent::Device) -> bool {
    let libinput = evdev_libinput_context(device);
    let mut group = Sp::null();

    let udev_group = udev_device.property_value("LIBINPUT_DEVICE_GROUP");
    if let Some(g) = udev_group {
        group = libinput_device_group_find_group(&libinput, Some(g));
    }

    if !group.valid() {
        group = libinput_device_group_create(&libinput, udev_group);
        if !group.valid() {
            return false;
        }
        libinput_device_set_device_group(device, &group);
    } else {
        libinput_device_set_device_group(device, &group);
    }

    true
}

fn evdev_drain_fd(fd: RawFd) {
    let fd = unsafe_borrow_fd(fd);
    // PORT: simulated (socket) nodes keep their events in hypertk-evdev; reading the socket would
    // PORT: desynchronize it, so hypertk-evdev drains the client's buffer instead.
    if ev::simulated::drain_fd(fd) {
        return;
    }
    if let Ok(st) = rustix::fs::fstat(fd) {
        if rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Socket {
            return;
        }
    }

    let sz = 24 * std::mem::size_of::<[u64; 3]>();
    let mut buf = vec![0u8; sz];
    while matches!(rustix::io::read(fd, &mut buf), Ok(n) if n == sz) {
        // discard all pending events
    }
}

fn evdev_pre_configure_model_quirks(device: &EvdevDevice) {
    // Touchpad claims to have 4 slots but only ever sends 2
    // https://bugs.freedesktop.org/show_bug.cgi?id=98100
    if evdev_device_has_model_quirk(device, Quirk::ModelHpZbookStudioG3) {
        device
            .evdev
            .borrow_mut()
            .set_abs_maximum(ev::ABS_MT_SLOT, 1);
    }

    // Generally we don't care about MSC_TIMESTAMP and it can cause unnecessary wakeups but on
    // some devices we need to watch it for pointer jumps
    let q = libinput_device_get_quirks(device);
    let msc = q
        .as_ref()
        .and_then(|q| quirks_get_string(q, Quirk::AttrMscTimestamp));
    if msc.as_deref() != Some("watch") {
        let _ = device
            .evdev
            .borrow_mut()
            .disable_event_code(ev::EV_MSC, ev::MSC_TIMESTAMP);
    }

    if let Some(t) = q
        .as_ref()
        .and_then(|q| quirks_get_tuples(q, Quirk::AttrEventCode))
    {
        for tuple in &t.tuples[..t.ntuples] {
            let absinfo = InputAbsinfo {
                minimum: 0,
                maximum: 1,
                ..Default::default()
            };

            let type_ = tuple.first as u16;
            let code = tuple.second as u16;
            let enable = tuple.third != 0;

            {
                let mut evdev = device.evdev.borrow_mut(); // leaf
                if code == EVENT_CODE_UNDEFINED {
                    if enable {
                        let _ = evdev.enable_event_type(type_);
                    } else {
                        let _ = evdev.disable_event_type(type_);
                    }
                } else if enable {
                    let data = if type_ == ev::EV_ABS {
                        Some(ev::CodeData::Abs(absinfo))
                    } else {
                        None
                    };
                    let _ = evdev.enable_event_code(type_, code, data);
                } else {
                    let _ = evdev.disable_event_code(type_, code);
                }
            }
            evdev_log_debug!(
                device,
                "quirks: {} {} {} ({:#x} {:#x})\n",
                if enable { "enabling" } else { "disabling" },
                ev::event_type_get_name(type_).unwrap_or("(null)"),
                ev::event_code_get_name(type_, code).unwrap_or("(null)"),
                type_,
                code
            );
        }
    }

    if let Some(t) = q
        .as_ref()
        .and_then(|q| quirks_get_tuples(q, Quirk::AttrInputProp))
    {
        for tuple in &t.tuples[..t.ntuples] {
            let p = tuple.first as u16;
            let enable = tuple.second != 0;

            if enable {
                let _ = device.evdev.borrow_mut().enable_property(p);
            } else {
                let _ = device.evdev.borrow_mut().disable_property(p);
            }
            evdev_log_debug!(
                device,
                "quirks: {} {} ({:#x})\n",
                if enable { "enabling" } else { "disabling" },
                ev::property_get_name(p).unwrap_or("(null)"),
                p
            );
        }
    }

    let is_virtual = match q
        .as_ref()
        .and_then(|q| quirks_get_bool(q, Quirk::AttrIsVirtual))
    {
        Some(v) => v,
        None => {
            std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_none()
                && crate::util_udev::udev_device_is_virtual(&device.udev_device)
        }
    };
    if is_virtual {
        device.tags.set(device.tags.get() | EVDEV_TAG_VIRTUAL);
    }
}

fn udev_device_should_be_ignored(udev_device: &hypertk_uevent::Device) -> bool {
    let value = udev_device.property_value("LIBINPUT_IGNORE_DEVICE");
    value.is_some_and(|v| v != "0")
}

fn new_device(
    udev_device: &hypertk_uevent::Device,
    sysname: String,
    evdev: ev::Evdev,
    fd: RawFd,
) -> Sp<EvdevDevice> {
    make_shared_cyclic(|_this: &Wp<EvdevDevice>| EvdevDevice {
        base: LibinputDevice::default(),
        source: Mut::new(None),
        dispatch: Mut::new(Sp::null()),
        evdev: Mut::new(evdev),
        udev_device: udev_device.clone(),
        output_name: Mut::new(None),
        devname: Mut::new(String::new()),
        log_prefix_name: Mut::new(String::new()),
        sysname,
        was_removed: Mut::new(false),
        fd: Mut::new(fd),
        seat_caps: Mut::new(EVDEV_DEVICE_NO_CAPABILITIES),
        tags: Mut::new(EVDEV_TAG_NONE),
        is_mt: Mut::new(false),
        is_suspended: Mut::new(false),
        dpi: Mut::new(DEFAULT_MOUSE_DPI),
        trackpoint_multiplier: Mut::new(0.0),
        use_velocity_averaging: Mut::new(false),
        syn_drop_limit: Mut::new(Ratelimit::default()),
        delay_warning_limit: Mut::new(Ratelimit::default()),
        nonpointer_rel_limit: Mut::new(Ratelimit::default()),
        model_flags: Mut::new(0),
        abs: Mut::new(EvdevDeviceAbs::default()),
        scroll: Mut::new(EvdevDeviceScroll::default()),
        pointer: EvdevDevicePointer::default(),
        key_count: Mut::new([0; KEY_CNT]),
        left_handed: Mut::new(EvdevDeviceLeftHanded::default()),
        middlebutton: Mut::new(EvdevDeviceMiddlebutton::default()),
    })
}

pub fn evdev_device_create(
    seat: &Sp<LibinputSeat>,
    udev_device: &hypertk_uevent::Device,
) -> EvdevDeviceCreate {
    let libinput = seat.libinput.pin();
    let sysname = str_sanitize(udev_device.sysname());

    let Some(devnode) = udev_device.devnode().map(str::to_owned) else {
        log_info!(libinput, "{}: no device node associated\n", sysname);
        return EvdevDeviceCreate::Failed;
    };

    if udev_device_should_be_ignored(udev_device) {
        log_debug!(libinput, "{}: device is ignored\n", sysname);
        return EvdevDeviceCreate::Failed;
    }

    // Use non-blocking mode so that we can loop on read on evdev_device_data() until all events
    // on the fd are read.
    let flags =
        (rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC)
            .bits() as i32;
    let fd = open_restricted(&libinput, &devnode, flags);
    if fd < 0 {
        log_info!(
            libinput,
            "{}: opening input device '{}' failed ({}).\n",
            sysname,
            devnode,
            rustix::io::Errno::from_raw_os_error(-fd)
        );
        return EvdevDeviceCreate::Failed;
    }

    if !evdev_device_have_same_syspath(udev_device, fd) {
        close_restricted(&libinput, fd);
        return EvdevDeviceCreate::Failed;
    }

    evdev_drain_fd(fd);

    // PORT: libevdev_new_from_fd runs before the device is allocated (the struct owns the Evdev);
    // PORT: a failure here returns EVDEV_UNHANDLED_DEVICE like upstream's err path with a device.
    // SAFETY: the fd from open_restricted stays open until close_restricted, which runs after the last
    // use of the Evdev or after change_fd replaced it (as libevdev requires of the fd it is given).
    let evdev = match unsafe { ev::Evdev::new_from_fd(fd) } {
        Ok(e) => e,
        Err(_) => {
            close_restricted(&libinput, fd);
            return EvdevDeviceCreate::Unhandled;
        }
    };

    let device = new_device(udev_device, sysname, evdev, fd);
    device.base.self_.set(device.downgrade());

    libinput_device_init(&device.base, seat);

    let _ = device.evdev.borrow_mut().set_clock_id(ev::CLOCK_MONOTONIC);
    {
        let weak = libinput.self_.get();
        device.evdev.borrow_mut().set_device_log_function(
            Some(Box::new(move |_evdev, priority, msg| {
                // libevdev_log_func
                let Some(libinput) = weak.try_pin() else {
                    return;
                };
                let pri = match priority {
                    ev::LogPriority::Error => LibinputLogPriority::Error,
                    ev::LogPriority::Info => LibinputLogPriority::Info,
                    ev::LogPriority::Debug => LibinputLogPriority::Debug,
                    _ => LibinputLogPriority::Error,
                };
                log_msg(&libinput, pri, format_args!("libevdev: {}", msg));
            })),
            ev::LogPriority::Error,
        );
    }
    let devname = device.evdev.borrow().get_name().to_owned();
    // the log_prefix_name is used as part of a printf format string and must not contain %
    // directives, see evdev_log_msg
    device.log_prefix_name.set(str_sanitize(&devname));
    device.devname.set(devname);
    {
        let mut s = device.scroll.borrow_mut(); // leaf
        s.threshold = 5.0; // Default may be overridden
        s.direction_lock_threshold = 5.0; // Default may be overridden
        s.direction = 0;
    }
    let angles = evdev_read_wheel_click_props(&device);
    device.scroll.borrow_mut().wheel_click_angle = angles;
    device.model_flags.set(evdev_read_model_flags(&device));
    device.dpi.set(DEFAULT_MOUSE_DPI);

    // at most 5 SYN_DROPPED log-messages per 30s
    ratelimit_init(
        &mut device.syn_drop_limit.borrow_mut(),
        usec_from_seconds(30),
        5,
    );
    // at most 5 "delayed processing" log messages per hour
    ratelimit_init(
        &mut device.delay_warning_limit.borrow_mut(),
        usec_from_hours(1),
        5,
    );
    // at most 5 log-messages per 5s
    ratelimit_init(
        &mut device.nonpointer_rel_limit.borrow_mut(),
        usec_from_seconds(5),
        5,
    );

    {
        let mut abs = device.abs.borrow_mut(); // leaf
        matrix_init_identity(&mut abs.calibration);
        matrix_init_identity(&mut abs.usermatrix);
        matrix_init_identity(&mut abs.default_calibration);
    }

    evdev_pre_configure_model_quirks(&device);

    let udev_tags = evdev_device_get_udev_tags(&device, &device.udev_device);
    if (udev_tags & EVDEV_UDEV_TAG_INPUT) == 0 || (udev_tags & !EVDEV_UDEV_TAG_INPUT) == 0 {
        evdev_log_info!(device, "not tagged as supported input device\n");
        return evdev_device_create_err(&libinput, fd, device);
    }

    let tag = |t: u32, s: &'static str| if udev_tags & t != 0 { s } else { "" };
    evdev_log_info!(
        device,
        "is tagged by udev as:{}{}{}{}{}{}{}{}{}{}{}\n",
        tag(EVDEV_UDEV_TAG_KEYBOARD, " Keyboard"),
        tag(EVDEV_UDEV_TAG_MOUSE, " Mouse"),
        tag(EVDEV_UDEV_TAG_TOUCHPAD, " Touchpad"),
        tag(EVDEV_UDEV_TAG_TOUCHSCREEN, " Touchscreen"),
        tag(EVDEV_UDEV_TAG_TABLET, " Tablet"),
        tag(EVDEV_UDEV_TAG_POINTINGSTICK, " Pointingstick"),
        tag(EVDEV_UDEV_TAG_JOYSTICK, " Joystick"),
        tag(EVDEV_UDEV_TAG_ACCELEROMETER, " Accelerometer"),
        tag(EVDEV_UDEV_TAG_TABLET_PAD, " TabletPad"),
        tag(EVDEV_UDEV_TAG_TRACKBALL, " Trackball"),
        tag(EVDEV_UDEV_TAG_SWITCH, " Switch")
    );

    libinput_plugin_system_notify_device_new(
        &libinput.plugin_system,
        &device,
        &device.evdev,
        &device.udev_device,
    );

    let dispatch = evdev_configure_device(&device, udev_tags);
    device.dispatch.set(dispatch);
    if !device.dispatch.borrow().valid() || device.seat_caps.get() == EVDEV_DEVICE_NO_CAPABILITIES {
        return evdev_device_create_err_notify(&libinput, fd, device);
    }

    let weak = device.downgrade();
    let source = libinput_add_fd(
        &libinput,
        fd,
        Rc::new(move || {
            if let Some(d) = weak.try_pin() {
                evdev_device_dispatch(&d);
            }
        }),
    );
    let Some(source) = source else {
        return evdev_device_create_err_notify(&libinput, fd, device);
    };
    device.source.set(Some(source));

    if !evdev_set_device_group(&device, udev_device) {
        return evdev_device_create_err_notify(&libinput, fd, device);
    }

    seat.devices_list.push(device.clone());

    device
        .base
        .inject_evdev_frame
        .set(Some(Rc::new(libinput_device_dispatch_frame)));

    evdev_notify_added_device(&device);

    EvdevDeviceCreate::Device(device)
}

fn evdev_device_create_err_notify(
    libinput: &Libinput,
    fd: RawFd,
    device: Sp<EvdevDevice>,
) -> EvdevDeviceCreate {
    libinput_plugin_system_notify_device_ignored(&libinput.plugin_system, &device);
    evdev_device_create_err(libinput, fd, device)
}

fn evdev_device_create_err(
    libinput: &Libinput,
    fd: RawFd,
    device: Sp<EvdevDevice>,
) -> EvdevDeviceCreate {
    // PORT: the source is removed here because the Rust device cannot be freed while registered.
    if let Some(source) = device.source.take() {
        libinput_remove_source(libinput, &source);
    }
    close_restricted(libinput, fd);
    device.fd.set(-1);
    let unhandled_device = device.seat_caps.get() == EVDEV_DEVICE_NO_CAPABILITIES;
    drop(device); // evdev_device_destroy

    if unhandled_device {
        EvdevDeviceCreate::Unhandled
    } else {
        EvdevDeviceCreate::Failed
    }
}

pub fn evdev_device_get_output(device: &EvdevDevice) -> Option<String> {
    device.output_name.get()
}

pub fn evdev_device_get_sysname(device: &EvdevDevice) -> String {
    device.sysname.clone()
}

pub fn evdev_device_get_name(device: &EvdevDevice) -> String {
    device.devname.get()
}

pub fn evdev_device_get_id_bustype(device: &EvdevDevice) -> u32 {
    device.evdev.borrow().get_id_bustype() as u32
}

pub fn evdev_device_get_id_product(device: &EvdevDevice) -> u32 {
    device.evdev.borrow().get_id_product() as u32
}

pub fn evdev_device_get_id_vendor(device: &EvdevDevice) -> u32 {
    device.evdev.borrow().get_id_vendor() as u32
}

pub fn evdev_device_get_udev_device(device: &EvdevDevice) -> Option<hypertk_uevent::Device> {
    Some(device.udev_device.clone())
}

pub fn evdev_device_set_default_calibration(device: &EvdevDevice, calibration: &[f32; 6]) {
    matrix_from_farray6(
        &mut device.abs.borrow_mut().default_calibration,
        calibration,
    );
    evdev_device_calibrate(device, calibration);
}

pub fn evdev_device_calibrate(device: &EvdevDevice, calibration: &[f32; 6]) {
    let mut scale = Matrix::default();
    let mut translate = Matrix::default();
    let mut transform = Matrix::default();
    let mut abs = device.abs.borrow_mut(); // leaf

    matrix_from_farray6(&mut transform, calibration);
    abs.apply_calibration = !matrix_is_identity(&transform);

    // back up the user matrix so we can return it on request
    matrix_from_farray6(&mut abs.usermatrix, calibration);

    if !abs.apply_calibration {
        matrix_init_identity(&mut abs.calibration);
        return;
    }

    let sx = absinfo_range(&abs.absinfo_x);
    let sy = absinfo_range(&abs.absinfo_y);

    // The transformation matrix is in the form:
    //  [ a b c ]
    //  [ d e f ]
    //  [ 0 0 1 ]
    // Where a, e are the scale components, a, b, d, e are the rotation component (combined with
    // scale) and c and f are the translation component. The translation component in the input
    // matrix must be normalized to multiples of the device width and height, respectively. e.g.
    // c == 1 shifts one device-width to the right.
    //
    // We pre-calculate a single matrix to apply to event coordinates:
    //     M = Un-Normalize * Calibration * Normalize
    //
    // Normalize: scales the device coordinates to [0,1]
    // Calibration: user-supplied matrix
    // Un-Normalize: scales back up to device coordinates
    // Matrix maths requires the normalize/un-normalize in reverse order.

    // Un-Normalize
    matrix_init_translate(
        &mut translate,
        abs.absinfo_x.minimum as f32,
        abs.absinfo_y.minimum as f32,
    );
    matrix_init_scale(&mut scale, sx as f32, sy as f32);
    let s = scale;
    matrix_mult(&mut scale, &translate, &s);

    // Calibration
    let t = transform;
    matrix_mult(&mut transform, &scale, &t);

    // Normalize
    matrix_init_translate(
        &mut translate,
        (-abs.absinfo_x.minimum as f64 / sx) as f32,
        (-abs.absinfo_y.minimum as f64 / sy) as f32,
    );
    matrix_init_scale(&mut scale, (1.0 / sx) as f32, (1.0 / sy) as f32);
    let s = scale;
    matrix_mult(&mut scale, &translate, &s);

    // store final matrix in device
    matrix_mult(&mut abs.calibration, &transform, &scale);
}

pub fn evdev_read_calibration_prop(device: &EvdevDevice) {
    let Some(prop) = device
        .udev_device
        .property_value("LIBINPUT_CALIBRATION_MATRIX")
    else {
        return;
    };

    if !device.abs.borrow().has_absinfo {
        return;
    }

    let Some(calibration) = parse_calibration_property(Some(prop)) else {
        return;
    };

    evdev_device_set_default_calibration(device, &calibration);
    evdev_log_info!(
        device,
        "applying calibration: {:.6} {:.6} {:.6} {:.6} {:.6} {:.6}\n",
        calibration[0],
        calibration[1],
        calibration[2],
        calibration[3],
        calibration[4],
        calibration[5]
    );
}

pub fn evdev_read_fuzz_prop(device: &EvdevDevice, code: u32) -> i32 {
    let mut fuzz = 0;

    let name = format!("LIBINPUT_FUZZ_{:02x}", code);

    let prop = device.udev_device.property_value(&name);
    if let Some(p) = prop {
        match safe_atoi(p) {
            Some(v) if v >= 0 => fuzz = v,
            _ => {
                evdev_log_bug_libinput!(device, "invalid LIBINPUT_FUZZ property value: {}\n", p);
                return 0;
            }
        }
    }

    // The udev callout should have set the kernel fuzz to zero. If the kernel fuzz is nonzero,
    // something has gone wrong there, so let's complain but still use a fuzz of zero for our view
    // of the device. Otherwise, the kernel will use the nonzero fuzz, we then use the same fuzz on
    // top of the pre-fuzzed data and that leads to unresponsive behaviur.
    let abs = abs_info(device, code as u16);
    let Some(abs) = abs.filter(|a| a.fuzz != 0) else {
        return fuzz;
    };

    if prop.is_some() {
        evdev_log_bug_libinput!(
            device,
            "kernel fuzz of {} even with LIBINPUT_FUZZ_{:02x} present\n",
            abs.fuzz,
            code
        );
    } else {
        evdev_log_bug_libinput!(
            device,
            "kernel fuzz of {} but LIBINPUT_FUZZ_{:02x} is missing\n",
            abs.fuzz,
            code
        );
    }

    0
}

pub fn evdev_device_has_capability(
    device: &EvdevDevice,
    capability: LibinputDeviceCapability,
) -> bool {
    let caps = device.seat_caps.get();
    match capability {
        LibinputDeviceCapability::Pointer => caps & EVDEV_DEVICE_POINTER != 0,
        LibinputDeviceCapability::Keyboard => caps & EVDEV_DEVICE_KEYBOARD != 0,
        LibinputDeviceCapability::Touch => caps & EVDEV_DEVICE_TOUCH != 0,
        LibinputDeviceCapability::Gesture => caps & EVDEV_DEVICE_GESTURE != 0,
        LibinputDeviceCapability::TabletTool => caps & EVDEV_DEVICE_TABLET != 0,
        LibinputDeviceCapability::TabletPad => caps & EVDEV_DEVICE_TABLET_PAD != 0,
        LibinputDeviceCapability::Switch => caps & EVDEV_DEVICE_SWITCH != 0,
    }
}

pub fn evdev_device_get_size(device: &EvdevDevice) -> Option<(f64, f64)> {
    let x = abs_info(device, ev::ABS_X);
    let y = abs_info(device, ev::ABS_Y);

    if x.is_some_and(|x| x.minimum == 0 && x.maximum == 1)
        || y.is_some_and(|y| y.minimum == 0 && y.maximum == 1)
    {
        return None;
    }

    let (Some(x), Some(y)) = (x, y) else {
        return None;
    };
    if device.abs.borrow().is_fake_resolution || x.resolution == 0 || y.resolution == 0 {
        return None;
    }

    Some((
        absinfo_convert_to_mm(&x, x.maximum as f64),
        absinfo_convert_to_mm(&y, y.maximum as f64),
    ))
}

pub fn evdev_device_has_button(device: &EvdevDevice, code: u32) -> i32 {
    if device.seat_caps.get() & EVDEV_DEVICE_POINTER == 0 {
        return -1;
    }
    (code <= u16::MAX as u32 && has_code(device, ev::EV_KEY, code as u16)) as i32
}

pub fn evdev_device_has_key(device: &EvdevDevice, code: u32) -> i32 {
    if device.seat_caps.get() & EVDEV_DEVICE_KEYBOARD == 0 {
        return -1;
    }
    (code <= u16::MAX as u32 && has_code(device, ev::EV_KEY, code as u16)) as i32
}

pub fn evdev_device_get_touch_count(device: &EvdevDevice) -> i32 {
    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return -1;
    }

    let mut ntouches = device.evdev.borrow().get_num_slots();
    if ntouches == -1 {
        // any touch device with num_slots of -1 is a single-touch device
        ntouches = 1;
    }

    ntouches
}

pub fn evdev_device_has_switch(device: &EvdevDevice, sw: LibinputSwitch) -> i32 {
    if device.seat_caps.get() & EVDEV_DEVICE_SWITCH == 0 {
        return -1;
    }

    let code = match sw {
        LibinputSwitch::Lid => ev::SW_LID,
        LibinputSwitch::TabletMode => ev::SW_TABLET_MODE,
        LibinputSwitch::KeypadSlide => ev::SW_KEYPAD_SLIDE,
    };

    has_code(device, ev::EV_SW, code) as i32
}

fn evdev_is_scrolling(device: &EvdevDevice, axis: LibinputPointerAxis) -> bool {
    (device.scroll.borrow().direction & bit(axis as u32)) != 0
}

fn evdev_start_scrolling(device: &EvdevDevice, axis: LibinputPointerAxis) {
    device.scroll.borrow_mut().direction |= bit(axis as u32);
}

pub fn evdev_post_scroll(
    device: &EvdevDevice,
    time: Usec,
    source: LibinputPointerAxisSource,
    delta: &NormalizedCoords,
) {
    use LibinputPointerAxis::{ScrollHorizontal as H, ScrollVertical as V};

    if !evdev_is_scrolling(device, V) {
        device.scroll.borrow_mut().buildup.y += delta.y;
    }
    if !evdev_is_scrolling(device, H) {
        device.scroll.borrow_mut().buildup.x += delta.x;
    }

    let (trigger, threshold, direction_lock_threshold) = {
        let s = device.scroll.borrow(); // leaf
        (s.buildup, s.threshold, s.direction_lock_threshold)
    };

    // If we're not scrolling yet, use a distance trigger: moving past a certain distance starts
    // scrolling
    if !evdev_is_scrolling(device, H) && !evdev_is_scrolling(device, V) {
        if trigger.y.abs() >= threshold {
            evdev_start_scrolling(device, V);
        }
        if trigger.x.abs() >= threshold {
            evdev_start_scrolling(device, H);
        }
        // We're already scrolling in one direction. Require some trigger speed to start
        // scrolling in the other direction
    } else if !evdev_is_scrolling(device, V) {
        if delta.y.abs() >= direction_lock_threshold {
            evdev_start_scrolling(device, V);
        }
    } else if !evdev_is_scrolling(device, H) {
        if delta.x.abs() >= direction_lock_threshold {
            evdev_start_scrolling(device, H);
        }
    }

    let mut event = *delta;

    // We use the trigger to enable, but the delta from this event for the actual scroll
    // movement. Otherwise we get a jump once scrolling engages
    if !evdev_is_scrolling(device, V) {
        event.y = 0.0;
    }

    if !evdev_is_scrolling(device, H) {
        event.x = 0.0;
    }

    if !normalized_is_zero(event) {
        let mut axes = device.scroll.borrow().direction;

        if event.y == 0.0 {
            axes &= !bit(V as u32);
        }
        if event.x == 0.0 {
            axes &= !bit(H as u32);
        }

        match source {
            LibinputPointerAxisSource::Finger => {
                evdev_notify_axis_finger(device, time, axes, &event)
            }
            LibinputPointerAxisSource::Continuous => {
                evdev_notify_axis_continous(device, time, axes, &event)
            }
            _ => {
                evdev_log_bug_libinput!(
                    device,
                    "Posting invalid scroll source {}\n",
                    source as u32
                );
            }
        }
    }
}

pub fn evdev_stop_scroll(device: &EvdevDevice, time: Usec, source: LibinputPointerAxisSource) {
    let zero = NormalizedCoords { x: 0.0, y: 0.0 };

    // terminate scrolling with a zero scroll event
    let direction = device.scroll.borrow().direction;
    if direction != 0 {
        match source {
            LibinputPointerAxisSource::Finger => {
                pointer_notify_axis_finger(device, time, direction, &zero)
            }
            LibinputPointerAxisSource::Continuous => {
                pointer_notify_axis_continuous(device, time, direction, &zero)
            }
            _ => {
                evdev_log_bug_libinput!(
                    device,
                    "Stopping invalid scroll source {}\n",
                    source as u32
                );
            }
        }
    }

    let mut s = device.scroll.borrow_mut(); // leaf
    s.buildup.x = 0.0;
    s.buildup.y = 0.0;
    s.direction = 0;
}

pub fn evdev_notify_suspended_device(device: &EvdevDevice) {
    if device.is_suspended.get() {
        return;
    }

    let seat = device.base.seat.get();
    for d in seat.devices_list.snapshot() {
        if std::ptr::eq(&*d, device) {
            continue;
        }
        d.dispatch.get().device_suspended(&d, device);
    }

    device.is_suspended.set(true);
}

pub fn evdev_notify_resumed_device(device: &EvdevDevice) {
    if !device.is_suspended.get() {
        return;
    }

    let seat = device.base.seat.get();
    for d in seat.devices_list.snapshot() {
        if std::ptr::eq(&*d, device) {
            continue;
        }
        d.dispatch.get().device_resumed(&d, device);
    }

    device.is_suspended.set(false);
}

pub fn evdev_device_suspend(device: &EvdevDevice) {
    let libinput = evdev_libinput_context(device);

    evdev_notify_suspended_device(device);

    let dispatch = device.dispatch.get();
    if dispatch.valid() {
        dispatch.suspend(device);
    }

    if let Some(source) = device.source.take() {
        libinput_remove_source(&libinput, &source);
    }

    if device.fd.get() != -1 {
        close_restricted(&libinput, device.fd.get());
        device.fd.set(-1);
    }
}

pub fn evdev_device_resume(device: &EvdevDevice) -> i32 {
    let libinput = evdev_libinput_context(device);

    if device.fd.get() != -1 {
        return 0;
    }

    if device.was_removed.get() {
        return -ev::Errno::NODEV.raw_os_error();
    }

    let Some(devnode) = device.udev_device.devnode().map(str::to_owned) else {
        return -ev::Errno::NODEV.raw_os_error();
    };

    let flags =
        (rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC)
            .bits() as i32;
    let fd = open_restricted(&libinput, &devnode, flags);

    if fd < 0 {
        return fd;
    }

    if !evdev_device_have_same_syspath(&device.udev_device, fd) {
        close_restricted(&libinput, fd);
        return -ev::Errno::NODEV.raw_os_error();
    }

    evdev_drain_fd(fd);

    device.fd.set(fd);

    {
        let mut evdev = device.evdev.borrow_mut(); // leaf
        // SAFETY: as for new_from_fd: the fd stays open until close_restricted.
        let _ = unsafe { evdev.change_fd(fd) };
        let _ = evdev.set_clock_id(ev::CLOCK_MONOTONIC);

        // re-sync libevdev's view of the device, but discard the actual events. Our device is
        // in a neutral state already
        let _ = evdev.next_event(ev::ReadFlag::FORCE_SYNC);
        while let Ok((ev::ReadStatus::Sync, _)) = evdev.next_event(ev::ReadFlag::SYNC) {}
    }

    let weak = device.base.self_.get();
    let source = libinput_add_fd(
        &libinput,
        fd,
        Rc::new(move || {
            if let Some(d) = weak.try_pin() {
                evdev_device_dispatch(&d);
            }
        }),
    );
    let Some(source) = source else {
        return -ev::Errno::NOMEM.raw_os_error();
    };
    device.source.set(Some(source));

    evdev_notify_resumed_device(device);

    0
}

pub fn evdev_device_remove(device: &EvdevDevice) {
    evdev_log_info!(device, "device removed\n");

    // PORT: the timers exist only once initialized (upstream cancels zeroed timers harmlessly).
    let scroll_timer = device.scroll.borrow().timer.clone();
    if scroll_timer.valid() {
        libinput_timer_cancel(&scroll_timer);
    }
    let mb_timer = device.middlebutton.borrow().timer.clone();
    if mb_timer.valid() {
        libinput_timer_cancel(&mb_timer);
    }

    let seat = device.base.seat.get();
    for d in seat.devices_list.snapshot() {
        if std::ptr::eq(&*d, device) {
            continue;
        }
        d.dispatch.get().device_removed(&d, device);
    }

    evdev_device_suspend(device);

    let dispatch = device.dispatch.get();
    if dispatch.valid() {
        dispatch.remove();
    }

    // A device may be removed while suspended, mark it to skip re-opening a different device
    // with the same node
    device.was_removed.set(true);

    // PORT: list_remove drops the list's reference, which may be the last one: keep the device
    // PORT: alive until notify_removed_device and the final unref below.
    let this = device.base.self_.lock();
    seat.devices_list.erase_if(|d| std::ptr::eq(&**d, device));

    notify_removed_device(device);
    drop(this); // libinput_device_unref
}

pub fn evdev_device_destroy(device: &EvdevDevice) {
    let dispatch = device.dispatch.take();
    if dispatch.valid() {
        dispatch.destroy();
    }
    drop(dispatch);

    device.base.group.reset(); // libinput_device_group_unref

    device.output_name.set(None);
    device.pointer.filter.set(None); // filter_destroy
    let scroll_timer = device.scroll.borrow().timer.clone();
    if scroll_timer.valid() {
        libinput_timer_destroy(&scroll_timer);
    }
    let mb_timer = device.middlebutton.borrow().timer.clone();
    if mb_timer.valid() {
        libinput_timer_destroy(&mb_timer);
    }
    if let Some(source) = device.source.take() {
        if let Some(libinput) = device.base.seat.get().libinput.try_pin() {
            libinput_remove_source(&libinput, &source);
        }
    }
    // libinput_seat_unref, libevdev_free and udev_device_unref happen when the fields drop.
}
