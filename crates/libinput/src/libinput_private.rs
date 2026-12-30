// Ported from libinput 1.31.3 (MIT):
//   src/libinput-private.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: refcounted structs are `Sp<T>` objects (`*_ref` = clone, `*_unref` = drop); back pointers are `Wp`.
// PORT: `struct libinput_device` is embedded as `base` in `crate::evdev::EvdevDevice`, and a device
// PORT: handle (`struct libinput_device *`) is `Sp<EvdevDevice>`; `evdev_device()` (container_of) is the identity.
// PORT: the `libinput_device_config_*` function-pointer tables are traits (`ConfigTap`, ...) whose
// PORT: methods take the device; the dispatch stores an `Rc<dyn ConfigTap>` in `device.base.config.tap`.
// PORT: `void *user_data` is `Option<Rc<dyn Any>>`; `struct list` members are `Vec`s.
// PORT: the newtypes `pressure_offset_t`, `pad_button_t`, `button_code_t`, `keycode_t` are tuple structs.
// PORT: libwacom is read by the `libwacom` module (data files only); `libinput_libwacom_ref/unref` are `libinput_libwacom_db`.

use crate::evdev::EvdevDevice;
use crate::evdev_frame::EvdevFrame;
use crate::libinput::*;
use crate::libinput_plugin_system::LibinputPluginSystem;
use crate::quirks::QuirksContext;
use crate::timer::LibinputTimer;
use crate::util_bits::Bitmask;
use crate::util_input_event::InputAbsinfo;
use crate::util_ratelimit::Ratelimit;
use crate::util_time::Usec;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp};
use std::any::Any;
use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::rc::Rc;

pub type UserData = Option<Rc<dyn Any>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct PressureOffset(pub f64);

pub fn pressure_offset_from_double(v: f64) -> PressureOffset {
    PressureOffset(v)
}

pub fn pressure_offset_as_double(p: PressureOffset) -> f64 {
    p.0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PadButton(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ButtonCode(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Keycode(pub u32);

pub fn pressure_offset_from_range(min: f64, max: f64, value: f64) -> PressureOffset {
    pressure_offset_from_double((value - min) / (max - min))
}

pub fn pressure_offset_from_hundred(hundred: f64) -> PressureOffset {
    assert!(hundred >= 0.0);
    assert!(hundred <= 100.0);
    pressure_offset_from_double(hundred / 100.0)
}

pub fn pressure_offset_to_hundred(pressure_offset: PressureOffset) -> f64 {
    pressure_offset_as_double(pressure_offset) * 100.0
}

pub fn pressure_offset_from_absinfo(abs: &InputAbsinfo, value: i32) -> PressureOffset {
    pressure_offset_from_range(abs.minimum as f64, abs.maximum as f64, value as f64)
}

pub fn pressure_offset_to_absinfo(pressure_offset: PressureOffset, abs: &InputAbsinfo) -> i32 {
    ((abs.maximum - abs.minimum) as f64 * pressure_offset_as_double(pressure_offset)
        + abs.minimum as f64) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceCoords {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeviceFloatCoords {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NormalizedCoords {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiscreteCoords {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NormalizedRangeCoords {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NormalizedRange {
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelAngle {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelV120 {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TiltDegrees {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Threshold {
    pub upper: i32,
    pub lower: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhysCoords {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhysRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceCoordRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhysEllipsis {
    pub major: f64,
    pub minor: f64,
}

/// `struct libinput_interface_backend`
pub trait LibinputInterfaceBackend: Any {
    /// The backend for the upstream `(struct path_input *)libinput` casts.
    fn as_any(&self) -> &dyn Any;
    fn resume(&self, libinput: &Libinput) -> i32;
    fn suspend(&self, libinput: &Libinput);
    fn destroy(&self, libinput: &Libinput);
    fn device_change_seat(&self, device: &Sp<EvdevDevice>, seat_name: &str) -> i32;
}

/// A registered file descriptor (`struct libinput_source`).
pub struct LibinputSource {
    pub dispatch: Rc<dyn Fn()>,
    pub fd: Mut<i32>,
    /// The epoll token.
    pub token: u64,
}

pub struct LibinputTimerState {
    pub list: Mut<Vec<Wp<LibinputTimer>>>,
    pub source: Mut<Option<Rc<LibinputSource>>>,
    pub fd: Mut<Option<OwnedFd>>,
    pub next_expiry: Mut<Usec>,
    pub expiry_in_past_limit: Mut<Ratelimit>,
}

pub type LogHandler = Rc<dyn Fn(&Libinput, LibinputLogPriority, &str)>;

/// `struct libinput`
pub struct Libinput {
    pub self_: Mut<Wp<Libinput>>,
    pub epoll_fd: Mut<Option<OwnedFd>>,
    pub sources: Mut<Vec<Rc<LibinputSource>>>,
    pub next_source_token: Mut<u64>,
    pub source_destroy_list: Mut<Vec<Rc<LibinputSource>>>,
    pub seat_list: Mut<Vec<Wp<LibinputSeat>>>,
    pub timer: LibinputTimerState,
    pub events: Mut<VecDeque<Box<LibinputEvent>>>,
    pub tool_list: Mut<Vec<Sp<LibinputTabletTool>>>,
    pub interface: Mut<Option<Rc<dyn LibinputInterface>>>,
    pub interface_backend: Mut<Option<Rc<dyn LibinputInterfaceBackend>>>,
    pub log_handler: Mut<Option<LogHandler>>,
    pub log_priority: Mut<LibinputLogPriority>,
    pub user_data: Mut<UserData>,
    pub device_group_list: Mut<Vec<Wp<LibinputDeviceGroup>>>,
    pub last_event_time: Mut<Usec>,
    pub dispatch_time: Mut<Usec>,
    pub quirks_initialized: Mut<bool>,
    pub quirks: Mut<Option<Rc<QuirksContext>>>,
    /// `libinput->libwacom.db`: loaded when first needed and kept for the life of the context; `None` while there is
    /// no libwacom data (a lookup that finds none is not remembered).
    pub libwacom: Mut<Option<Rc<crate::libwacom::WacomDatabase>>>,
    /// The data directories of libwacom for this context, `None` for the default ones.
    pub libwacom_dirs: Mut<Option<Vec<std::path::PathBuf>>>,
    pub plugin_system: LibinputPluginSystem,
    /// `static uint8_t take_time_snapshot` of `libinput_dispatch`.
    pub take_time_snapshot: Mut<u8>,
}

pub type LibinputSeatDestroyFunc = Rc<dyn Fn(&LibinputSeat)>;

/// `KEY_CNT`
pub const KEY_CNT: usize = 0x300;
/// `KEY_MAX`
pub const KEY_MAX: u32 = 0x2ff;

/// `struct libinput_seat`
pub struct LibinputSeat {
    pub libinput: Wp<Libinput>,
    pub devices_list: Mut<Vec<Sp<EvdevDevice>>>,
    pub user_data: Mut<UserData>,
    pub destroy: Mut<Option<LibinputSeatDestroyFunc>>,
    pub physical_name: String,
    pub logical_name: String,
    pub slot_map: Mut<u32>,
    pub button_count: Mut<Vec<u32>>,
}

/// `struct libinput_device_config_tap`
pub trait ConfigTap {
    fn count(&self, device: &EvdevDevice) -> i32;
    fn set_enabled(
        &self,
        device: &EvdevDevice,
        enable: LibinputConfigTapState,
    ) -> LibinputConfigStatus;
    fn get_enabled(&self, device: &EvdevDevice) -> LibinputConfigTapState;
    fn get_default(&self, device: &EvdevDevice) -> LibinputConfigTapState;
    fn set_map(
        &self,
        device: &EvdevDevice,
        map: LibinputConfigTapButtonMap,
    ) -> LibinputConfigStatus;
    fn get_map(&self, device: &EvdevDevice) -> LibinputConfigTapButtonMap;
    fn get_default_map(&self, device: &EvdevDevice) -> LibinputConfigTapButtonMap;
    fn set_drag_enabled(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigDragState,
    ) -> LibinputConfigStatus;
    fn get_drag_enabled(&self, device: &EvdevDevice) -> LibinputConfigDragState;
    fn get_default_drag_enabled(&self, device: &EvdevDevice) -> LibinputConfigDragState;
    fn set_draglock_enabled(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigDragLockState,
    ) -> LibinputConfigStatus;
    fn get_draglock_enabled(&self, device: &EvdevDevice) -> LibinputConfigDragLockState;
    fn get_default_draglock_enabled(&self, device: &EvdevDevice) -> LibinputConfigDragLockState;
}

/// `struct libinput_device_config_3fg_drag`
pub trait Config3fgDrag {
    fn count(&self, device: &EvdevDevice) -> i32;
    fn set_enabled(
        &self,
        device: &EvdevDevice,
        enable: LibinputConfig3fgDragState,
    ) -> LibinputConfigStatus;
    fn get_enabled(&self, device: &EvdevDevice) -> LibinputConfig3fgDragState;
    fn get_default(&self, device: &EvdevDevice) -> LibinputConfig3fgDragState;
}

/// `struct libinput_device_config_calibration`
pub trait ConfigCalibration {
    fn has_matrix(&self, device: &EvdevDevice) -> i32;
    fn set_matrix(&self, device: &EvdevDevice, matrix: &[f32; 6]) -> LibinputConfigStatus;
    fn get_matrix(&self, device: &EvdevDevice, matrix: &mut [f32; 6]) -> i32;
    fn get_default_matrix(&self, device: &EvdevDevice, matrix: &mut [f32; 6]) -> i32;
}

/// `struct libinput_device_config_area`
pub trait ConfigArea {
    fn has_rectangle(&self, device: &EvdevDevice) -> i32;
    fn set_rectangle(
        &self,
        device: &EvdevDevice,
        rectangle: &LibinputConfigAreaRectangle,
    ) -> LibinputConfigStatus;
    fn get_rectangle(&self, device: &EvdevDevice) -> LibinputConfigAreaRectangle;
    fn get_default_rectangle(&self, device: &EvdevDevice) -> LibinputConfigAreaRectangle;
}

/// `struct libinput_device_config_send_events`
pub trait ConfigSendEvents {
    fn get_modes(&self, device: &EvdevDevice) -> u32;
    fn set_mode(&self, device: &EvdevDevice, mode: u32) -> LibinputConfigStatus;
    fn get_mode(&self, device: &EvdevDevice) -> u32;
    fn get_default_mode(&self, device: &EvdevDevice) -> u32;
}

pub const LIBINPUT_ACCEL_NPOINTS_MIN: usize = 2;
pub const LIBINPUT_ACCEL_NPOINTS_MAX: usize = 64;
pub const LIBINPUT_ACCEL_POINT_MIN_VALUE: f64 = 0.0;
pub const LIBINPUT_ACCEL_POINT_MAX_VALUE: f64 = 10000.0;
pub const LIBINPUT_ACCEL_STEP_MAX: f64 = 10000.0;

#[derive(Clone, Debug, PartialEq)]
pub struct LibinputConfigAccelCustomFunc {
    pub step: f64,
    pub npoints: usize,
    pub points: [f64; LIBINPUT_ACCEL_NPOINTS_MAX],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LibinputConfigAccelCustom {
    pub fallback: Option<Box<LibinputConfigAccelCustomFunc>>,
    pub motion: Option<Box<LibinputConfigAccelCustomFunc>>,
    pub scroll: Option<Box<LibinputConfigAccelCustomFunc>>,
}

/// `struct libinput_config_accel`
#[derive(Clone, Debug, PartialEq)]
pub struct LibinputConfigAccel {
    pub profile: LibinputConfigAccelProfile,
    pub custom: LibinputConfigAccelCustom,
}

/// `struct libinput_device_config_accel`
pub trait ConfigAccel {
    fn available(&self, device: &EvdevDevice) -> i32;
    fn set_speed(&self, device: &EvdevDevice, speed: f64) -> LibinputConfigStatus;
    fn get_speed(&self, device: &EvdevDevice) -> f64;
    fn get_default_speed(&self, device: &EvdevDevice) -> f64;
    fn get_profiles(&self, device: &EvdevDevice) -> u32;
    fn set_profile(
        &self,
        device: &EvdevDevice,
        profile: LibinputConfigAccelProfile,
    ) -> LibinputConfigStatus;
    fn get_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile;
    fn get_default_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile;
    fn set_accel_config(
        &self,
        device: &EvdevDevice,
        accel_config: &LibinputConfigAccel,
    ) -> LibinputConfigStatus;
}

/// `struct libinput_device_config_natural_scroll`
pub trait ConfigNaturalScroll {
    fn has(&self, device: &EvdevDevice) -> i32;
    fn set_enabled(&self, device: &EvdevDevice, enabled: i32) -> LibinputConfigStatus;
    fn get_enabled(&self, device: &EvdevDevice) -> i32;
    fn get_default_enabled(&self, device: &EvdevDevice) -> i32;
}

/// `struct libinput_device_config_left_handed`
pub trait ConfigLeftHanded {
    fn has(&self, device: &EvdevDevice) -> i32;
    fn set(&self, device: &EvdevDevice, left_handed: i32) -> LibinputConfigStatus;
    fn get(&self, device: &EvdevDevice) -> i32;
    fn get_default(&self, device: &EvdevDevice) -> i32;
}

/// `struct libinput_device_config_scroll_method`
pub trait ConfigScrollMethod {
    fn get_methods(&self, device: &EvdevDevice) -> u32;
    fn set_method(
        &self,
        device: &EvdevDevice,
        method: LibinputConfigScrollMethod,
    ) -> LibinputConfigStatus;
    fn get_method(&self, device: &EvdevDevice) -> LibinputConfigScrollMethod;
    fn get_default_method(&self, device: &EvdevDevice) -> LibinputConfigScrollMethod;
    fn set_button(&self, device: &EvdevDevice, button: u32) -> LibinputConfigStatus;
    fn get_button(&self, device: &EvdevDevice) -> u32;
    fn get_default_button(&self, device: &EvdevDevice) -> u32;
    fn set_button_lock(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigScrollButtonLockState,
    ) -> LibinputConfigStatus;
    fn get_button_lock(&self, device: &EvdevDevice) -> LibinputConfigScrollButtonLockState;
    fn get_default_button_lock(&self, device: &EvdevDevice) -> LibinputConfigScrollButtonLockState;
}

/// `struct libinput_device_config_click_method`
pub trait ConfigClickMethod {
    fn get_methods(&self, device: &EvdevDevice) -> u32;
    fn set_method(
        &self,
        device: &EvdevDevice,
        method: LibinputConfigClickMethod,
    ) -> LibinputConfigStatus;
    fn get_method(&self, device: &EvdevDevice) -> LibinputConfigClickMethod;
    fn get_default_method(&self, device: &EvdevDevice) -> LibinputConfigClickMethod;
    fn set_clickfinger_map(
        &self,
        device: &EvdevDevice,
        map: LibinputConfigClickfingerButtonMap,
    ) -> LibinputConfigStatus;
    fn get_clickfinger_map(&self, device: &EvdevDevice) -> LibinputConfigClickfingerButtonMap;
    fn get_default_clickfinger_map(
        &self,
        device: &EvdevDevice,
    ) -> LibinputConfigClickfingerButtonMap;
}

/// `struct libinput_device_config_middle_emulation`
pub trait ConfigMiddleEmulation {
    fn available(&self, device: &EvdevDevice) -> i32;
    fn set(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigMiddleEmulationState,
    ) -> LibinputConfigStatus;
    fn get(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState;
    fn get_default(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState;
}

/// `struct libinput_device_config_dwt`
pub trait ConfigDwt {
    fn is_available(&self, device: &EvdevDevice) -> i32;
    fn set_enabled(
        &self,
        device: &EvdevDevice,
        enable: LibinputConfigDwtState,
    ) -> LibinputConfigStatus;
    fn get_enabled(&self, device: &EvdevDevice) -> LibinputConfigDwtState;
    fn get_default_enabled(&self, device: &EvdevDevice) -> LibinputConfigDwtState;
    fn set_timeout(&self, device: &EvdevDevice, timeout: Usec) -> LibinputConfigStatus;
    fn get_timeout(&self, device: &EvdevDevice) -> Usec;
    fn get_default_timeout(&self, device: &EvdevDevice) -> Usec;
}

/// `struct libinput_device_config_dwtp`
pub trait ConfigDwtp {
    fn is_available(&self, device: &EvdevDevice) -> i32;
    fn set_enabled(
        &self,
        device: &EvdevDevice,
        enable: LibinputConfigDwtpState,
    ) -> LibinputConfigStatus;
    fn get_enabled(&self, device: &EvdevDevice) -> LibinputConfigDwtpState;
    fn get_default_enabled(&self, device: &EvdevDevice) -> LibinputConfigDwtpState;
    fn set_timeout(&self, device: &EvdevDevice, timeout: Usec) -> LibinputConfigStatus;
    fn get_timeout(&self, device: &EvdevDevice) -> Usec;
    fn get_default_timeout(&self, device: &EvdevDevice) -> Usec;
}

/// `struct libinput_device_config_rotation`
pub trait ConfigRotation {
    fn is_available(&self, device: &EvdevDevice) -> i32;
    fn set_angle(&self, device: &EvdevDevice, degrees_cw: u32) -> LibinputConfigStatus;
    fn get_angle(&self, device: &EvdevDevice) -> u32;
    fn get_default_angle(&self, device: &EvdevDevice) -> u32;
}

/// `struct libinput_device_config_gesture`
pub trait ConfigGesture {
    fn set_hold_enabled(
        &self,
        device: &EvdevDevice,
        enabled: LibinputConfigHoldState,
    ) -> LibinputConfigStatus;
    fn get_hold_enabled(&self, device: &EvdevDevice) -> LibinputConfigHoldState;
    fn get_hold_default(&self, device: &EvdevDevice) -> LibinputConfigHoldState;
}

pub use crate::libinput_private_config::LibinputConfigHoldState;

/// `struct libinput_device_config`
#[derive(Default)]
pub struct LibinputDeviceConfig {
    pub tap: Mut<Option<Rc<dyn ConfigTap>>>,
    pub calibration: Mut<Option<Rc<dyn ConfigCalibration>>>,
    pub area: Mut<Option<Rc<dyn ConfigArea>>>,
    pub sendevents: Mut<Option<Rc<dyn ConfigSendEvents>>>,
    pub accel: Mut<Option<Rc<dyn ConfigAccel>>>,
    pub natural_scroll: Mut<Option<Rc<dyn ConfigNaturalScroll>>>,
    pub left_handed: Mut<Option<Rc<dyn ConfigLeftHanded>>>,
    pub scroll_method: Mut<Option<Rc<dyn ConfigScrollMethod>>>,
    pub click_method: Mut<Option<Rc<dyn ConfigClickMethod>>>,
    pub middle_emulation: Mut<Option<Rc<dyn ConfigMiddleEmulation>>>,
    pub dwt: Mut<Option<Rc<dyn ConfigDwt>>>,
    pub dwtp: Mut<Option<Rc<dyn ConfigDwtp>>>,
    pub rotation: Mut<Option<Rc<dyn ConfigRotation>>>,
    pub gesture: Mut<Option<Rc<dyn ConfigGesture>>>,
    pub drag_3fg: Mut<Option<Rc<dyn Config3fgDrag>>>,
}

/// `struct libinput_device_group`
pub struct LibinputDeviceGroup {
    pub user_data: Mut<UserData>,
    /// Unique identifier or `None` for singletons.
    pub identifier: Option<String>,
}

impl Object for LibinputDeviceGroup {}

pub type InjectEvdevFrame = Rc<dyn Fn(&EvdevDevice, &mut EvdevFrame)>;

/// `struct libinput_device`, embedded as `EvdevDevice::base`.
#[derive(Default)]
pub struct LibinputDevice {
    /// The `Sp<EvdevDevice>` this base belongs to; set by `evdev_device_create`.
    pub self_: Mut<Wp<EvdevDevice>>,
    pub seat: Mut<Sp<LibinputSeat>>,
    pub group: Mut<Sp<LibinputDeviceGroup>>,
    pub event_listeners: Mut<Vec<Rc<LibinputEventListener>>>,
    pub user_data: Mut<UserData>,
    pub config: LibinputDeviceConfig,
    pub plugin_frame_callbacks: Mut<Bitmask>,
    /// The features disabled by plugins.
    pub disabled_features: Mut<Bitmask>,
    pub inject_evdev_frame: Mut<Option<InjectEvdevFrame>>,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LibinputTabletToolAxis {
    X = 1,
    Y = 2,
    Distance = 3,
    Pressure = 4,
    TiltX = 5,
    TiltY = 6,
    RotationZ = 7,
    Slider = 8,
    RelWheel = 9,
    SizeMajor = 10,
    SizeMinor = 11,
}

pub const LIBINPUT_TABLET_TOOL_AXIS_MAX: u32 = LibinputTabletToolAxis::SizeMinor as u32;
/// `NCHARS(LIBINPUT_TABLET_TOOL_AXIS_MAX + 1)`
pub const TABLET_TOOL_AXIS_BYTES: usize = (LIBINPUT_TABLET_TOOL_AXIS_MAX as usize + 1).div_ceil(8);
/// `NCHARS(KEY_MAX) + 1`
pub const TABLET_TOOL_BUTTON_BYTES: usize = (KEY_MAX as usize).div_ceil(8) + 1;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TabletAxes {
    pub point: DeviceCoords,
    pub delta: NormalizedCoords,
    pub distance: f64,
    pub pressure: f64,
    pub tilt: TiltDegrees,
    pub rotation: f64,
    pub slider: f64,
    pub wheel: f64,
    pub wheel_discrete: i32,
    pub size: PhysEllipsis,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PressureHeuristicState {
    /// First proximity in event
    #[default]
    Proxin1,
    /// Second proximity in event
    Proxin2,
    /// Decide on offset now
    Decide,
    /// Decision's been made, live with it
    Done,
}

/// `struct libinput_tablet_tool_config_pressure_range`
pub trait TabletToolConfigPressureRange {
    fn is_available(&self, tool: &LibinputTabletTool) -> i32;
    fn set(&self, tool: &LibinputTabletTool, min: f64, max: f64) -> LibinputConfigStatus;
    /// Returns `(min, max)`.
    fn get(&self, tool: &LibinputTabletTool) -> (f64, f64);
    fn get_default(&self, tool: &LibinputTabletTool) -> (f64, f64);
}

/// `struct libinput_tablet_tool_config_eraser_button`
pub trait TabletToolConfigEraserButton {
    fn get_modes(&self, tool: &LibinputTabletTool) -> Bitmask;
    fn set_mode(
        &self,
        tool: &LibinputTabletTool,
        mode: LibinputConfigEraserButtonMode,
    ) -> LibinputConfigStatus;
    fn get_mode(&self, tool: &LibinputTabletTool) -> LibinputConfigEraserButtonMode;
    fn get_default_mode(&self, tool: &LibinputTabletTool) -> LibinputConfigEraserButtonMode;
    fn set_button(&self, tool: &LibinputTabletTool, button: u32) -> LibinputConfigStatus;
    fn get_button(&self, tool: &LibinputTabletTool) -> u32;
    fn get_default_button(&self, tool: &LibinputTabletTool) -> u32;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LibinputTabletToolPressureThreshold {
    pub tablet_id: u32,
    /// The configured axis we actually work with
    pub abs_pressure: InputAbsinfo,
    /// In device coordinates
    pub threshold: Threshold,
    pub offset: PressureOffset,
    pub has_offset: bool,
    pub heuristic_state: PressureHeuristicState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LibinputTabletToolPressure {
    pub range: NormalizedRange,
    pub wanted_range: NormalizedRange,
    pub has_configured_range: bool,
    pub threshold: LibinputTabletToolPressureThreshold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibinputTabletToolEraserButton {
    pub available_modes: Bitmask,
    pub mode: LibinputConfigEraserButtonMode,
    pub want_mode: LibinputConfigEraserButtonMode,
    pub button: u32,
    pub want_button: u32,
}

#[derive(Default)]
pub struct LibinputTabletToolConfig {
    pub pressure_range: Mut<Option<Rc<dyn TabletToolConfigPressureRange>>>,
    pub eraser_button: Mut<Option<Rc<dyn TabletToolConfigEraserButton>>>,
}

/// `struct libinput_tablet_tool`
pub struct LibinputTabletTool {
    pub serial: u32,
    pub tool_id: u32,
    pub type_: LibinputTabletToolType,
    pub axis_caps: Mut<[u8; TABLET_TOOL_AXIS_BYTES]>,
    pub buttons: Mut<[u8; TABLET_TOOL_BUTTON_BYTES]>,
    pub user_data: Mut<UserData>,
    pub last_device: Mut<Wp<EvdevDevice>>,
    pub pressure: Mut<LibinputTabletToolPressure>,
    pub eraser_button: Mut<LibinputTabletToolEraserButton>,
    pub config: LibinputTabletToolConfig,
    /// `tablet_dispatch->tablet_id`
    pub last_tablet_id: Mut<u32>,
}

impl Object for LibinputTabletTool {}

pub type TabletPadModeGroupDestroy = Rc<dyn Fn(&LibinputTabletPadModeGroup)>;

/// `struct libinput_tablet_pad_mode_group`
pub struct LibinputTabletPadModeGroup {
    pub device: Wp<EvdevDevice>,
    pub user_data: Mut<UserData>,
    pub index: u32,
    pub num_modes: u32,
    pub current_mode: Mut<u32>,
    pub button_mask: Mut<u32>,
    pub ring_mask: Mut<u32>,
    pub strip_mask: Mut<u32>,
    pub dial_mask: Mut<u32>,
    pub toggle_button_mask: Mut<u32>,
    pub destroy: Mut<Option<TabletPadModeGroupDestroy>>,
    /// The pad dispatch's own data (upstream embeds the group in a larger struct).
    pub backend: Mut<UserData>,
}

impl Object for LibinputTabletPadModeGroup {
    fn destructor(&self) {
        if let Some(destroy) = self.destroy.get() {
            destroy(self);
        }
    }
}

pub type EventListenerNotify = Rc<dyn Fn(Usec, &LibinputEvent)>;

/// `struct libinput_event_listener`
pub struct LibinputEventListener {
    pub device: Mut<Wp<EvdevDevice>>,
    pub notify_func: Mut<Option<EventListenerNotify>>,
}

pub fn device_delta(a: DeviceCoords, b: DeviceCoords) -> DeviceFloatCoords {
    DeviceFloatCoords {
        x: (a.x - b.x) as f64,
        y: (a.y - b.y) as f64,
    }
}

pub fn device_average(a: DeviceCoords, b: DeviceCoords) -> DeviceFloatCoords {
    DeviceFloatCoords {
        x: (a.x + b.x) as f64 / 2.0,
        y: (a.y + b.y) as f64 / 2.0,
    }
}

pub fn device_float_delta(a: DeviceFloatCoords, b: DeviceFloatCoords) -> DeviceFloatCoords {
    DeviceFloatCoords {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

pub fn device_float_average(a: DeviceFloatCoords, b: DeviceFloatCoords) -> DeviceFloatCoords {
    DeviceFloatCoords {
        x: (a.x + b.x) / 2.0,
        y: (a.y + b.y) / 2.0,
    }
}

pub fn device_float_is_zero(coords: DeviceFloatCoords) -> bool {
    coords.x == 0.0 && coords.y == 0.0
}

pub fn normalized_length(norm: NormalizedCoords) -> f64 {
    norm.x.hypot(norm.y)
}

pub fn normalized_is_zero(norm: NormalizedCoords) -> bool {
    norm.x == 0.0 && norm.y == 0.0
}

pub fn length_in_mm(mm: PhysCoords) -> f64 {
    mm.x.hypot(mm.y)
}

pub const N: u32 = 1 << 0;
pub const NE: u32 = 1 << 1;
pub const E: u32 = 1 << 2;
pub const SE: u32 = 1 << 3;
pub const S: u32 = 1 << 4;
pub const SW: u32 = 1 << 5;
pub const W: u32 = 1 << 6;
pub const NW: u32 = 1 << 7;
pub const UNDEFINED_DIRECTION: u32 = 0xff;

pub fn xy_get_direction(x: f64, y: f64) -> u32 {
    let mut dir = UNDEFINED_DIRECTION;

    if x.abs() < 2.0 && y.abs() < 2.0 {
        if x > 0.0 && y > 0.0 {
            dir = S | SE | E;
        } else if x > 0.0 && y < 0.0 {
            dir = N | NE | E;
        } else if x < 0.0 && y > 0.0 {
            dir = S | SW | W;
        } else if x < 0.0 && y < 0.0 {
            dir = N | NW | W;
        } else if x > 0.0 {
            dir = NE | E | SE;
        } else if x < 0.0 {
            dir = NW | W | SW;
        } else if y > 0.0 {
            dir = SE | S | SW;
        } else if y < 0.0 {
            dir = NE | N | NW;
        }
    } else {
        // Calculate r within the interval  [0 to 8)
        //
        // r = [0 .. 2π] where 0 is North
        // d_f = r / 2π  ([0 .. 1))
        // d_8 = 8 * d_f
        let mut r = y.atan2(x);
        r = (r + 2.5 * std::f64::consts::PI) % (2.0 * std::f64::consts::PI);
        r *= 4.0 * std::f64::consts::FRAC_1_PI;

        // Mark one or two close enough octants
        let d1 = (r + 0.9) as i32 % 8;
        let d2 = (r + 0.1) as i32 % 8;

        dir = (1 << d1) | (1 << d2);
    }

    dir
}

pub fn phys_get_direction(mm: PhysCoords) -> u32 {
    xy_get_direction(mm.x, mm.y)
}

pub fn device_float_get_direction(coords: DeviceFloatCoords) -> u32 {
    xy_get_direction(coords.x, coords.y)
}

pub fn point_in_rect(point: &DeviceCoords, rect: &DeviceCoordRect) -> bool {
    point.x >= rect.x && point.x < rect.x + rect.w && point.y >= rect.y && point.y < rect.y + rect.h
}
