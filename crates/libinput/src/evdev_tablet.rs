// Ported from libinput 1.31.3 (MIT):
//   src/evdev-tablet.h
//   src/evdev-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the accel config with the profile hooks overridden is `NoProfileAccelConfig` (shared with the totem).
// PORT: libwacom is read by the `libwacom` module (its data files, no C library): `WacomDevice` answers
// PORT: `is_reversible`, the integration flags and the AES styli of `tablet_init`, and `WacomStylus` the buttons,
// PORT: axes and eraser of a tool. Without data files every `HAVE_LIBWACOM` branch behaves as upstream does
// PORT: without libwacom (display tablet, not AES, reversible, tools take what the tablet has).
// PORT: `struct tablet_dispatch` is `TabletDispatch`, shared as `Sp<TabletDispatch>`; its plain data
// PORT: lives in `state: Mut<TabletState>`. The dispatch vtable (`tablet_interface`) is the
// PORT: `EvdevDispatch` impl of `TabletDispatch`, which forwards to the inherent methods `process`,
// PORT: `suspend`, `remove`, `destroy`, `device_added`, `device_removed`, `post_added`, `left_handed_toggled`.
// PORT: everything this file reads from `struct evdev_device` or libevdev (`device->evdev`,
// PORT: `device->left_handed`, `device->pointer.filter`, ...) goes through the `EvdevHost` trait,
// PORT: implemented for `EvdevDevice` in this file (shared with the pad and totem files).
// PORT: `evdev_tablet_create` returns `Sp::null()` where upstream returns NULL.

use crate::evdev::{
    EvdevAccelConfig, EvdevArbitrationState, EvdevDevice, EvdevDispatch, EvdevDispatchSendevents,
    EvdevDispatchType, evdev_verify_dispatch_type,
};
use crate::evdev_frame::{
    EVDEV_ABS_DISTANCE, EVDEV_ABS_MISC, EVDEV_ABS_PRESSURE, EVDEV_ABS_RX, EVDEV_ABS_RY,
    EVDEV_ABS_RZ, EVDEV_ABS_THROTTLE, EVDEV_ABS_TILT_X, EVDEV_ABS_TILT_Y, EVDEV_ABS_WHEEL,
    EVDEV_ABS_X, EVDEV_ABS_Y, EVDEV_ABS_Z, EVDEV_BTN_BACK, EVDEV_BTN_EXTRA, EVDEV_BTN_FORWARD,
    EVDEV_BTN_LEFT, EVDEV_BTN_MIDDLE, EVDEV_BTN_RIGHT, EVDEV_BTN_SIDE, EVDEV_BTN_STYLUS,
    EVDEV_BTN_STYLUS2, EVDEV_BTN_STYLUS3, EVDEV_BTN_TASK, EVDEV_BTN_TOOL_AIRBRUSH,
    EVDEV_BTN_TOOL_BRUSH, EVDEV_BTN_TOOL_FINGER, EVDEV_BTN_TOOL_LENS, EVDEV_BTN_TOOL_MOUSE,
    EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_PENCIL, EVDEV_BTN_TOOL_RUBBER, EVDEV_BTN_TOUCH,
    EVDEV_MSC_SCAN, EVDEV_MSC_SERIAL, EVDEV_REL_WHEEL, EvdevEvent, EvdevFrame, EvdevUsage,
    evdev_event_get_code_name, evdev_event_get_type_name, evdev_event_type, evdev_frame_get_events,
    evdev_usage_as_uint32_t, evdev_usage_code, evdev_usage_code_name, evdev_usage_enum,
};
use crate::libinput::{
    HTTP_DOC_LINK, LibinputButtonState, LibinputConfigAccelProfile, LibinputConfigAreaRectangle,
    LibinputConfigEraserButtonMode, LibinputConfigStatus, LibinputTabletToolProximityState,
    LibinputTabletToolTipState, LibinputTabletToolType, libinput_device_get_device_group,
    libinput_device_get_quirks, libinput_tablet_tool_get_type, libinput_tablet_tool_has_button,
    tablet_notify_axis, tablet_notify_button, tablet_notify_proximity, tablet_notify_tip,
};
use crate::libinput_plugin_system::libinput_plugin_system_notify_tablet_tool_configured;
use crate::libinput_private::{
    ButtonCode, ConfigAccel, ConfigArea, DeviceCoords, DeviceFloatCoords,
    LIBINPUT_TABLET_TOOL_AXIS_MAX, LibinputConfigAccel, LibinputDeviceGroup, LibinputTabletTool,
    LibinputTabletToolAxis as Axis, LibinputTabletToolConfig, LibinputTabletToolEraserButton,
    LibinputTabletToolPressure, LibinputTabletToolPressureThreshold, NormalizedCoords,
    NormalizedRange, PressureHeuristicState, PressureOffset, TABLET_TOOL_AXIS_BYTES,
    TABLET_TOOL_BUTTON_BYTES, TabletAxes, TabletToolConfigEraserButton,
    TabletToolConfigPressureRange, Threshold, pressure_offset_as_double,
    pressure_offset_from_absinfo, pressure_offset_from_double, pressure_offset_to_absinfo,
};
use crate::libinput_private::{Libinput, PhysCoords, PhysRect};
use crate::libwacom::{
    AES_STYLUS_ID, WACOM_AXIS_TYPE_DISTANCE, WACOM_AXIS_TYPE_PRESSURE, WACOM_AXIS_TYPE_ROTATION_Z,
    WACOM_AXIS_TYPE_SLIDER, WACOM_AXIS_TYPE_TILT, WacomDatabase, WacomDevice, WacomEraserType,
    WacomStylus, WacomStylusType,
};
use crate::quirks::{Quirk, quirks_get_bool, quirks_get_range};
use crate::timer::libinput_now;
use crate::util_bits::{
    Bitmask, bit, bit_is_set, bitmask_all, bitmask_from_masks, bitmask_from_u32, bitmask_is_empty,
    bitmask_new, clear_bit, set_bit,
};
use crate::util_input_event::{
    InputAbsinfo, absinfo_normalize, absinfo_normalize_value, absinfo_range,
};
use crate::util_matrix::rad2deg;
use crate::util_time::Usec;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, dynamic_pointer_cast, make_shared};
use hyperwm_utils::{impl_castable, upcast};
use std::rc::Rc;

// Kernel input uapi numbers used throughout the tablet code (an ABI, not code).
pub const EV_SYN: u32 = 0x00;
pub const EV_KEY: u32 = 0x01;
pub const EV_REL: u32 = 0x02;
pub const EV_ABS: u32 = 0x03;
pub const EV_MSC: u32 = 0x04;
pub const EV_LED: u32 = 0x11;
pub const ABS_X: u32 = 0x00;
pub const ABS_Y: u32 = 0x01;
pub const ABS_Z: u32 = 0x02;
pub const ABS_RX: u32 = 0x03;
pub const ABS_RY: u32 = 0x04;
pub const ABS_RZ: u32 = 0x05;
pub const ABS_THROTTLE: u32 = 0x06;
pub const ABS_WHEEL: u32 = 0x08;
pub const ABS_PRESSURE: u32 = 0x18;
pub const ABS_DISTANCE: u32 = 0x19;
pub const ABS_TILT_X: u32 = 0x1a;
pub const ABS_TILT_Y: u32 = 0x1b;
pub const ABS_MISC: u32 = 0x28;
pub const ABS_MT_TOUCH_MAJOR: u32 = 0x30;
pub const ABS_MT_TOUCH_MINOR: u32 = 0x31;
pub const REL_WHEEL: u32 = 0x08;
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;
pub const BTN_TOOL_PEN: u32 = 0x140;
pub const BTN_TOOL_RUBBER: u32 = 0x141;
pub const BTN_TOOL_BRUSH: u32 = 0x142;
pub const BTN_TOOL_PENCIL: u32 = 0x143;
pub const BTN_TOOL_AIRBRUSH: u32 = 0x144;
pub const BTN_TOOL_MOUSE: u32 = 0x146;
pub const BTN_TOOL_LENS: u32 = 0x147;
pub const BTN_STYLUS: u32 = 0x14b;
pub const BTN_STYLUS2: u32 = 0x14c;
pub const BTN_STYLUS3: u32 = 0x149;
pub const INPUT_PROP_DIRECT: u32 = 0x01;
/// `VENDOR_ID_WACOM`
pub const VENDOR_ID_WACOM: u32 = 0x56a;

pub const LIBINPUT_TABLET_TOOL_AXIS_NONE: u32 = 0;
pub const LIBINPUT_TABLET_TOOL_TYPE_MAX: u32 = LibinputTabletToolType::Lens as u32;
pub const TABLET_HISTORY_LENGTH: usize = 4;

// enum tablet_status
pub const TABLET_NONE: u32 = 0;
pub const TABLET_AXES_UPDATED: u32 = bit(0);
pub const TABLET_BUTTONS_PRESSED: u32 = bit(1);
pub const TABLET_BUTTONS_DOWN: u32 = bit(2);
pub const TABLET_BUTTONS_RELEASED: u32 = bit(3);
pub const TABLET_TOOL_UPDATED: u32 = bit(4);
pub const TABLET_TOOL_IN_CONTACT: u32 = bit(5);
pub const TABLET_TOOL_LEAVING_PROXIMITY: u32 = bit(6);
pub const TABLET_TOOL_OUT_OF_PROXIMITY: u32 = bit(7);
pub const TABLET_TOOL_ENTERING_PROXIMITY: u32 = bit(8);
pub const TABLET_TOOL_ENTERING_CONTACT: u32 = bit(9);
pub const TABLET_TOOL_LEAVING_CONTACT: u32 = bit(10);
pub const TABLET_TOOL_OUT_OF_RANGE: u32 = bit(11);
pub const TABLET_TOOL_OUTSIDE_AREA: u32 = bit(12);

/// `NCHARS(KEY_CNT)`
pub const BUTTON_STATE_BYTES: usize = crate::libinput_private::KEY_CNT.div_ceil(8);

/// `Wp::lock` as an `Option` (`if (ptr)` on the upstream pointer).
pub trait WpTryLock<T> {
    fn try_lock_sp(&self) -> Option<Sp<T>>;
}

impl<T> WpTryLock<T> for Wp<T> {
    fn try_lock_sp(&self) -> Option<Sp<T>> {
        let sp = self.lock();
        if sp.valid() { Some(sp) } else { None }
    }
}

/// What the tablet, pad and totem code read from and call on `struct evdev_device`, its libevdev
/// handle and the neighbouring dispatches. Implemented for `EvdevDevice` below.
pub trait EvdevHost {
    // --- libevdev (`device->evdev`) ---
    fn ev_has_event_code(&self, type_: u32, code: u32) -> bool;
    fn ev_get_abs_info(&self, code: u32) -> Option<InputAbsinfo>;
    fn ev_set_abs_info(&self, code: u32, abs: &InputAbsinfo);
    fn ev_disable_event_code(&self, type_: u32, code: u32);
    fn ev_enable_event_code(&self, type_: u32, code: u32);
    fn ev_has_property(&self, prop: u32) -> bool;
    /// `libevdev_fetch_event_value`
    fn ev_fetch_event_value(&self, type_: u32, code: u32) -> Option<i32>;
    /// `libevdev_get_event_value`
    fn ev_get_event_value(&self, type_: u32, code: u32) -> i32;
    fn ev_get_slot_value(&self, slot: u32, code: u32) -> i32;
    fn ev_get_num_slots(&self) -> i32;
    fn ev_get_current_slot(&self) -> i32;
    // --- struct evdev_device ---
    fn dev_name(&self) -> String;
    fn dev_is_virtual(&self) -> bool;
    fn dev_id_vendor(&self) -> u32;
    fn dev_get_size(&self) -> Option<(f64, f64)>;
    fn dev_left_handed_enabled(&self) -> bool;
    fn dev_left_handed_want_enabled(&self) -> bool;
    fn dev_set_left_handed_enabled(&self, enabled: bool);
    fn dev_wheel_click_angle_x(&self) -> f64;
    fn dev_is_external_touchpad(&self) -> bool;
    fn dev_has_touch_capability(&self) -> bool;
    fn dev_has_pointer_capability(&self) -> bool;
    fn dev_transform_absolute(&self, point: &mut DeviceCoords);
    fn dev_units_to_mm(&self, point: &DeviceCoords) -> PhysCoords;
    /// `device->pointer.filter`: `filter_dispatch(filter, unaccelerated, tool, time)`.
    fn dev_filter_dispatch(
        &self,
        unaccelerated: &DeviceFloatCoords,
        tool: &Sp<LibinputTabletTool>,
        time: Usec,
    ) -> NormalizedCoords;
    /// `create_pointer_accelerator_filter_tablet` + `evdev_device_init_pointer_acceleration`;
    /// returns -1 on failure. The caller's accel profile hooks are overridden by the
    /// `tablet_accel_config_*` functions of this file.
    fn dev_init_tablet_accel(&self, x_resolution: i32, y_resolution: i32) -> i32;
    /// `evdev_init_calibration(device, &tablet->calibration)`
    fn dev_init_calibration(&self);
    /// `evdev_init_sendevents(device, &tablet->base)`
    fn dev_init_sendevents(&self, dispatch: &dyn EvdevDispatch);
    /// `evdev_init_left_handed(device, tablet_change_to_left_handed)`
    fn dev_init_left_handed(&self, change: fn(&EvdevDevice));
    // --- the dispatch of this device and of other devices ---
    /// `tablet_dispatch(device->dispatch)`
    fn tablet_dispatch(&self) -> Sp<TabletDispatch>;
    /// `(struct pad_dispatch *)device->dispatch`
    fn pad_dispatch(&self) -> Sp<crate::evdev_tablet_pad::PadDispatch>;
    /// `device->seat_caps & EVDEV_DEVICE_TABLET_PAD`
    fn dev_seat_cap_tablet_pad(&self) -> bool;
    /// `dispatch->interface->touch_arbitration_toggle` of `device->dispatch` (if set).
    fn dispatch_touch_arbitration_toggle(
        &self,
        which: EvdevArbitrationState,
        rect: Option<&PhysRect>,
        now: Usec,
    );
    /// `dispatch->interface->touch_arbitration_update_rect` of `device->dispatch` (if set).
    fn dispatch_touch_arbitration_update_rect(&self, rect: &PhysRect, now: Usec);
    /// `dispatch->interface->left_handed_toggle` of `device->dispatch` (if set).
    fn dispatch_left_handed_toggle(&self, enabled: bool);
}

impl EvdevHost for EvdevDevice {
    fn ev_has_event_code(&self, type_: u32, code: u32) -> bool {
        self.evdev
            .borrow()
            .has_event_code(type_ as u16, code as u16)
    }
    fn ev_get_abs_info(&self, code: u32) -> Option<InputAbsinfo> {
        self.evdev.borrow().get_abs_info(code as u16).copied()
    }
    fn ev_set_abs_info(&self, code: u32, abs: &InputAbsinfo) {
        self.evdev.borrow_mut().set_abs_info(code as u16, abs);
    }
    fn ev_disable_event_code(&self, type_: u32, code: u32) {
        let _ = self
            .evdev
            .borrow_mut()
            .disable_event_code(type_ as u16, code as u16);
    }
    fn ev_enable_event_code(&self, type_: u32, code: u32) {
        let _ = self
            .evdev
            .borrow_mut()
            .enable_event_code(type_ as u16, code as u16, None);
    }
    fn ev_has_property(&self, prop: u32) -> bool {
        self.evdev.borrow().has_property(prop as u16)
    }
    fn ev_fetch_event_value(&self, type_: u32, code: u32) -> Option<i32> {
        self.evdev
            .borrow()
            .fetch_event_value(type_ as u16, code as u16)
    }
    fn ev_get_event_value(&self, type_: u32, code: u32) -> i32 {
        self.evdev
            .borrow()
            .get_event_value(type_ as u16, code as u16)
    }
    fn ev_get_slot_value(&self, slot: u32, code: u32) -> i32 {
        self.evdev.borrow().get_slot_value(slot, code as u16)
    }
    fn ev_get_num_slots(&self) -> i32 {
        self.evdev.borrow().get_num_slots()
    }
    fn ev_get_current_slot(&self) -> i32 {
        self.evdev.borrow().get_current_slot()
    }
    fn dev_name(&self) -> String {
        crate::evdev::evdev_device_get_name(self)
    }
    fn dev_is_virtual(&self) -> bool {
        crate::evdev::evdev_device_is_virtual(self)
    }
    fn dev_id_vendor(&self) -> u32 {
        crate::evdev::evdev_device_get_id_vendor(self)
    }
    fn dev_get_size(&self) -> Option<(f64, f64)> {
        crate::evdev::evdev_device_get_size(self)
    }
    fn dev_left_handed_enabled(&self) -> bool {
        self.left_handed.borrow().enabled
    }
    fn dev_left_handed_want_enabled(&self) -> bool {
        self.left_handed.borrow().want_enabled
    }
    fn dev_set_left_handed_enabled(&self, enabled: bool) {
        self.left_handed.borrow_mut().enabled = enabled;
    }
    fn dev_wheel_click_angle_x(&self) -> f64 {
        self.scroll.borrow().wheel_click_angle.x
    }
    fn dev_is_external_touchpad(&self) -> bool {
        self.tags.get() & crate::evdev::EVDEV_TAG_EXTERNAL_TOUCHPAD != 0
    }
    fn dev_has_touch_capability(&self) -> bool {
        crate::evdev::evdev_device_has_capability(
            self,
            crate::libinput::LibinputDeviceCapability::Touch,
        )
    }
    fn dev_has_pointer_capability(&self) -> bool {
        crate::evdev::evdev_device_has_capability(
            self,
            crate::libinput::LibinputDeviceCapability::Pointer,
        )
    }
    fn dev_transform_absolute(&self, point: &mut DeviceCoords) {
        crate::evdev::evdev_transform_absolute(self, point);
    }
    fn dev_units_to_mm(&self, point: &DeviceCoords) -> PhysCoords {
        crate::evdev::evdev_device_units_to_mm(self, point)
    }
    fn dev_filter_dispatch(
        &self,
        unaccelerated: &DeviceFloatCoords,
        tool: &Sp<LibinputTabletTool>,
        time: Usec,
    ) -> NormalizedCoords {
        let mut filter = self.pointer.filter.borrow_mut(); // leaf: the tablet filter is pure arithmetic
        match filter.as_mut() {
            Some(f) => crate::filter::filter_dispatch(&mut **f, unaccelerated, tool, time),
            None => NormalizedCoords::default(),
        }
    }
    fn dev_init_tablet_accel(&self, x_resolution: i32, y_resolution: i32) -> i32 {
        let filter = crate::filter_tablet::create_pointer_accelerator_filter_tablet(
            x_resolution,
            y_resolution,
        );

        crate::evdev::evdev_device_init_pointer_acceleration(self, filter);

        // we override the profile hooks for accel configuration with hooks
        // that don't allow selection of profiles
        self.base
            .config
            .accel
            .set(Some(Rc::new(NoProfileAccelConfig)));

        0
    }
    fn dev_init_calibration(&self) {
        crate::evdev::evdev_init_calibration(self);
    }
    fn dev_init_sendevents(&self, dispatch: &dyn EvdevDispatch) {
        crate::evdev::evdev_init_sendevents(self, dispatch);
    }
    fn dev_init_left_handed(&self, change: fn(&EvdevDevice)) {
        crate::evdev::evdev_init_left_handed(self, change);
    }
    fn tablet_dispatch(&self) -> Sp<TabletDispatch> {
        let d = self.dispatch.get();
        evdev_verify_dispatch_type(&*d, EvdevDispatchType::Tablet);
        dynamic_pointer_cast::<TabletDispatch, _>(&d)
    }
    fn pad_dispatch(&self) -> Sp<crate::evdev_tablet_pad::PadDispatch> {
        let d = self.dispatch.get();
        evdev_verify_dispatch_type(&*d, EvdevDispatchType::TabletPad);
        dynamic_pointer_cast::<crate::evdev_tablet_pad::PadDispatch, _>(&d)
    }
    fn dev_seat_cap_tablet_pad(&self) -> bool {
        self.seat_caps.get() & crate::evdev::EVDEV_DEVICE_TABLET_PAD != 0
    }
    fn dispatch_touch_arbitration_toggle(
        &self,
        which: EvdevArbitrationState,
        rect: Option<&PhysRect>,
        now: Usec,
    ) {
        let dispatch = self.dispatch.get();
        if dispatch.has_touch_arbitration_toggle() {
            dispatch.touch_arbitration_toggle(self, which, rect, now);
        }
    }
    fn dispatch_touch_arbitration_update_rect(&self, rect: &PhysRect, now: Usec) {
        let dispatch = self.dispatch.get();
        if dispatch.has_touch_arbitration_update_rect() {
            dispatch.touch_arbitration_update_rect(self, rect, now);
        }
    }
    fn dispatch_left_handed_toggle(&self, enabled: bool) {
        let dispatch = self.dispatch.get();
        if dispatch.has_left_handed_toggle() {
            dispatch.left_handed_toggle(self, enabled);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notify {
    DontNotify,
    DoNotify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonState {
    pub bits: [u8; BUTTON_STATE_BYTES],
}

impl Default for ButtonState {
    fn default() -> Self {
        ButtonState {
            bits: [0; BUTTON_STATE_BYTES],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TabletHistory {
    pub index: u32,
    pub count: u32,
    pub samples: [TabletAxes; TABLET_HISTORY_LENGTH],
    pub size: usize,
}

impl Default for TabletHistory {
    fn default() -> Self {
        TabletHistory {
            index: 0,
            count: 0,
            samples: [TabletAxes::default(); TABLET_HISTORY_LENGTH],
            size: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CurrentTool {
    /// `LIBINPUT_TOOL_NONE` is `None`.
    pub type_: Option<LibinputTabletToolType>,
    pub id: u32,
    pub serial: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TabletArea {
    pub rect: LibinputConfigAreaRectangle,
    pub want_rect: LibinputConfigAreaRectangle,
    pub x: InputAbsinfo,
    pub y: InputAbsinfo,
}

#[derive(Clone, Default)]
pub struct TabletRotation {
    /// The device locked for rotation
    pub touch_device: Wp<EvdevDevice>,
    /// Last known left-handed state of the touchpad
    pub touch_device_left_handed_state: bool,
    pub rotate: bool,
    pub want_rotate: bool,
}

/// The plain data of `struct tablet_dispatch`.
pub struct TabletState {
    pub status: u32,
    pub changed_axes: [u8; TABLET_TOOL_AXIS_BYTES],
    /// for assembling the current state
    pub axes: TabletAxes,
    pub last_smooth_point: DeviceCoords,
    pub history: TabletHistory,
    pub axis_caps: [u8; TABLET_TOOL_AXIS_BYTES],
    pub current_value: [i32; LIBINPUT_TABLET_TOOL_AXIS_MAX as usize + 1],
    pub prev_value: [i32; LIBINPUT_TABLET_TOOL_AXIS_MAX as usize + 1],
    pub button_state: ButtonState,
    pub prev_button_state: ButtonState,
    pub tool_state: u32,
    pub prev_tool_state: u32,
    pub current_tool: CurrentTool,
    pub cursor_proximity_threshold: u32,
    pub area: TabletArea,
    /// The paired touch device on devices with both pen & touch
    pub touch_device: Wp<EvdevDevice>,
    pub arbitration: EvdevArbitrationState,
    pub rotation: TabletRotation,
}

impl Default for TabletState {
    fn default() -> Self {
        TabletState {
            status: TABLET_NONE,
            changed_axes: [0; TABLET_TOOL_AXIS_BYTES],
            axes: TabletAxes::default(),
            last_smooth_point: DeviceCoords::default(),
            history: TabletHistory::default(),
            axis_caps: [0; TABLET_TOOL_AXIS_BYTES],
            current_value: [0; LIBINPUT_TABLET_TOOL_AXIS_MAX as usize + 1],
            prev_value: [0; LIBINPUT_TABLET_TOOL_AXIS_MAX as usize + 1],
            button_state: ButtonState::default(),
            prev_button_state: ButtonState::default(),
            tool_state: 0,
            prev_tool_state: 0,
            current_tool: CurrentTool::default(),
            cursor_proximity_threshold: 0,
            area: TabletArea::default(),
            touch_device: Wp::default(),
            arbitration: EvdevArbitrationState::NotActive,
            rotation: TabletRotation::default(),
        }
    }
}

/// `struct tablet_dispatch`
pub struct TabletDispatch {
    pub device: Wp<EvdevDevice>,
    /// incremental ID
    pub tablet_id: u32,
    pub state: Mut<TabletState>,
    /// Only used for tablets that don't report serial numbers
    pub tool_list: Mut<Vec<Sp<LibinputTabletTool>>>,
    /// `base.sendevents`
    pub sendevents: EvdevDispatchSendevents,
}

impl Object for TabletDispatch {}
impl_castable!(TabletDispatch: dyn EvdevDispatch);

impl EvdevDispatch for TabletDispatch {
    fn dispatch_type(&self) -> EvdevDispatchType {
        EvdevDispatchType::Tablet
    }
    fn sendevents(&self) -> &EvdevDispatchSendevents {
        &self.sendevents
    }
    fn process(&self, device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
        TabletDispatch::process(self, device, frame, time);
    }
    fn suspend(&self, device: &EvdevDevice) {
        TabletDispatch::suspend(self, device);
    }
    fn remove(&self) {
        // PORT: `tablet_remove(dispatch)` only needs the device through `tablet->device`.
        if let Some(device) = self.device.try_pin() {
            TabletDispatch::remove(self, &device);
        }
    }
    fn destroy(&self) {
        TabletDispatch::destroy(self);
    }
    fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        TabletDispatch::device_added(self, device, added_device);
    }
    fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        TabletDispatch::device_removed(self, device, removed_device);
    }
    fn post_added(&self, device: &EvdevDevice) {
        TabletDispatch::post_added(self, device);
    }
    fn has_left_handed_toggle(&self) -> bool {
        true
    }
    fn left_handed_toggle(&self, device: &EvdevDevice, left_handed_enabled: bool) {
        TabletDispatch::left_handed_toggled(self, device, left_handed_enabled);
    }
}

pub fn evdev_usage_to_axis(usage: EvdevUsage) -> u32 {
    match evdev_usage_enum(usage) {
        EVDEV_ABS_X => Axis::X as u32,
        EVDEV_ABS_Y => Axis::Y as u32,
        EVDEV_ABS_Z => Axis::RotationZ as u32,
        EVDEV_ABS_DISTANCE => Axis::Distance as u32,
        EVDEV_ABS_PRESSURE => Axis::Pressure as u32,
        EVDEV_ABS_TILT_X => Axis::TiltX as u32,
        EVDEV_ABS_TILT_Y => Axis::TiltY as u32,
        EVDEV_ABS_WHEEL => Axis::Slider as u32,
        EVDEV_REL_WHEEL => Axis::RelWheel as u32,
        _ => LIBINPUT_TABLET_TOOL_AXIS_NONE,
    }
}

pub fn axis_to_evcode(axis: Axis) -> u32 {
    match axis {
        Axis::X => ABS_X,
        Axis::Y => ABS_Y,
        Axis::Distance => ABS_DISTANCE,
        Axis::Pressure => ABS_PRESSURE,
        Axis::TiltX => ABS_TILT_X,
        Axis::TiltY => ABS_TILT_Y,
        Axis::RotationZ => ABS_Z,
        Axis::Slider => ABS_WHEEL,
        Axis::SizeMajor => ABS_MT_TOUCH_MAJOR,
        Axis::SizeMinor => ABS_MT_TOUCH_MINOR,
        Axis::RelWheel => std::process::abort(),
    }
}

pub fn axis_from_u32(axis: u32) -> Axis {
    match axis {
        1 => Axis::X,
        2 => Axis::Y,
        3 => Axis::Distance,
        4 => Axis::Pressure,
        5 => Axis::TiltX,
        6 => Axis::TiltY,
        7 => Axis::RotationZ,
        8 => Axis::Slider,
        9 => Axis::RelWheel,
        10 => Axis::SizeMajor,
        11 => Axis::SizeMinor,
        _ => std::process::abort(),
    }
}

pub fn tablet_tool_to_evcode(type_: LibinputTabletToolType) -> u32 {
    match type_ {
        LibinputTabletToolType::Pen => BTN_TOOL_PEN,
        LibinputTabletToolType::Eraser => BTN_TOOL_RUBBER,
        LibinputTabletToolType::Brush => BTN_TOOL_BRUSH,
        LibinputTabletToolType::Pencil => BTN_TOOL_PENCIL,
        LibinputTabletToolType::Airbrush => BTN_TOOL_AIRBRUSH,
        LibinputTabletToolType::Mouse => BTN_TOOL_MOUSE,
        LibinputTabletToolType::Lens => BTN_TOOL_LENS,
        LibinputTabletToolType::Totem => std::process::abort(),
    }
}

pub fn tablet_tool_type_to_string(type_: LibinputTabletToolType) -> &'static str {
    match type_ {
        LibinputTabletToolType::Pen => "pen",
        LibinputTabletToolType::Eraser => "eraser",
        LibinputTabletToolType::Brush => "brush",
        LibinputTabletToolType::Pencil => "pencil",
        LibinputTabletToolType::Airbrush => "airbrush",
        LibinputTabletToolType::Mouse => "mouse",
        LibinputTabletToolType::Lens => "lens",
        LibinputTabletToolType::Totem => std::process::abort(),
    }
}

/// `enum libinput_tablet_tool_type` from its numeric value (`LIBINPUT_TOOL_NONE` is 0).
pub fn tool_type_from_u32(v: u32) -> Option<LibinputTabletToolType> {
    match v {
        1 => Some(LibinputTabletToolType::Pen),
        2 => Some(LibinputTabletToolType::Eraser),
        3 => Some(LibinputTabletToolType::Brush),
        4 => Some(LibinputTabletToolType::Pencil),
        5 => Some(LibinputTabletToolType::Airbrush),
        6 => Some(LibinputTabletToolType::Mouse),
        7 => Some(LibinputTabletToolType::Lens),
        8 => Some(LibinputTabletToolType::Totem),
        _ => None,
    }
}

fn tablet_libinput_context(device: &EvdevDevice) -> hyperwm_utils::memory::Pinned<Libinput> {
    // PORT: pin() instead of lock(): the context is still reachable while it is being destroyed (devices are suspended and removed then)
    crate::evdev::evdev_libinput_context(device)
}

fn tablet_get_pressed_buttons(state: &TabletState) -> ButtonState {
    let mut buttons = ButtonState::default();
    for i in 0..buttons.bits.len() {
        buttons.bits[i] = state.button_state.bits[i] & !state.prev_button_state.bits[i];
    }
    buttons
}

fn tablet_get_released_buttons(state: &TabletState) -> ButtonState {
    let mut buttons = ButtonState::default();
    for i in 0..buttons.bits.len() {
        buttons.bits[i] = state.prev_button_state.bits[i] & !state.button_state.bits[i];
    }
    buttons
}

/// Merge the previous state with the current one so all buttons look like
/// they just got pressed in this frame
fn tablet_force_button_presses(state: &mut TabletState) {
    for i in 0..state.button_state.bits.len() {
        state.button_state.bits[i] |= state.prev_button_state.bits[i];
        state.prev_button_state.bits[i] = 0;
    }
}

fn tablet_history_push(state: &mut TabletState, axes: &TabletAxes) {
    let size = state.history.size;
    let index = (state.history.index + 1) % size as u32;

    state.history.samples[index as usize] = *axes;
    state.history.index = index;
    state.history.count = (state.history.count + 1).min(size as u32);

    if (state.history.count as usize) < size {
        tablet_history_push(state, axes);
    }
}

/// Return a previous axis state, where index of 0 means "most recent", 1 is
/// "one before most recent", etc.
fn tablet_history_get(state: &TabletState, index: usize) -> TabletAxes {
    let sz = state.history.size;

    assert!(index < sz);
    assert!(index < state.history.count as usize);

    let index = (state.history.index as usize + sz - index) % sz;
    state.history.samples[index]
}

fn axis_range_percentage(a: &InputAbsinfo, percent: f64) -> i32 {
    ((a.maximum - a.minimum) as f64 * percent / 100.0 + a.minimum as f64) as i32
}

impl TabletDispatch {
    fn has_status(&self, s: u32) -> bool {
        self.state.borrow().status & s != 0
    }

    fn set_status(&self, s: u32) {
        self.state.borrow_mut().status |= s;
    }

    fn unset_status(&self, s: u32) {
        self.state.borrow_mut().status &= !s;
    }

    fn reset_changed_axes(&self) {
        self.state.borrow_mut().changed_axes = [0; TABLET_TOOL_AXIS_BYTES];
    }

    fn changed(&self, axis: Axis) -> bool {
        bit_is_set(&self.state.borrow().changed_axes, axis as usize)
    }

    fn device_has_axis(&self, device: &EvdevDevice, axis: Axis) -> bool {
        if axis == Axis::RotationZ {
            let mut has_axis = device.ev_has_event_code(EV_KEY, BTN_TOOL_MOUSE)
                && device.ev_has_event_code(EV_ABS, ABS_TILT_X)
                && device.ev_has_event_code(EV_ABS, ABS_TILT_Y);
            let code = axis_to_evcode(axis);
            has_axis |= device.ev_has_event_code(EV_ABS, code);
            has_axis
        } else if axis == Axis::RelWheel {
            device.ev_has_event_code(EV_REL, REL_WHEEL)
        } else {
            let code = axis_to_evcode(axis);
            device.ev_has_event_code(EV_ABS, code)
        }
    }

    fn filter_axis_fuzz(&self, device: &EvdevDevice, e: &EvdevEvent, axis: u32) -> bool {
        let previous = self.state.borrow().prev_value[axis as usize];
        let current = e.value;
        let delta = previous - current;

        let mut fuzz = device
            .ev_get_abs_info(evdev_usage_code(e.usage) as u32)
            .map(|a| a.fuzz)
            .unwrap_or(0);

        // ABS_DISTANCE doesn't have have fuzz set and causes continuous
        // updates for the cursor/lens tools. Add a minimum fuzz of 2, same
        // as the xf86-input-wacom driver
        if evdev_usage_enum(e.usage) == EVDEV_ABS_DISTANCE {
            fuzz = fuzz.max(2);
        }

        delta.abs() <= fuzz
    }

    fn process_absolute(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        match evdev_usage_enum(e.usage) {
            EVDEV_ABS_X | EVDEV_ABS_Y | EVDEV_ABS_Z | EVDEV_ABS_PRESSURE | EVDEV_ABS_TILT_X
            | EVDEV_ABS_TILT_Y | EVDEV_ABS_DISTANCE | EVDEV_ABS_WHEEL => {
                let axis = evdev_usage_to_axis(e.usage);
                if axis == LIBINPUT_TABLET_TOOL_AXIS_NONE {
                    crate::evdev_log_bug_libinput!(
                        device,
                        "Invalid ABS event code {:#x}\n",
                        evdev_usage_as_uint32_t(e.usage)
                    );
                    return;
                }

                {
                    let mut st = self.state.borrow_mut();
                    st.prev_value[axis as usize] = st.current_value[axis as usize];
                }
                if self.filter_axis_fuzz(device, e, axis) {
                    return;
                }

                let mut st = self.state.borrow_mut();
                st.current_value[axis as usize] = e.value;
                set_bit(&mut st.changed_axes, axis as usize);
                st.status |= TABLET_AXES_UPDATED;
            }
            // tool_id is the identifier for the tool we can use in libwacom
            // to identify it (if we have one anyway)
            EVDEV_ABS_MISC => {
                self.state.borrow_mut().current_tool.id = e.value as u32;
            }
            // Intuos 3 strip data. Should only happen on the Pad device, not on
            // the Pen device.
            // Only on the 4D mouse (Intuos2), obsolete
            // Only on the 4D mouse (Intuos2), obsolete.
            // The 24HD sends ABS_THROTTLE on the Pad device for the second
            // wheel but we shouldn't get here on kernel >= 3.17.
            EVDEV_ABS_RX | EVDEV_ABS_RY | EVDEV_ABS_RZ | EVDEV_ABS_THROTTLE => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled ABS event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
            _ => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled ABS event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    fn update_tool(&self, tool: LibinputTabletToolType, enabled: bool) {
        if enabled {
            let mut st = self.state.borrow_mut();
            st.current_tool.type_ = Some(tool);
            st.status |= TABLET_TOOL_ENTERING_PROXIMITY;
            st.status &= !TABLET_TOOL_OUT_OF_PROXIMITY;
        } else if !self.has_status(TABLET_TOOL_OUT_OF_PROXIMITY) {
            self.set_status(TABLET_TOOL_LEAVING_PROXIMITY);
        }
    }
}

fn normalize_slider(absinfo: &InputAbsinfo) -> f64 {
    absinfo_normalize(absinfo) * 2.0 - 1.0
}

fn normalize_distance(absinfo: &InputAbsinfo) -> f64 {
    absinfo_normalize(absinfo)
}

fn normalize_pressure(threshold: &LibinputTabletToolPressureThreshold, abs_value: i32) -> f64 {
    // Note: the upper threshold takes the offset into account so that
    //            |- 4% -|
    // min |------X------X-------------------------| max
    //            |      |
    //            |      + upper threshold / tip trigger
    //            +- offset and lower threshold
    //
    // The axis is scaled into the range [lower, max] so that the lower
    // threshold is 0 pressure.
    let mut abs = threshold.abs_pressure;
    abs.minimum = threshold.threshold.lower;

    absinfo_normalize_value(&abs, abs_value)
}

fn adjust_tilt(absinfo: &InputAbsinfo) -> f64 {
    let mut value = absinfo_normalize(absinfo);
    const WACOM_MAX_DEGREES: i32 = 64;

    // If resolution is nonzero, it's in units/radian. But require
    // a min/max less/greater than zero so we can assume 0 is the
    // center
    if absinfo.resolution != 0 && absinfo.maximum > 0 && absinfo.minimum < 0 {
        value = rad2deg(absinfo.value as f64 / absinfo.resolution as f64);
    } else {
        // Wacom supports physical [-64, 64] degrees, so map to that by
        // default. If other tablets have a different physical range or
        // nonzero physical offsets, they need extra treatment
        // here.
        // Map to the (-1, 1) range
        value = (value * 2.0) - 1.0;
        value *= WACOM_MAX_DEGREES as f64;
    }

    value
}

fn invert_axis(absinfo: &InputAbsinfo) -> i32 {
    absinfo.maximum - (absinfo.value - absinfo.minimum)
}

fn convert_to_degrees(absinfo: &InputAbsinfo, offset: f64) -> f64 {
    // range is [0, 360[, i.e. range + 1
    let value = (absinfo.value - absinfo.minimum) as f64 / absinfo_range(absinfo);

    (value * 360.0 + offset) % 360.0
}

impl TabletDispatch {
    fn convert_tilt_to_rotation(&self) {
        const OFFSET: i32 = 5;
        let mut st = self.state.borrow_mut();
        let mut angle = 0.0;

        // Wacom Intuos 4, 5, Pro mouse calculates rotation from the x/y tilt
        // values. The device has a 175 degree CCW hardware offset but since we use
        // atan2 the effective offset is just 5 degrees.
        let x = st.axes.tilt.x;
        let y = st.axes.tilt.y;

        // atan2 is CCW, we want CW -> negate x
        if x != 0.0 || y != 0.0 {
            angle = rad2deg((-x).atan2(y));
        }

        angle = (360.0 + angle - OFFSET as f64) % 360.0;

        st.axes.rotation = angle;
        set_bit(&mut st.changed_axes, Axis::RotationZ as usize);
    }

    fn normalize_wheel(&self, device: &EvdevDevice, value: i32) -> f64 {
        value as f64 * device.dev_wheel_click_angle_x()
    }

    fn is_inside_area(&self, point: &DeviceCoords, normalized_margin: f64) -> bool {
        let st = self.state.borrow();
        if st.area.rect.x1 == 0.0
            && st.area.rect.x2 == 1.0
            && st.area.rect.y1 == 0.0
            && st.area.rect.y2 == 1.0
        {
            return true;
        }

        assert!(normalized_margin > 0.0);
        assert!(normalized_margin <= 1.0);

        let xmargin = ((st.area.x.maximum - st.area.x.minimum) as f64 * normalized_margin) as i32;
        let ymargin = ((st.area.y.maximum - st.area.y.minimum) as f64 * normalized_margin) as i32;

        point.x >= st.area.x.minimum - xmargin
            && point.x <= st.area.x.maximum + xmargin
            && point.y >= st.area.y.minimum - ymargin
            && point.y <= st.area.y.maximum + ymargin
    }

    fn apply_tablet_area(&self, point: &mut DeviceCoords) {
        let st = self.state.borrow();
        if st.area.rect.x1 == 0.0
            && st.area.rect.x2 == 1.0
            && st.area.rect.y1 == 0.0
            && st.area.rect.y2 == 1.0
        {
            return;
        }

        // The point is somewhere on the tablet in device coordinates,
        // but we need it relative to the x/y offset.
        // So clip it first, then offset it to our area min/max.
        //
        // Right now we're just clipping, we don't completely
        // ignore events. What we should do is ignore events outside
        // altogether and generate prox in/out events when we actually
        // enter the area.
        point.x = point.x.min(st.area.x.maximum);
        point.y = point.y.min(st.area.y.maximum);

        point.x = point.x.max(st.area.x.minimum);
        point.y = point.y.max(st.area.y.minimum);
    }

    fn update_xy(&self, device: &EvdevDevice) {
        if !device.ev_has_event_code(EV_ABS, ABS_X) || !device.ev_has_event_code(EV_ABS, ABS_Y) {
            return;
        }

        if self.changed(Axis::X) || self.changed(Axis::Y) {
            let rotate = self.state.borrow().rotation.rotate;
            let absx = device.ev_get_abs_info(ABS_X).expect("ABS_X present");
            let absy = device.ev_get_abs_info(ABS_Y).expect("ABS_Y present");

            let mut point = DeviceCoords {
                x: if rotate {
                    invert_axis(&absx)
                } else {
                    absx.value
                },
                y: if rotate {
                    invert_axis(&absy)
                } else {
                    absy.value
                },
            };

            // calibration and area are currently mutually exclusive so
            // one of those is a noop
            device.dev_transform_absolute(&mut point);
            self.apply_tablet_area(&mut point);
            self.state.borrow_mut().axes.point = point;
        }
    }

    fn process_delta(
        &self,
        device: &EvdevDevice,
        tool: &Sp<LibinputTabletTool>,
        axes: &TabletAxes,
        time: Usec,
    ) -> NormalizedCoords {
        let zero = NormalizedCoords { x: 0.0, y: 0.0 };
        let mut delta = DeviceCoords { x: 0, y: 0 };

        {
            let mut st = self.state.borrow_mut();
            // When tool contact changes, we probably got a cursor jump. Don't
            // try to calculate a delta for that event
            if st.status & TABLET_TOOL_ENTERING_PROXIMITY == 0
                && st.status & TABLET_TOOL_ENTERING_CONTACT == 0
                && st.status & TABLET_TOOL_LEAVING_CONTACT == 0
                && (bit_is_set(&st.changed_axes, Axis::X as usize)
                    || bit_is_set(&st.changed_axes, Axis::Y as usize))
            {
                delta.x = axes.point.x - st.last_smooth_point.x;
                delta.y = axes.point.y - st.last_smooth_point.y;
            }

            if axes.point.x != st.last_smooth_point.x {
                set_bit(&mut st.changed_axes, Axis::X as usize);
            }
            if axes.point.y != st.last_smooth_point.y {
                set_bit(&mut st.changed_axes, Axis::Y as usize);
            }

            st.last_smooth_point = axes.point;
        }

        let accel = DeviceFloatCoords {
            x: 1.0 * delta.x as f64,
            y: 1.0 * delta.y as f64,
        };

        if accel.x == 0.0 && accel.y == 0.0 {
            return zero;
        }

        device.dev_filter_dispatch(&accel, tool, time)
    }

    fn update_pressure(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        let Some(abs) = device.ev_get_abs_info(ABS_PRESSURE) else {
            return;
        };

        if self.changed(Axis::Pressure) {
            let threshold = tool.pressure.borrow().threshold;
            self.state.borrow_mut().axes.pressure = normalize_pressure(&threshold, abs.value);
        }
    }

    fn update_distance(&self, device: &EvdevDevice) {
        if !device.ev_has_event_code(EV_ABS, ABS_DISTANCE) {
            return;
        }

        if self.changed(Axis::Distance) {
            let absinfo = device
                .ev_get_abs_info(ABS_DISTANCE)
                .expect("ABS_DISTANCE present");
            self.state.borrow_mut().axes.distance = normalize_distance(&absinfo);
        }
    }

    fn update_slider(&self, device: &EvdevDevice) {
        if !device.ev_has_event_code(EV_ABS, ABS_WHEEL) {
            return;
        }

        if self.changed(Axis::Slider) {
            let absinfo = device
                .ev_get_abs_info(ABS_WHEEL)
                .expect("ABS_WHEEL present");
            self.state.borrow_mut().axes.slider = normalize_slider(&absinfo);
        }
    }

    fn update_tilt(&self, device: &EvdevDevice) {
        if !device.ev_has_event_code(EV_ABS, ABS_TILT_X)
            || !device.ev_has_event_code(EV_ABS, ABS_TILT_Y)
        {
            return;
        }

        // mouse rotation resets tilt to 0 so always fetch both axes if
        // either has changed
        if self.changed(Axis::TiltX) || self.changed(Axis::TiltY) {
            let ax = device
                .ev_get_abs_info(ABS_TILT_X)
                .expect("ABS_TILT_X present");
            let ay = device
                .ev_get_abs_info(ABS_TILT_Y)
                .expect("ABS_TILT_Y present");
            let left_handed = device.dev_left_handed_enabled();

            let mut st = self.state.borrow_mut();
            st.axes.tilt.x = adjust_tilt(&ax);
            st.axes.tilt.y = adjust_tilt(&ay);

            if left_handed {
                st.axes.tilt.x *= -1.0;
                st.axes.tilt.y *= -1.0;
            }
        }
    }

    fn update_artpen_rotation(&self, device: &EvdevDevice) {
        if !device.ev_has_event_code(EV_ABS, ABS_Z) {
            return;
        }

        if self.changed(Axis::RotationZ) {
            let absinfo = device.ev_get_abs_info(ABS_Z).expect("ABS_Z present");
            // artpen has 0 with buttons pointing east
            self.state.borrow_mut().axes.rotation = convert_to_degrees(&absinfo, 90.0);
        }
    }

    fn update_mouse_rotation(&self) {
        if self.changed(Axis::TiltX) || self.changed(Axis::TiltY) {
            self.convert_tilt_to_rotation();
        }
    }

    fn update_rotation(&self, device: &EvdevDevice) {
        // We must check ROTATION_Z after TILT_X/Y so that the tilt axes are
        // already normalized and set if we have the mouse/lens tool
        let type_ = self.state.borrow().current_tool.type_;
        if type_ == Some(LibinputTabletToolType::Mouse)
            || type_ == Some(LibinputTabletToolType::Lens)
        {
            self.update_mouse_rotation();
            {
                let mut st = self.state.borrow_mut();
                clear_bit(&mut st.changed_axes, Axis::TiltX as usize);
                clear_bit(&mut st.changed_axes, Axis::TiltY as usize);
                st.axes.tilt.x = 0.0;
                st.axes.tilt.y = 0.0;
            }

            // tilt is already converted to left-handed, so mouse
            // rotation is converted to left-handed automatically
        } else {
            self.update_artpen_rotation(device);

            if device.dev_left_handed_enabled() {
                let mut st = self.state.borrow_mut();
                let r = st.axes.rotation;
                st.axes.rotation = (180.0 + r) % 360.0;
            }
        }
    }

    fn update_wheel(&self, device: &EvdevDevice) {
        if self.changed(Axis::RelWheel) {
            // tablet->axes.wheel_discrete is already set
            let discrete = self.state.borrow().axes.wheel_discrete;
            let wheel = self.normalize_wheel(device, discrete);
            self.state.borrow_mut().axes.wheel = wheel;
        } else {
            let mut st = self.state.borrow_mut();
            st.axes.wheel = 0.0;
            st.axes.wheel_discrete = 0;
        }
    }

    fn smoothen_axes(&self, axes: &mut TabletAxes) {
        let st = self.state.borrow();
        let count = st.history.size;
        let mut smooth = TabletAxes::default();

        for i in 0..count {
            let a = tablet_history_get(&st, i);

            smooth.point.x += a.point.x;
            smooth.point.y += a.point.y;

            smooth.tilt.x += a.tilt.x;
            smooth.tilt.y += a.tilt.y;
        }

        axes.point.x = smooth.point.x / count as i32;
        axes.point.y = smooth.point.y / count as i32;

        axes.tilt.x = smooth.tilt.x / count as f64;
        axes.tilt.y = smooth.tilt.y / count as f64;
    }

    fn check_notify_axes(
        &self,
        device: &EvdevDevice,
        tool: &Sp<LibinputTabletTool>,
        axes_out: &mut TabletAxes,
        time: Usec,
    ) -> bool {
        let mut axes = TabletAxes::default();
        let mut rc = false;

        let none_changed = self.state.borrow().changed_axes == [0; TABLET_TOOL_AXIS_BYTES];
        if none_changed {
            axes = self.state.borrow().axes;
        } else {
            self.update_xy(device);
            self.update_pressure(device, tool);
            self.update_distance(device);
            self.update_slider(device);
            self.update_tilt(device);
            self.update_wheel(device);
            // We must check ROTATION_Z after TILT_X/Y so that the tilt axes are
            // already normalized and set if we have the mouse/lens tool
            self.update_rotation(device);

            let st = self.state.borrow();
            axes.point = st.axes.point;
            axes.pressure = st.axes.pressure;
            axes.distance = st.axes.distance;
            axes.slider = st.axes.slider;
            axes.tilt = st.axes.tilt;
            axes.wheel = st.axes.wheel;
            axes.wheel_discrete = st.axes.wheel_discrete;
            axes.rotation = st.axes.rotation;

            rc = true;
        }

        // The tool position often jumps to a different spot when contact changes.
        // If tool contact changes, clear the history to prevent axis smoothing
        // from trying to average over the spatial discontinuity.
        {
            let mut st = self.state.borrow_mut();
            if st.status & (TABLET_TOOL_ENTERING_CONTACT | TABLET_TOOL_LEAVING_CONTACT) != 0 {
                st.history.count = 0;
            }

            let current = st.axes;
            tablet_history_push(&mut st, &current);
        }
        self.smoothen_axes(&mut axes);

        // The delta relies on the last *smooth* point, so we do it last
        axes.delta = self.process_delta(device, tool, &axes, time);

        *axes_out = axes;

        rc
    }

    fn update_button(&self, usage: EvdevUsage, enable: u32) {
        match evdev_usage_enum(usage) {
            EVDEV_BTN_LEFT | EVDEV_BTN_RIGHT | EVDEV_BTN_MIDDLE | EVDEV_BTN_SIDE
            | EVDEV_BTN_EXTRA | EVDEV_BTN_FORWARD | EVDEV_BTN_BACK | EVDEV_BTN_TASK
            | EVDEV_BTN_STYLUS | EVDEV_BTN_STYLUS2 | EVDEV_BTN_STYLUS3 => {}
            _ => {
                if let Some(device) = self.device.try_pin() {
                    crate::evdev_log_info!(
                        device,
                        "Unhandled button {} ({:#x})\n",
                        evdev_usage_code_name(usage).unwrap_or("?"),
                        evdev_usage_as_uint32_t(usage)
                    );
                }
                return;
            }
        }

        let mut st = self.state.borrow_mut();
        if enable != 0 {
            set_bit(&mut st.button_state.bits, evdev_usage_code(usage) as usize);
            st.status |= TABLET_BUTTONS_PRESSED;
        } else {
            clear_bit(&mut st.button_state.bits, evdev_usage_code(usage) as usize);
            st.status |= TABLET_BUTTONS_RELEASED;
        }
    }

    fn process_key(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        // ignore kernel key repeat
        if e.value == 2 {
            return;
        }

        match evdev_usage_enum(e.usage) {
            EVDEV_BTN_TOOL_FINGER => {
                crate::evdev_log_bug_libinput!(
                    device,
                    "Invalid tool 'finger' on tablet interface\n"
                );
            }
            EVDEV_BTN_TOOL_PEN
            | EVDEV_BTN_TOOL_RUBBER
            | EVDEV_BTN_TOOL_BRUSH
            | EVDEV_BTN_TOOL_PENCIL
            | EVDEV_BTN_TOOL_AIRBRUSH
            | EVDEV_BTN_TOOL_MOUSE
            | EVDEV_BTN_TOOL_LENS => {
                let type_ = tablet_evdev_usage_to_tool(e.usage);
                let mut st = self.state.borrow_mut();
                st.status |= TABLET_TOOL_UPDATED;
                if e.value != 0 {
                    st.tool_state |= bit(type_ as u32);
                } else {
                    st.tool_state &= !bit(type_ as u32);
                }
            }
            EVDEV_BTN_TOUCH => {
                let has_pressure =
                    bit_is_set(&self.state.borrow().axis_caps, Axis::Pressure as usize);
                if !has_pressure {
                    if e.value != 0 {
                        self.set_status(TABLET_TOOL_ENTERING_CONTACT);
                    } else {
                        self.set_status(TABLET_TOOL_LEAVING_CONTACT);
                    }
                }
            }
            _ => {
                self.update_button(e.usage, e.value as u32);
            }
        }
    }

    fn process_relative(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        match evdev_usage_enum(e.usage) {
            EVDEV_REL_WHEEL => {
                let axis = evdev_usage_to_axis(e.usage);
                if axis == LIBINPUT_TABLET_TOOL_AXIS_NONE {
                    crate::evdev_log_bug_libinput!(
                        device,
                        "Invalid ABS event code {:#x}\n",
                        evdev_usage_as_uint32_t(e.usage)
                    );
                    return;
                }
                let mut st = self.state.borrow_mut();
                set_bit(&mut st.changed_axes, axis as usize);
                st.axes.wheel_discrete = -e.value;
                st.status |= TABLET_AXES_UPDATED;
            }
            _ => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled relative axis {} ({:#x})\n",
                    evdev_event_get_code_name(e).unwrap_or("?"),
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    fn process_misc(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        match evdev_usage_enum(e.usage) {
            EVDEV_MSC_SERIAL => {
                if e.value != -1 {
                    self.state.borrow_mut().current_tool.serial = e.value as u32;
                }
            }
            EVDEV_MSC_SCAN => {}
            _ => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled MSC event code {} ({:#x})\n",
                    evdev_event_get_code_name(e).unwrap_or("?"),
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }
}

fn tablet_evdev_usage_to_tool(usage: EvdevUsage) -> LibinputTabletToolType {
    match evdev_usage_enum(usage) {
        EVDEV_BTN_TOOL_PEN => LibinputTabletToolType::Pen,
        EVDEV_BTN_TOOL_RUBBER => LibinputTabletToolType::Eraser,
        EVDEV_BTN_TOOL_BRUSH => LibinputTabletToolType::Brush,
        EVDEV_BTN_TOOL_PENCIL => LibinputTabletToolType::Pencil,
        EVDEV_BTN_TOOL_AIRBRUSH => LibinputTabletToolType::Airbrush,
        EVDEV_BTN_TOOL_MOUSE => LibinputTabletToolType::Mouse,
        EVDEV_BTN_TOOL_LENS => LibinputTabletToolType::Lens,
        _ => std::process::abort(),
    }
}

// tablet_change_area/rotation/left-handed, called from configuration and flush.

fn tablet_change_area(device: &EvdevDevice) {
    let tablet = device.tablet_dispatch();

    {
        let st = tablet.state.borrow();
        if st.area.rect == st.area.want_rect {
            return;
        }
        if st.status & TABLET_TOOL_OUT_OF_PROXIMITY == 0 {
            return;
        }
    }

    let rect = {
        let mut st = tablet.state.borrow_mut();
        st.area.rect = st.area.want_rect;
        st.area.rect
    };

    crate::evdev_log_debug!(
        device,
        "tablet-area: area is {:.2}/{:.2} - {:.2}/{:.2}\n",
        rect.x1,
        rect.y1,
        rect.x2,
        rect.y2
    );

    let absx = device.ev_get_abs_info(ABS_X).unwrap_or_default();
    let absy = device.ev_get_abs_info(ABS_Y).unwrap_or_default();
    let mut st = tablet.state.borrow_mut();
    st.area.x.minimum = axis_range_percentage(&absx, rect.x1 * 100.0);
    st.area.x.maximum = axis_range_percentage(&absx, rect.x2 * 100.0);
    st.area.y.minimum = axis_range_percentage(&absy, rect.y1 * 100.0);
    st.area.y.maximum = axis_range_percentage(&absy, rect.y2 * 100.0);
}

fn tablet_apply_rotation(device: &EvdevDevice) {
    let tablet = device.tablet_dispatch();

    let rotate = {
        let mut st = tablet.state.borrow_mut();
        if st.rotation.rotate == st.rotation.want_rotate {
            return;
        }
        if st.status & TABLET_TOOL_OUT_OF_PROXIMITY == 0 {
            return;
        }
        st.rotation.rotate = st.rotation.want_rotate;
        st.rotation.rotate
    };

    crate::evdev_log_debug!(
        device,
        "tablet-rotation: rotation is {}\n",
        if rotate { "on" } else { "off" }
    );
}

fn tablet_change_rotation(device: &EvdevDevice, notify: Notify) {
    let tablet = device.tablet_dispatch();
    let touch_device = tablet.state.borrow().touch_device.try_lock_sp();

    let tablet_is_left = device.dev_left_handed_enabled();
    let touchpad_is_left = tablet
        .state
        .borrow()
        .rotation
        .touch_device_left_handed_state;

    tablet.state.borrow_mut().rotation.want_rotate = tablet_is_left || touchpad_is_left;
    tablet_apply_rotation(device);

    if notify == Notify::DoNotify {
        if let Some(touch_device) = touch_device {
            let enable = device.dev_left_handed_want_enabled();
            touch_device.dispatch_left_handed_toggle(enable);
        }
    }
}

/// `tablet_change_to_left_handed`: the `change_to_left_handed` callback of `evdev_init_left_handed`.
pub fn tablet_change_to_left_handed(device: &EvdevDevice) {
    if device.dev_left_handed_enabled() == device.dev_left_handed_want_enabled() {
        return;
    }

    device.dev_set_left_handed_enabled(device.dev_left_handed_want_enabled());

    tablet_change_rotation(device, Notify::DoNotify);
}

// --- tool configuration (pressure range, eraser button) ---

/// `pressure_range_*`
struct PressureRangeConfig;

impl TabletToolConfigPressureRange for PressureRangeConfig {
    fn is_available(&self, tool: &LibinputTabletTool) -> i32 {
        bit_is_set(&tool.axis_caps.borrow()[..], Axis::Pressure as usize) as i32
    }

    fn set(&self, tool: &LibinputTabletTool, min: f64, max: f64) -> LibinputConfigStatus {
        if !(0.0..1.0).contains(&min) || max <= 0.0 || max > 1.0 || max <= min {
            return LibinputConfigStatus::Invalid;
        }

        let mut p = tool.pressure.borrow_mut();
        p.wanted_range.min = min;
        p.wanted_range.max = max;
        p.has_configured_range = min != 0.0 || max != 1.0;

        LibinputConfigStatus::Success
    }

    fn get(&self, tool: &LibinputTabletTool) -> (f64, f64) {
        let p = tool.pressure.borrow();
        (p.wanted_range.min, p.wanted_range.max)
    }

    fn get_default(&self, _tool: &LibinputTabletTool) -> (f64, f64) {
        (0.0, 1.0)
    }
}

fn tablet_tool_apply_eraser_button(tablet: &TabletDispatch, tool: &Sp<LibinputTabletTool>) {
    let device = tablet.device.pin();
    {
        let e = tool.eraser_button.borrow();
        if bitmask_is_empty(e.available_modes) {
            return;
        }

        if e.mode == e.want_mode && e.button == e.want_button {
            return;
        }
    }

    if !tablet.has_status(TABLET_TOOL_OUT_OF_PROXIMITY) {
        return;
    }

    {
        let mut e = tool.eraser_button.borrow_mut();
        e.mode = e.want_mode;
        e.button = e.want_button;
    }

    let libinput = tablet_libinput_context(&device);
    libinput_plugin_system_notify_tablet_tool_configured(&libinput.plugin_system, tool);
}

/// `eraser_button_*`; `tool` is the config owner, so this holds a weak tool reference.
struct EraserButtonConfig {
    tool: Wp<LibinputTabletTool>,
}

impl EraserButtonConfig {
    fn toggle(&self, tool: &LibinputTabletTool) {
        let _ = tool;
        let Some(tool) = self.tool.try_lock_sp() else {
            return;
        };
        if let Some(device) = tool.last_device.get().try_lock_sp() {
            let tablet = device.tablet_dispatch();
            tablet_tool_apply_eraser_button(&tablet, &tool);
        }
    }
}

impl TabletToolConfigEraserButton for EraserButtonConfig {
    fn get_modes(&self, tool: &LibinputTabletTool) -> Bitmask {
        tool.eraser_button.borrow().available_modes
    }

    fn set_mode(
        &self,
        tool: &LibinputTabletTool,
        mode: LibinputConfigEraserButtonMode,
    ) -> LibinputConfigStatus {
        if mode != LibinputConfigEraserButtonMode::Default
            && !bitmask_all(
                tool.eraser_button.borrow().available_modes,
                bitmask_from_u32(mode as u32),
            )
        {
            return LibinputConfigStatus::Unsupported;
        }

        tool.eraser_button.borrow_mut().want_mode = mode;

        self.toggle(tool);

        LibinputConfigStatus::Success
    }

    fn get_mode(&self, tool: &LibinputTabletTool) -> LibinputConfigEraserButtonMode {
        tool.eraser_button.borrow().want_mode
    }

    fn get_default_mode(&self, _tool: &LibinputTabletTool) -> LibinputConfigEraserButtonMode {
        LibinputConfigEraserButtonMode::Default
    }

    fn set_button(&self, tool: &LibinputTabletTool, button: u32) -> LibinputConfigStatus {
        tool.eraser_button.borrow_mut().want_button = button;

        self.toggle(tool);

        LibinputConfigStatus::Success
    }

    fn get_button(&self, tool: &LibinputTabletTool) -> u32 {
        tool.eraser_button.borrow().want_button
    }

    fn get_default_button(&self, tool: &LibinputTabletTool) -> u32 {
        eraser_button_get_default_button(tool)
    }
}

fn eraser_button_get_default_button(tool: &LibinputTabletTool) -> u32 {
    // Which button we want is complicated. Other than Wacom no-one supports
    // tool ids so we cannot know if an individual tool supports any of the
    // BTN_STYLUS. e.g. any Huion tablet that supports the Huion PW600
    // will have BTN_STYLUS3 - regardless if that tool is actually present.
    // So we default to BTN_STYLUS3 because there's no placeholder BTN_STYLUS4.
    // in the kernel.
    if libinput_tablet_tool_has_button(tool, BTN_STYLUS) == 0 {
        return BTN_STYLUS;
    }
    if libinput_tablet_tool_has_button(tool, BTN_STYLUS2) == 0 {
        return BTN_STYLUS2;
    }

    BTN_STYLUS3
}

// --- pressure thresholds and tools ---

fn pressure_offset_cmp(a: PressureOffset, b: PressureOffset) -> i32 {
    if a.0 < b.0 {
        -1
    } else if a.0 > b.0 {
        1
    } else {
        0
    }
}

fn pressure_offset_min(a: PressureOffset, b: PressureOffset) -> PressureOffset {
    if a.0 <= b.0 { a } else { b }
}

fn heuristic_state_next(state: PressureHeuristicState) -> PressureHeuristicState {
    match state {
        PressureHeuristicState::Proxin1 => PressureHeuristicState::Proxin2,
        PressureHeuristicState::Proxin2 => PressureHeuristicState::Decide,
        PressureHeuristicState::Decide => PressureHeuristicState::Done,
        PressureHeuristicState::Done => PressureHeuristicState::Done,
    }
}

impl TabletDispatch {
    fn copy_axis_cap(&self, tool: &LibinputTabletTool, axis: Axis) {
        if bit_is_set(&self.state.borrow().axis_caps, axis as usize) {
            set_bit(&mut tool.axis_caps.borrow_mut()[..], axis as usize);
        }
    }

    fn copy_button_cap(&self, device: &EvdevDevice, tool: &LibinputTabletTool, button: u32) {
        if button <= crate::libinput_private::KEY_MAX && device.ev_has_event_code(EV_KEY, button) {
            set_bit(&mut tool.buttons.borrow_mut()[..], button as usize);
        }
    }

    /// `tool_set_bits_from_libwacom`: the buttons and axes the stylus has, out of what the tablet has. Returns
    /// false without a stylus.
    fn tool_set_bits_from_libwacom(
        &self,
        device: &EvdevDevice,
        tool: &LibinputTabletTool,
        s: Option<&WacomStylus>,
    ) -> bool {
        let Some(s) = s else {
            return false;
        };

        let type_ = s.type_();
        let num_buttons = s.num_buttons();
        if type_ == WacomStylusType::Puck {
            // PORT: the count comes from a data file; the parser keeps it within a few dozen.
            for code in BTN_LEFT
                ..BTN_LEFT + num_buttons.clamp(0, crate::libwacom::MAX_STYLUS_BUTTONS) as u32
            {
                self.copy_button_cap(device, tool, code);
            }
        } else {
            if num_buttons >= 3 {
                self.copy_button_cap(device, tool, BTN_STYLUS3);
            }
            if num_buttons >= 2 {
                self.copy_button_cap(device, tool, BTN_STYLUS2);
            }
            if num_buttons >= 1 {
                self.copy_button_cap(device, tool, BTN_STYLUS);
            }
        }

        if s.has_wheel() {
            self.copy_axis_cap(tool, Axis::RelWheel);
        }

        let axes = s.axes();

        if axes & WACOM_AXIS_TYPE_TILT != 0 {
            // tilt on the puck is converted to rotation
            if type_ == WacomStylusType::Puck {
                set_bit(
                    &mut tool.axis_caps.borrow_mut()[..],
                    Axis::RotationZ as usize,
                );
            } else {
                self.copy_axis_cap(tool, Axis::TiltX);
                self.copy_axis_cap(tool, Axis::TiltY);
            }
        }
        if axes & WACOM_AXIS_TYPE_ROTATION_Z != 0 {
            self.copy_axis_cap(tool, Axis::RotationZ);
        }
        if axes & WACOM_AXIS_TYPE_DISTANCE != 0 {
            self.copy_axis_cap(tool, Axis::Distance);
        }
        if axes & WACOM_AXIS_TYPE_SLIDER != 0 {
            self.copy_axis_cap(tool, Axis::Slider);
        }
        if axes & WACOM_AXIS_TYPE_PRESSURE != 0 {
            self.copy_axis_cap(tool, Axis::Pressure);
        }

        true
    }

    fn tool_set_bits(
        &self,
        device: &EvdevDevice,
        tool: &LibinputTabletTool,
        s: Option<&WacomStylus>,
    ) {
        let type_ = tool.type_;

        self.copy_axis_cap(tool, Axis::X);
        self.copy_axis_cap(tool, Axis::Y);

        if self.tool_set_bits_from_libwacom(device, tool, s) {
            return;
        }

        // If we don't have libwacom, we simply copy any axis we have on the
        // tablet onto the tool. Except we know that mice only have rotation
        // anyway.
        match type_ {
            LibinputTabletToolType::Pen
            | LibinputTabletToolType::Eraser
            | LibinputTabletToolType::Pencil
            | LibinputTabletToolType::Brush
            | LibinputTabletToolType::Airbrush => {
                self.copy_axis_cap(tool, Axis::Pressure);
                self.copy_axis_cap(tool, Axis::Distance);
                self.copy_axis_cap(tool, Axis::TiltX);
                self.copy_axis_cap(tool, Axis::TiltY);
                self.copy_axis_cap(tool, Axis::Slider);

                // Rotation is special, it can be either ABS_Z or
                // BTN_TOOL_MOUSE+ABS_TILT_X/Y. Aiptek tablets have
                // mouse+tilt (and thus rotation), but they do not have
                // ABS_Z. So let's not copy the axis bit if we don't have
                // ABS_Z, otherwise we try to get the value from it later on
                // proximity in and go boom because the absinfo isn't there.
                if device.ev_has_event_code(EV_ABS, ABS_Z) {
                    self.copy_axis_cap(tool, Axis::RotationZ);
                }
            }
            LibinputTabletToolType::Mouse | LibinputTabletToolType::Lens => {
                self.copy_axis_cap(tool, Axis::RotationZ);
                self.copy_axis_cap(tool, Axis::RelWheel);
            }
            _ => {}
        }

        // If we don't have libwacom, copy all pen-related buttons from the
        // tablet vs all mouse-related buttons
        match type_ {
            LibinputTabletToolType::Pen
            | LibinputTabletToolType::Brush
            | LibinputTabletToolType::Airbrush
            | LibinputTabletToolType::Pencil
            | LibinputTabletToolType::Eraser => {
                self.copy_button_cap(device, tool, BTN_STYLUS);
                self.copy_button_cap(device, tool, BTN_STYLUS2);
                self.copy_button_cap(device, tool, BTN_STYLUS3);
            }
            LibinputTabletToolType::Mouse | LibinputTabletToolType::Lens => {
                self.copy_button_cap(device, tool, BTN_LEFT);
                self.copy_button_cap(device, tool, BTN_MIDDLE);
                self.copy_button_cap(device, tool, BTN_RIGHT);
                self.copy_button_cap(device, tool, BTN_SIDE);
                self.copy_button_cap(device, tool, BTN_EXTRA);
            }
            _ => {}
        }
    }

    fn get_quirked_pressure_thresholds(&self, device: &EvdevDevice) -> Option<(i32, i32)> {
        // Note: the quirk term "range" refers to the hi/lo settings, not the
        // full available range for the pressure axis
        let q = libinput_device_get_quirks(device)?;
        let r = quirks_get_range(&q, Quirk::AttrPressureRange)?;
        if r.lower < r.upper {
            Some((r.upper, r.lower))
        } else {
            crate::evdev_log_info!(device, "Invalid pressure range, using defaults\n");
            None
        }
    }

    fn apply_pressure_range_configuration(
        &self,
        device: &EvdevDevice,
        tool: &Sp<LibinputTabletTool>,
        force_update: bool,
    ) {
        {
            let p = tool.pressure.borrow();
            if !device.ev_has_event_code(EV_ABS, ABS_PRESSURE)
                || (!force_update
                    && p.range.min == p.wanted_range.min
                    && p.range.max == p.wanted_range.max)
            {
                return;
            }
        }

        {
            let mut p = tool.pressure.borrow_mut();
            p.range.min = p.wanted_range.min;
            p.range.max = p.wanted_range.max;
        }

        let libinput = tablet_libinput_context(device);
        libinput_plugin_system_notify_tablet_tool_configured(&libinput.plugin_system, tool);
    }

    fn tool_init_pressure_thresholds(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        {
            let mut p = tool.pressure.borrow_mut();
            let threshold = &mut p.threshold;
            threshold.tablet_id = self.tablet_id;
            threshold.offset = pressure_offset_from_double(0.0);
            threshold.has_offset = false;
            threshold.threshold.upper = 1;
            threshold.threshold.lower = 0;
        }

        let Some(pressure) = device.ev_get_abs_info(ABS_PRESSURE) else {
            return;
        };

        {
            let mut p = tool.pressure.borrow_mut();
            let threshold = &mut p.threshold;
            threshold.abs_pressure = pressure;

            let distance = device.ev_get_abs_info(ABS_DISTANCE);
            if distance.is_some() {
                threshold.offset = pressure_offset_from_double(0.0);
                threshold.heuristic_state = PressureHeuristicState::Done;
            } else {
                threshold.offset = pressure_offset_from_double(1.0);
                threshold.heuristic_state = PressureHeuristicState::Proxin1;
            }
        }

        self.apply_pressure_range_configuration(device, tool, true);
    }

    fn tool_init_eraser_button(&self, tool: &LibinputTabletTool, s: Option<&WacomStylus>) {
        // We provide an eraser button config if:
        // - the tool is a pen
        // - we don't know about the stylus (that's a good indication the
        //   stylus doesn't have tool ids which means it'll follow the windows
        //   pen protocol)
        // - the tool does *not* have an eraser on the back end
        //
        // Because those are the only tools where the eraser button may
        // get changed to a real button (by udev-hid-bpf).
        if libinput_tablet_tool_get_type(tool) != LibinputTabletToolType::Pen {
            return;
        }

        // libwacom's API is a bit terrible here:
        // - has_eraser is true on styli that have a separate eraser, all
        //   those are INVERT so we can exclude them
        // - get_eraser_type() returns something on actual eraser tools
        //   but we don't have any separate erasers with buttons so
        //   we only need to exclude INVERT
        if s.is_some_and(|s| s.has_eraser() && s.eraser_type() == WacomEraserType::Invert) {
            return;
        }

        // All other pens need eraser button handling because most of the time
        // we don't know if they have one (Huion, XP-Pen, ...)
        let available_modes = bitmask_from_masks(&[LibinputConfigEraserButtonMode::Button as u32]);

        let want_button = eraser_button_get_default_button(tool);
        let mut e = tool.eraser_button.borrow_mut();
        e.available_modes = available_modes;
        e.want_button = want_button;
        e.button = e.want_button;
    }

    fn new_tool(
        &self,
        device: &EvdevDevice,
        type_: LibinputTabletToolType,
        tool_id: u32,
        serial: u32,
    ) -> Sp<LibinputTabletTool> {
        let tool = hyperwm_utils::memory::make_shared_cyclic(|this: &Wp<LibinputTabletTool>| {
            let tool = LibinputTabletTool {
                type_,
                serial,
                tool_id,
                axis_caps: Mut::new([0; TABLET_TOOL_AXIS_BYTES]),
                buttons: Mut::new([0; TABLET_TOOL_BUTTON_BYTES]),
                user_data: Mut::new(None),
                last_device: Mut::new(Wp::default()),
                pressure: Mut::new(LibinputTabletToolPressure {
                    range: NormalizedRange { min: 0.0, max: 0.0 }, // to trigger configuration
                    wanted_range: NormalizedRange { min: 0.0, max: 1.0 },
                    has_configured_range: false,
                    threshold: LibinputTabletToolPressureThreshold::default(),
                }),
                eraser_button: Mut::new(LibinputTabletToolEraserButton {
                    available_modes: bitmask_new(),
                    mode: LibinputConfigEraserButtonMode::Default,
                    want_mode: LibinputConfigEraserButtonMode::Default,
                    button: BTN_STYLUS2,
                    want_button: BTN_STYLUS2,
                }),
                config: LibinputTabletToolConfig::default(),
                last_tablet_id: Mut::new(0),
            };
            tool.config
                .pressure_range
                .set(Some(Rc::new(PressureRangeConfig)));
            tool.config
                .eraser_button
                .set(Some(Rc::new(EraserButtonConfig { tool: this.clone() })));
            tool
        });

        let stylus =
            crate::libwacom::libinput_libwacom_stylus(&tablet_libinput_context(device), tool_id);

        self.tool_init_pressure_thresholds(device, &tool);
        self.tool_set_bits(device, &tool, stylus.as_deref());
        self.tool_init_eraser_button(&tool, stylus.as_deref());

        tool
    }

    fn get_tool(
        &self,
        device: &EvdevDevice,
        type_: LibinputTabletToolType,
        tool_id: u32,
        serial: u32,
    ) -> Sp<LibinputTabletTool> {
        let libinput = tablet_libinput_context(device);
        let mut tool: Option<Sp<LibinputTabletTool>> = None;
        let mut insert_global = false;

        if serial != 0 {
            // Check if we already have the tool in our list of tools
            tool = libinput
                .tool_list
                .find(|t| type_ == t.type_ && serial == t.serial);
        }

        // If we get a tool with a delayed serial number, we already created
        // a 0-serial number tool for it earlier. Re-use that, even though
        // it means we can't distinguish this tool from others.
        // https://bugs.freedesktop.org/show_bug.cgi?id=97526
        if tool.is_none() {
            // We can't guarantee that tools without serial numbers are
            // unique, so we keep them local to the tablet that they come
            // into proximity of instead of storing them in the global tool
            // list
            // Same as above, but don't bother checking the serial number
            tool = self.tool_list.find(|t| type_ == t.type_);

            // Didn't find the tool but we have a serial. Switch
            // tool_list back so we create in the correct list
            if tool.is_none() && serial != 0 {
                insert_global = true;
            }
        }

        // If we didn't already have the new_tool in our list of tools,
        // add it
        let tool = match tool {
            Some(t) => t,
            None => {
                let t = self.new_tool(device, type_, tool_id, serial);
                if insert_global {
                    libinput.tool_list.push(t.clone());
                } else {
                    self.tool_list.push(t.clone());
                }
                t
            }
        };

        tool.last_device.set(device.base.self_.get());
        tool.last_tablet_id.set(self.tablet_id);

        tool
    }

    fn notify_button_mask(
        &self,
        device: &EvdevDevice,
        time: Usec,
        tool: &Sp<LibinputTabletTool>,
        buttons: &ButtonState,
        state: LibinputButtonState,
    ) {
        let nbits = 8 * buttons.bits.len();

        let tip_state = if self.has_status(TABLET_TOOL_IN_CONTACT) {
            LibinputTabletToolTipState::Down
        } else {
            LibinputTabletToolTipState::Up
        };

        for i in 0..nbits {
            if !bit_is_set(&buttons.bits, i) {
                continue;
            }

            let (axes, ax, ay) = {
                let st = self.state.borrow();
                (st.axes, st.area.x, st.area.y)
            };
            tablet_notify_button(
                device,
                time,
                tool,
                tip_state,
                &axes,
                ButtonCode(i as u32),
                state,
                &ax,
                &ay,
            );
        }
    }

    fn notify_buttons(
        &self,
        device: &EvdevDevice,
        time: Usec,
        tool: &Sp<LibinputTabletTool>,
        state: LibinputButtonState,
    ) {
        let buttons = {
            let st = self.state.borrow();
            if state == LibinputButtonState::Pressed {
                tablet_get_pressed_buttons(&st)
            } else {
                tablet_get_released_buttons(&st)
            }
        };

        self.notify_button_mask(device, time, tool, &buttons, state);
    }

    fn sanitize_pressure_distance(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        let distance = device.ev_get_abs_info(ABS_DISTANCE);
        // Note: for pressure/distance sanitization we use the real pressure
        // axis, not our configured one
        let pressure = device.ev_get_abs_info(ABS_PRESSURE);

        let (Some(pressure), Some(distance)) = (pressure, distance) else {
            return;
        };

        let pressure_changed = self.changed(Axis::Pressure);
        let distance_changed = self.changed(Axis::Distance);

        if !pressure_changed && !distance_changed {
            return;
        }

        // Note: this is an arbitrary "in contact" decision rather than "tip
        // down". We use the lower threshold as minimum pressure value,
        // anything less than that gets filtered away
        let threshold = tool.pressure.borrow().threshold;
        let tool_in_contact = pressure.value > threshold.threshold.lower;

        let mut st = self.state.borrow_mut();
        // Keep distance and pressure mutually exclusive
        if distance.value > distance.minimum && pressure.value > pressure.minimum {
            if tool_in_contact {
                clear_bit(&mut st.changed_axes, Axis::Distance as usize);
                st.axes.distance = 0.0;
            } else {
                clear_bit(&mut st.changed_axes, Axis::Pressure as usize);
                st.axes.pressure = 0.0;
            }
        } else if pressure_changed && !tool_in_contact {
            // Make sure that the last axis value sent to the caller is a 0
            if st.axes.pressure == 0.0 {
                clear_bit(&mut st.changed_axes, Axis::Pressure as usize);
            } else {
                st.axes.pressure = 0.0;
            }
        }
    }

    fn sanitize_mouse_lens_rotation(&self) {
        // If we have a mouse/lens cursor and the tilt changed, the rotation
        // changed. Mark this, calculate the angle later
        let mut st = self.state.borrow_mut();
        if (st.current_tool.type_ == Some(LibinputTabletToolType::Mouse)
            || st.current_tool.type_ == Some(LibinputTabletToolType::Lens))
            && (bit_is_set(&st.changed_axes, Axis::TiltX as usize)
                || bit_is_set(&st.changed_axes, Axis::TiltY as usize))
        {
            set_bit(&mut st.changed_axes, Axis::RotationZ as usize);
        }
    }

    fn sanitize_tablet_axes(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        self.sanitize_pressure_distance(device, tool);
        self.sanitize_mouse_lens_rotation();
    }

    fn update_pressure_offset(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        let pressure = device.ev_get_abs_info(ABS_PRESSURE);

        let Some(pressure) = pressure else { return };
        if tool.pressure.borrow().has_configured_range || !self.changed(Axis::Pressure) {
            return;
        }

        // If we have an event that falls below the current offset, adjust
        // the offset downwards. A fast contact can start with a
        // higher-than-needed pressure offset and then we'd be tied into a
        // high pressure offset for the rest of the session.
        //
        // If we are still pending the offset decision, only update the observed
        // offset value, don't actually set it to have an offset.
        let offset = pressure_offset_from_absinfo(&pressure, pressure.value);
        let mut p = tool.pressure.borrow_mut();
        let threshold = &mut p.threshold;
        if threshold.has_offset {
            if pressure_offset_cmp(offset, threshold.offset) < 0 {
                set_pressure_offset(threshold, offset);
            }
        } else if threshold.heuristic_state != PressureHeuristicState::Done {
            threshold.offset = pressure_offset_min(offset, threshold.offset);
        }
    }

    fn detect_pressure_offset(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        if tool.pressure.borrow().has_configured_range || !self.changed(Axis::Pressure) {
            return;
        }

        if tool.pressure.borrow().threshold.has_offset {
            return;
        }

        let pressure = device.ev_get_abs_info(ABS_PRESSURE);
        let distance = device.ev_get_abs_info(ABS_DISTANCE);

        let Some(pressure) = pressure else { return };

        let mut units = pressure.value;
        if units <= pressure.minimum {
            return;
        }

        let mut offset = pressure_offset_from_absinfo(&pressure, units);
        if let Some(distance) = distance {
            // If we're closer than 50% of the distance axis, skip pressure
            // offset detection, too likely to be wrong
            if distance.value < axis_range_percentage(&distance, 50.0) {
                return;
            }
        } else {
            // A device without distance will always have some pressure on
            // contact. Offset detection is delayed for a few proximity ins
            // in the hope we'll find the minimum value until then. That
            // offset is updated during motion events so by the time the
            // deciding prox-in arrives we should know the minimum offset.
            let mut p = tool.pressure.borrow_mut();
            let threshold = &mut p.threshold;
            if units > pressure.minimum {
                threshold.offset = pressure_offset_min(offset, threshold.offset);
            }

            match threshold.heuristic_state {
                PressureHeuristicState::Proxin1 | PressureHeuristicState::Proxin2 => {
                    threshold.heuristic_state = heuristic_state_next(threshold.heuristic_state);
                    return;
                }
                PressureHeuristicState::Decide => {
                    threshold.heuristic_state = heuristic_state_next(threshold.heuristic_state);
                    units = pressure_offset_to_absinfo(threshold.offset, &pressure);
                    offset = threshold.offset;
                }
                PressureHeuristicState::Done => return,
            }
        }

        if units <= pressure.minimum {
            return;
        }

        if pressure_offset_as_double(offset) > 0.5 {
            crate::evdev_log_error!(
                device,
                "Ignoring pressure offset greater than 50% detected on tool {} (serial {:#x}). See {}/tablet-support.html\n",
                tablet_tool_type_to_string(tool.type_),
                tool.serial,
                HTTP_DOC_LINK
            );
            return;
        }

        crate::evdev_log_info!(
            device,
            "Pressure offset of {}% detected on tool {} (serial {:#x}).  See {}/tablet-support.html\n",
            (pressure_offset_as_double(offset) * 100.0) as i32,
            tablet_tool_type_to_string(tool.type_),
            tool.serial,
            HTTP_DOC_LINK
        );

        set_pressure_offset(&mut tool.pressure.borrow_mut().threshold, offset);
    }

    fn detect_tool_contact(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        if !bit_is_set(&tool.axis_caps.borrow()[..], Axis::Pressure as usize) {
            return;
        }

        // if we have pressure, always use that for contact, not BTN_TOUCH
        if self.has_status(TABLET_TOOL_ENTERING_CONTACT) {
            crate::evdev_log_bug_libinput!(device, "Invalid status: entering contact\n");
        }
        if self.has_status(TABLET_TOOL_LEAVING_CONTACT)
            && !self.has_status(TABLET_TOOL_LEAVING_PROXIMITY)
        {
            crate::evdev_log_bug_libinput!(device, "Invalid status: leaving contact\n");
        }

        let Some(p) = device.ev_get_abs_info(ABS_PRESSURE) else {
            crate::evdev_log_bug_libinput!(device, "Missing pressure axis\n");
            return;
        };
        let pressure = p.value;

        let threshold = tool.pressure.borrow().threshold;
        if pressure <= threshold.threshold.lower && self.has_status(TABLET_TOOL_IN_CONTACT) {
            self.set_status(TABLET_TOOL_LEAVING_CONTACT);
        } else if pressure >= threshold.threshold.upper && !self.has_status(TABLET_TOOL_IN_CONTACT)
        {
            self.set_status(TABLET_TOOL_ENTERING_CONTACT);
        }
    }

    fn mark_all_axes_changed(&self, tool: &LibinputTabletTool) {
        self.state.borrow_mut().changed_axes = *tool.axis_caps.borrow();
    }

    fn update_proximity_state(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        let dist_max = self.state.borrow().cursor_proximity_threshold as i32;

        let Some(distance) = device.ev_get_abs_info(ABS_DISTANCE) else {
            return;
        };

        let dist = distance.value;
        if dist == 0 {
            return;
        }

        // Tool got into permitted range
        if dist < dist_max
            && (self.has_status(TABLET_TOOL_OUT_OF_RANGE)
                || self.has_status(TABLET_TOOL_OUT_OF_PROXIMITY))
        {
            self.unset_status(TABLET_TOOL_OUT_OF_RANGE);
            self.unset_status(TABLET_TOOL_OUT_OF_PROXIMITY);
            self.set_status(TABLET_TOOL_ENTERING_PROXIMITY);
            self.mark_all_axes_changed(tool);

            self.set_status(TABLET_BUTTONS_PRESSED);
            tablet_force_button_presses(&mut self.state.borrow_mut());
            return;
        }

        if dist < dist_max {
            return;
        }

        // Still out of range/proximity
        if self.has_status(TABLET_TOOL_OUT_OF_RANGE)
            || self.has_status(TABLET_TOOL_OUT_OF_PROXIMITY)
        {
            return;
        }

        // Tool entered prox but is outside of permitted range
        if self.has_status(TABLET_TOOL_ENTERING_PROXIMITY) {
            self.set_status(TABLET_TOOL_OUT_OF_RANGE);
            self.unset_status(TABLET_TOOL_ENTERING_PROXIMITY);
            return;
        }

        // Tool was in prox and is now outside of range. Set leaving
        // proximity, on the next event it will be OUT_OF_PROXIMITY and thus
        // caught by the above conditions
        self.set_status(TABLET_TOOL_LEAVING_PROXIMITY);
    }

    fn calculate_arbitration_rect(&self, device: &EvdevDevice) -> PhysRect {
        let mut r = PhysRect::default();
        let (point, tilt_x) = {
            let st = self.state.borrow();
            (st.axes.point, st.axes.tilt.x)
        };

        let mm = device.dev_units_to_mm(&point);

        // The rect we disable is 20mm left of the tip, 100mm north of the
        // tip, and 200x250mm large.
        // If the stylus is tilted left (tip further right than the eraser
        // end) assume left-handed mode.
        //
        // Obviously if we'd run out of the boundaries, we clip the rect
        // accordingly.
        if tilt_x > 0.0 {
            r.x = mm.x - 20.0;
            r.w = 200.0;
        } else {
            r.x = mm.x + 20.0;
            r.w = 200.0;
            r.x -= r.w;
        }

        if r.x < 0.0 {
            r.w += r.x;
            r.x = 0.0;
        }

        r.y = mm.y - 100.0;
        r.h = 250.0;
        if r.y < 0.0 {
            r.h += r.y;
            r.y = 0.0;
        }

        r
    }

    fn update_touch_device_rect(&self, device: &EvdevDevice, _axes: &TabletAxes, time: Usec) {
        let (touch_device, arbitration) = {
            let st = self.state.borrow();
            (st.touch_device.try_lock_sp(), st.arbitration)
        };
        let Some(touch_device) = touch_device else {
            return;
        };
        if arbitration != EvdevArbitrationState::IgnoreRect {
            return;
        }

        let rect = self.calculate_arbitration_rect(device);

        touch_device.dispatch_touch_arbitration_update_rect(&rect, time);
    }

    fn send_proximity_in(
        &self,
        tool: &Sp<LibinputTabletTool>,
        device: &EvdevDevice,
        axes: &mut TabletAxes,
        time: Usec,
    ) -> bool {
        if !self.has_status(TABLET_TOOL_ENTERING_PROXIMITY) {
            return false;
        }

        let (changed, ax, ay) = {
            let st = self.state.borrow();
            (st.changed_axes, st.area.x, st.area.y)
        };
        tablet_notify_proximity(
            device,
            time,
            tool,
            LibinputTabletToolProximityState::In,
            &changed,
            axes,
            &ax,
            &ay,
        );
        self.unset_status(TABLET_TOOL_ENTERING_PROXIMITY);
        self.unset_status(TABLET_AXES_UPDATED);

        self.reset_changed_axes();
        axes.delta.x = 0.0;
        axes.delta.y = 0.0;

        true
    }

    fn send_proximity_out(
        &self,
        tool: &Sp<LibinputTabletTool>,
        device: &EvdevDevice,
        axes: &mut TabletAxes,
        time: Usec,
    ) {
        if self.has_status(TABLET_TOOL_LEAVING_PROXIMITY)
            && !self.has_status(TABLET_TOOL_OUTSIDE_AREA)
        {
            let (changed, ax, ay) = {
                let st = self.state.borrow();
                (st.changed_axes, st.area.x, st.area.y)
            };
            tablet_notify_proximity(
                device,
                time,
                tool,
                LibinputTabletToolProximityState::Out,
                &changed,
                axes,
                &ax,
                &ay,
            );
        }
    }

    fn send_tip(
        &self,
        tool: &Sp<LibinputTabletTool>,
        device: &EvdevDevice,
        axes: &mut TabletAxes,
        time: Usec,
    ) -> bool {
        let (changed, ax, ay) = {
            let st = self.state.borrow();
            (st.changed_axes, st.area.x, st.area.y)
        };

        if self.has_status(TABLET_TOOL_ENTERING_CONTACT) {
            tablet_notify_tip(
                device,
                time,
                tool,
                LibinputTabletToolTipState::Down,
                &changed,
                axes,
                &ax,
                &ay,
            );
            self.unset_status(TABLET_AXES_UPDATED);
            self.unset_status(TABLET_TOOL_ENTERING_CONTACT);
            self.set_status(TABLET_TOOL_IN_CONTACT);

            self.reset_changed_axes();
            axes.delta.x = 0.0;
            axes.delta.y = 0.0;

            return true;
        }

        if self.has_status(TABLET_TOOL_LEAVING_CONTACT) {
            tablet_notify_tip(
                device,
                time,
                tool,
                LibinputTabletToolTipState::Up,
                &changed,
                axes,
                &ax,
                &ay,
            );
            self.unset_status(TABLET_AXES_UPDATED);
            self.unset_status(TABLET_TOOL_LEAVING_CONTACT);
            self.unset_status(TABLET_TOOL_IN_CONTACT);

            self.reset_changed_axes();
            axes.delta.x = 0.0;
            axes.delta.y = 0.0;

            return true;
        }

        false
    }

    fn send_axes(
        &self,
        tool: &Sp<LibinputTabletTool>,
        device: &EvdevDevice,
        axes: &mut TabletAxes,
        time: Usec,
    ) {
        if !self.has_status(TABLET_AXES_UPDATED) {
            return;
        }

        let tip_state = if self.has_status(TABLET_TOOL_IN_CONTACT) {
            LibinputTabletToolTipState::Down
        } else {
            LibinputTabletToolTipState::Up
        };

        let (changed, ax, ay) = {
            let st = self.state.borrow();
            (st.changed_axes, st.area.x, st.area.y)
        };
        tablet_notify_axis(device, time, tool, tip_state, &changed, axes, &ax, &ay);
        self.unset_status(TABLET_AXES_UPDATED);
        self.reset_changed_axes();
        axes.delta.x = 0.0;
        axes.delta.y = 0.0;
    }

    fn send_buttons(&self, tool: &Sp<LibinputTabletTool>, device: &EvdevDevice, time: Usec) {
        if self.has_status(TABLET_BUTTONS_RELEASED) {
            self.notify_buttons(device, time, tool, LibinputButtonState::Released);
            self.unset_status(TABLET_BUTTONS_RELEASED);
        }

        if self.has_status(TABLET_BUTTONS_PRESSED) {
            self.notify_buttons(device, time, tool, LibinputButtonState::Pressed);
            self.unset_status(TABLET_BUTTONS_PRESSED);
        }
    }

    fn send_events(&self, tool: &Sp<LibinputTabletTool>, device: &EvdevDevice, time: Usec) {
        let mut axes = TabletAxes::default();

        if self.has_status(TABLET_TOOL_LEAVING_PROXIMITY) {
            // Tool is leaving proximity, we can't rely on the last axis
            // information (it'll be mostly 0), so we just get the
            // current state and skip over updating the axes.
            axes = self.state.borrow().axes;

            // Don't send an axis event, but we may have a tip event
            // update
            self.unset_status(TABLET_AXES_UPDATED);
        } else if self.check_notify_axes(device, tool, &mut axes, time) {
            self.update_touch_device_rect(device, &axes, time);
        }

        assert!(self.state.borrow().axes.delta.x == 0.0);
        assert!(self.state.borrow().axes.delta.y == 0.0);

        self.send_proximity_in(tool, device, &mut axes, time);
        if !self.send_tip(tool, device, &mut axes, time) {
            self.send_axes(tool, device, &mut axes, time);
        }

        self.unset_status(TABLET_TOOL_ENTERING_CONTACT);
        self.reset_changed_axes();

        self.send_buttons(tool, device, time);

        self.send_proximity_out(tool, device, &mut axes, time);
    }

    fn update_tool_state(&self) {
        let (tool_state, prev_tool_state) = {
            let st = self.state.borrow();
            (st.tool_state, st.prev_tool_state)
        };
        if tool_state == prev_tool_state {
            return;
        }

        let changed = tool_state ^ prev_tool_state;
        let type_ = changed.trailing_zeros(); // ffs(changed) - 1
        let state = tool_state & bit(type_) != 0;

        if let Some(t) = tool_type_from_u32(type_) {
            self.update_tool(t, state);
        }

        self.state.borrow_mut().prev_tool_state = tool_state;
    }

    fn get_current_tool(&self, device: &EvdevDevice) -> Option<Sp<LibinputTabletTool>> {
        let cur = self.state.borrow().current_tool;
        let type_ = cur.type_?;

        Some(self.get_tool(device, type_, cur.id, cur.serial))
    }

    fn update_pressure_range(&self, device: &EvdevDevice, tool: &Sp<LibinputTabletTool>) {
        if !device.ev_has_event_code(EV_ABS, ABS_PRESSURE) {
            return;
        }

        let (min, max, has_configured) = {
            let p = tool.pressure.borrow();
            (p.range.min, p.range.max, p.has_configured_range)
        };

        let mut abs = device
            .ev_get_abs_info(ABS_PRESSURE)
            .expect("ABS_PRESSURE present");

        let minimum = axis_range_percentage(&abs, min * 100.0);
        let maximum = axis_range_percentage(&abs, max * 100.0);

        abs.minimum = minimum;
        abs.maximum = maximum;

        // Only use the quirk pressure range if we don't have a custom range
        let quirked = if min != 0.0 || max != 1.0 {
            None
        } else {
            self.get_quirked_pressure_thresholds(device)
        };
        let (hi, lo) = quirked.unwrap_or_else(|| {
            // 5 and 1% of the pressure range
            (
                axis_range_percentage(&abs, 5.0),
                axis_range_percentage(&abs, 1.0),
            )
        });

        let mut p = tool.pressure.borrow_mut();
        let threshold = &mut p.threshold;
        threshold.abs_pressure = abs;
        threshold.threshold.upper = hi;
        threshold.threshold.lower = lo;

        // Disable any heuristics
        if has_configured {
            threshold.has_offset = true;
            threshold.heuristic_state = PressureHeuristicState::Done;
            threshold.offset = pressure_offset_from_double(0.0);
        } else if threshold.has_offset {
            let offset = threshold.offset;
            set_pressure_offset(threshold, offset);
        }
    }

    fn flush(&self, device: &EvdevDevice, time: Usec) {
        self.update_tool_state();

        let Some(tool) = self.get_current_tool(device) else {
            return; // OOM
        };

        if tool.type_ == LibinputTabletToolType::Mouse || tool.type_ == LibinputTabletToolType::Lens
        {
            self.update_proximity_state(device, &tool);
        }

        if self.has_status(TABLET_TOOL_OUT_OF_PROXIMITY)
            || self.has_status(TABLET_TOOL_OUT_OF_RANGE)
        {
            return;
        }

        if self.has_status(TABLET_TOOL_LEAVING_PROXIMITY) {
            // Release all stylus buttons
            self.state.borrow_mut().button_state.bits = [0; BUTTON_STATE_BYTES];
            self.set_status(TABLET_BUTTONS_RELEASED);
            if self.has_status(TABLET_TOOL_IN_CONTACT) {
                self.set_status(TABLET_TOOL_LEAVING_CONTACT);
            }
            self.apply_pressure_range_configuration(device, &tool, false);
        } else if !self.has_status(TABLET_TOOL_OUTSIDE_AREA) {
            if self.has_status(TABLET_TOOL_ENTERING_PROXIMITY) {
                // If we get into proximity outside the tablet area, we ignore
                // that whole sequence of events even if we later move into
                // the allowed area. This may be bad UX but it's complicated to
                // implement so let's wait for someone to actually complain
                // about it.
                //
                // We allow a margin of 3% (6mm on a 200mm tablet) to be
                // "within" the area - there we clip to the area but do not
                // ignore the sequence.
                let point = DeviceCoords {
                    x: device.ev_get_abs_info(ABS_X).map(|a| a.value).unwrap_or(0),
                    y: device.ev_get_abs_info(ABS_Y).map(|a| a.value).unwrap_or(0),
                };

                let margin = 0.03;
                if self.is_inside_area(&point, margin) {
                    self.mark_all_axes_changed(&tool);
                    self.update_pressure_range(device, &tool);
                    self.update_pressure_offset(device, &tool);
                    self.detect_pressure_offset(device, &tool);
                    self.detect_tool_contact(device, &tool);
                    self.sanitize_tablet_axes(device, &tool);
                } else {
                    self.set_status(TABLET_TOOL_OUTSIDE_AREA);
                    self.unset_status(TABLET_TOOL_ENTERING_PROXIMITY);
                }
            } else if self.has_status(TABLET_AXES_UPDATED) {
                self.update_pressure_offset(device, &tool);
                self.detect_tool_contact(device, &tool);
                self.sanitize_tablet_axes(device, &tool);
            }
        }

        if !self.has_status(TABLET_TOOL_OUTSIDE_AREA) {
            self.send_events(&tool, device, time);
        }

        if self.has_status(TABLET_TOOL_LEAVING_PROXIMITY) {
            self.set_status(TABLET_TOOL_OUT_OF_PROXIMITY);
            self.unset_status(TABLET_TOOL_LEAVING_PROXIMITY);
            self.unset_status(TABLET_TOOL_OUTSIDE_AREA);

            self.reset_changed_axes();

            tablet_change_to_left_handed(device);
            tablet_apply_rotation(device);
            tablet_change_area(device);
            self.state.borrow_mut().history.count = 0;
            tablet_tool_apply_eraser_button(self, &tool);
        }
    }

    fn set_touch_device_enabled(
        &self,
        which: EvdevArbitrationState,
        rect: Option<&PhysRect>,
        time: Usec,
    ) {
        let Some(touch_device) = self.state.borrow().touch_device.try_lock_sp() else {
            return;
        };

        self.state.borrow_mut().arbitration = which;

        touch_device.dispatch_touch_arbitration_toggle(which, rect, time);
    }

    fn toggle_touch_device(&self, device: &EvdevDevice, time: Usec) {
        let which;
        let r;
        let mut rect: Option<&PhysRect> = None;

        let (status, tilt_x, arbitration) = {
            let st = self.state.borrow();
            (st.status, st.axes.tilt.x, st.arbitration)
        };

        // PORT: upstream also tests `tablet_has_status(tablet, TABLET_NONE)`, which is `status & 0`, always false
        if status & TABLET_TOOL_OUT_OF_RANGE != 0
            || status & TABLET_TOOL_LEAVING_PROXIMITY != 0
            || status & TABLET_TOOL_OUT_OF_PROXIMITY != 0
        {
            which = EvdevArbitrationState::NotActive;
        } else if tilt_x == 0.0 {
            which = EvdevArbitrationState::IgnoreAll;
        } else if arbitration != EvdevArbitrationState::IgnoreRect {
            // This enables rect-based arbitration, updates are sent
            // elsewhere
            r = self.calculate_arbitration_rect(device);
            rect = Some(&r);
            which = EvdevArbitrationState::IgnoreRect;
        } else {
            return;
        }

        self.set_touch_device_enabled(which, rect, time);
    }

    fn reset_state(&self) {
        let mut st = self.state.borrow_mut();

        // Update state
        st.prev_button_state = st.button_state;
        st.status &= !TABLET_TOOL_UPDATED;

        if st.button_state == ButtonState::default() {
            st.status &= !TABLET_BUTTONS_DOWN;
        } else {
            st.status |= TABLET_BUTTONS_DOWN;
        }
    }

    fn process_event(&self, device: &EvdevDevice, e: &EvdevEvent, time: Usec) {
        let type_ = evdev_event_type(e) as u32;
        match type_ {
            EV_ABS => self.process_absolute(device, e, time),
            EV_REL => self.process_relative(device, e, time),
            EV_KEY => self.process_key(device, e, time),
            EV_MSC => self.process_misc(device, e, time),
            EV_SYN => {
                self.flush(device, time);
                self.toggle_touch_device(device, time);
                self.reset_state();
            }
            _ => {
                crate::evdev_log_error!(
                    device,
                    "Unexpected event type {} ({:#x})\n",
                    evdev_event_get_type_name(e).unwrap_or("?"),
                    evdev_event_type(e)
                );
            }
        }
    }

    // --- the dispatch interface (`tablet_interface`) ---

    /// `process`
    pub fn process(&self, device: &EvdevDevice, frame: &EvdevFrame, time: Usec) {
        for e in evdev_frame_get_events(frame) {
            self.process_event(device, e, time);
        }
    }

    /// `suspend`
    pub fn suspend(&self, device: &EvdevDevice) {
        let li = tablet_libinput_context(device);
        let now = libinput_now(&li);

        self.set_touch_device_enabled(EvdevArbitrationState::NotActive, None, now);

        if !self.has_status(TABLET_TOOL_OUT_OF_PROXIMITY) {
            self.set_status(TABLET_TOOL_LEAVING_PROXIMITY);
            self.flush(device, libinput_now(&li));
        }
    }

    /// `remove`
    pub fn remove(&self, device: &EvdevDevice) {
        let libinput = tablet_libinput_context(device);
        let me = device.base.self_.get();

        for tool in self.tool_list.snapshot() {
            if tool.last_device.get() == me {
                tool.last_device.reset();
            }
        }

        for tool in libinput.tool_list.snapshot() {
            if tool.last_device.get() == me {
                tool.last_device.reset();
            }
        }
    }

    /// `destroy`
    pub fn destroy(&self) {
        // each tool is unref'ed when the list's reference is dropped
        self.tool_list.clear();
    }

    fn setup_touch_arbitration(&self, device: &EvdevDevice, new_device: &EvdevDevice) {
        // We enable touch arbitration with the first touch screen/external
        // touchpad we see. This may be wrong in some cases, so we have some
        // heuristics in case we find a "better" device.
        let current = self.state.borrow().touch_device.try_lock_sp();
        if let Some(current) = current {
            let group1: Sp<LibinputDeviceGroup> = libinput_device_get_device_group(device);
            let group2: Sp<LibinputDeviceGroup> = libinput_device_get_device_group(new_device);

            // same phsical device? -> better, otherwise keep the one we have
            if group1 != group2 {
                return;
            }

            // We found a better device, let's swap it out
            let li = tablet_libinput_context(device);
            self.set_touch_device_enabled(
                EvdevArbitrationState::NotActive,
                None,
                libinput_now(&li),
            );
            crate::evdev_log_debug!(
                device,
                "touch-arbitration: removing pairing for {}<->{}\n",
                device.dev_name(),
                current.dev_name()
            );
        }

        crate::evdev_log_debug!(
            device,
            "touch-arbitration: activated for {}<->{}\n",
            device.dev_name(),
            new_device.dev_name()
        );
        if let Some(new) = new_device.base.self_.get().try_lock_sp() {
            self.state.borrow_mut().touch_device = new.downgrade();
        }
    }

    fn setup_rotation(&self, device: &EvdevDevice, new_device: &EvdevDevice) {
        let group1 = libinput_device_get_device_group(device);
        let group2 = libinput_device_get_device_group(new_device);

        let no_touch_device = self
            .state
            .borrow()
            .rotation
            .touch_device
            .try_lock_sp()
            .is_none();
        if no_touch_device && group1 == group2 {
            crate::evdev_log_debug!(
                device,
                "tablet-rotation: {} will rotate {}\n",
                device.dev_name(),
                new_device.dev_name()
            );
            self.state.borrow_mut().rotation.touch_device = new_device.base.self_.get();

            if crate::libinput::libinput_device_config_left_handed_get(new_device) != 0 {
                self.state
                    .borrow_mut()
                    .rotation
                    .touch_device_left_handed_state = true;
                tablet_change_rotation(device, Notify::DoNotify);
            }
        }
    }

    /// `device_added`
    pub fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        let is_touchscreen = added_device.dev_has_touch_capability();
        let is_ext_touchpad =
            added_device.dev_has_pointer_capability() && added_device.dev_is_external_touchpad();

        if is_touchscreen || is_ext_touchpad {
            self.setup_touch_arbitration(device, added_device);
        }

        if is_ext_touchpad {
            self.setup_rotation(device, added_device);
        }
    }

    /// `device_removed`
    pub fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        let removed = removed_device.base.self_.get();

        if self.state.borrow().touch_device == removed {
            self.state.borrow_mut().touch_device = Wp::default();
        }

        if self.state.borrow().rotation.touch_device == removed {
            {
                let mut st = self.state.borrow_mut();
                st.rotation.touch_device = Wp::default();
                st.rotation.touch_device_left_handed_state = false;
            }
            tablet_change_rotation(device, Notify::DoNotify);
        }
    }

    /// `post_added` (`tablet_check_initial_proximity`)
    pub fn post_added(&self, device: &EvdevDevice) {
        let mut state = 0;
        let mut found: Option<LibinputTabletToolType> = None;

        for tool in LibinputTabletToolType::Pen as u32..=LIBINPUT_TABLET_TOOL_TYPE_MAX {
            let Some(tool_type) = tool_type_from_u32(tool) else {
                continue;
            };
            let code = tablet_tool_to_evcode(tool_type);

            // we only expect one tool to be in proximity at a time
            if let Some(v) = device.ev_fetch_event_value(EV_KEY, code) {
                if v != 0 {
                    state = v;
                    let mut st = self.state.borrow_mut();
                    st.tool_state = bit(tool);
                    st.prev_tool_state = bit(tool);
                    found = Some(tool_type);
                    break;
                }
            }
        }

        let Some(tool) = found else { return };
        if self.state.borrow().tool_state == 0 {
            return;
        }

        self.update_tool(tool, state != 0);

        let id = device.ev_get_event_value(EV_ABS, ABS_MISC);
        let mut st = self.state.borrow_mut();
        st.current_tool.id = id as u32;

        // we can't fetch MSC_SERIAL from the kernel, so we set the serial
        // to 0 for now. On the first real event from the device we get the
        // serial (if any) and that event will be converted into a proximity
        // event
        st.current_tool.serial = 0;
    }

    /// `left_handed_toggle` (`tablet_left_handed_toggled`): called when the touchpad toggles to left-handed.
    pub fn left_handed_toggled(&self, device: &EvdevDevice, left_handed_enabled: bool) {
        if self
            .state
            .borrow()
            .rotation
            .touch_device
            .try_lock_sp()
            .is_none()
        {
            return;
        }

        crate::evdev_log_debug!(
            device,
            "tablet-rotation: touchpad is {}\n",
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
        self.state
            .borrow_mut()
            .rotation
            .touch_device_left_handed_state = left_handed_enabled;
        tablet_change_rotation(device, Notify::DontNotify);
    }
}

fn set_pressure_offset(
    threshold: &mut LibinputTabletToolPressureThreshold,
    offset_in_percent: PressureOffset,
) {
    threshold.offset = offset_in_percent;
    threshold.has_offset = true;

    // Adjust the tresholds accordingly - we use the same gap (4% in
    // device coordinates) between upper and lower as before which isn't
    // technically correct (our range shrunk) but it's easy to calculate.
    let units = pressure_offset_to_absinfo(offset_in_percent, &threshold.abs_pressure);
    let gap = threshold.threshold.upper - threshold.threshold.lower;
    threshold.threshold.lower = units;
    threshold.threshold.upper = units + gap;
}

// --- creation ---

/// `tablet_area_*` (`struct libinput_device_config_area`)
struct TabletAreaConfig {
    tablet: Wp<TabletDispatch>,
}

impl ConfigArea for TabletAreaConfig {
    fn has_rectangle(&self, _device: &EvdevDevice) -> i32 {
        1
    }

    fn set_rectangle(
        &self,
        device: &EvdevDevice,
        rectangle: &LibinputConfigAreaRectangle,
    ) -> LibinputConfigStatus {
        let tablet = self.tablet.pin();

        if rectangle.x1 >= rectangle.x2 || rectangle.y1 >= rectangle.y2 {
            return LibinputConfigStatus::Invalid;
        }

        if rectangle.x1 < 0.0 || rectangle.x2 > 1.0 || rectangle.y1 < 0.0 || rectangle.y2 > 1.0 {
            return LibinputConfigStatus::Invalid;
        }

        tablet.state.borrow_mut().area.want_rect = *rectangle;

        tablet_change_area(device);

        LibinputConfigStatus::Success
    }

    fn get_rectangle(&self, _device: &EvdevDevice) -> LibinputConfigAreaRectangle {
        self.tablet.pin().state.borrow().area.rect
    }

    fn get_default_rectangle(&self, _device: &EvdevDevice) -> LibinputConfigAreaRectangle {
        LibinputConfigAreaRectangle {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }
}

/// `tablet_accel_config_get_profiles`: the tablet accel config allows no profile selection.
pub fn tablet_accel_config_get_profiles(_device: &EvdevDevice) -> u32 {
    LibinputConfigAccelProfile::None as u32
}

/// `tablet_accel_config_set_profile`
pub fn tablet_accel_config_set_profile(
    _device: &EvdevDevice,
    _profile: LibinputConfigAccelProfile,
) -> LibinputConfigStatus {
    LibinputConfigStatus::Unsupported
}

/// `tablet_accel_config_get_profile`
pub fn tablet_accel_config_get_profile(_device: &EvdevDevice) -> LibinputConfigAccelProfile {
    LibinputConfigAccelProfile::None
}

/// `tablet_accel_config_get_default_profile`
pub fn tablet_accel_config_get_default_profile(
    _device: &EvdevDevice,
) -> LibinputConfigAccelProfile {
    LibinputConfigAccelProfile::None
}

/// The accel config of the tablet and totem devices: the evdev accel config (speed) with the profile hooks
/// replaced by `tablet_accel_config_*`, so no profile can be selected.
pub struct NoProfileAccelConfig;

impl ConfigAccel for NoProfileAccelConfig {
    fn available(&self, device: &EvdevDevice) -> i32 {
        EvdevAccelConfig.available(device)
    }
    fn set_speed(&self, device: &EvdevDevice, speed: f64) -> LibinputConfigStatus {
        EvdevAccelConfig.set_speed(device, speed)
    }
    fn get_speed(&self, device: &EvdevDevice) -> f64 {
        EvdevAccelConfig.get_speed(device)
    }
    fn get_default_speed(&self, device: &EvdevDevice) -> f64 {
        EvdevAccelConfig.get_default_speed(device)
    }
    fn get_profiles(&self, device: &EvdevDevice) -> u32 {
        tablet_accel_config_get_profiles(device)
    }
    fn set_profile(
        &self,
        device: &EvdevDevice,
        profile: LibinputConfigAccelProfile,
    ) -> LibinputConfigStatus {
        tablet_accel_config_set_profile(device, profile)
    }
    fn get_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        tablet_accel_config_get_profile(device)
    }
    fn get_default_profile(&self, device: &EvdevDevice) -> LibinputConfigAccelProfile {
        tablet_accel_config_get_default_profile(device)
    }
    fn set_accel_config(
        &self,
        device: &EvdevDevice,
        accel_config: &LibinputConfigAccel,
    ) -> LibinputConfigStatus {
        EvdevAccelConfig.set_accel_config(device, accel_config)
    }
}

fn tablet_reject_device(device: &EvdevDevice) -> bool {
    let has_xy = device.ev_has_event_code(EV_ABS, ABS_X) && device.ev_has_event_code(EV_ABS, ABS_Y);
    let has_pen = device.ev_has_event_code(EV_KEY, BTN_TOOL_PEN);
    let has_btn_stylus = device.ev_has_event_code(EV_KEY, BTN_STYLUS);
    let has_size = device.dev_get_size().is_some();

    if has_xy && (has_pen || has_btn_stylus) && has_size {
        return false;
    }

    crate::evdev_log_bug_libinput!(
        device,
        "missing tablet capabilities:{}{}{}{}. Ignoring this device.\n",
        if has_xy { "" } else { " xy" },
        if has_pen { "" } else { " pen" },
        if has_btn_stylus { "" } else { " btn-stylus" },
        if has_size { "" } else { " resolution" }
    );
    true
}

fn tablet_fix_tilt(device: &EvdevDevice) {
    if device.ev_has_event_code(EV_ABS, ABS_TILT_X) != device.ev_has_event_code(EV_ABS, ABS_TILT_Y)
    {
        device.ev_disable_event_code(EV_ABS, ABS_TILT_X);
        device.ev_disable_event_code(EV_ABS, ABS_TILT_Y);
        return;
    }

    if !device.ev_has_event_code(EV_ABS, ABS_TILT_X) {
        return;
    }

    // Wacom has three types of devices:
    // - symmetrical: [-90, 90], like the ISDv4 524c
    // - asymmetrical: [-64, 63], like the Cintiq l3HDT
    // - zero-based: [0, 127], like the Cintiq 12WX
    //
    // Note how the latter two cases have an even range and thus do
    // not have a logical center value. But this is tilt and at
    // least in the asymmetrical case we assume that hardware zero
    // means vertical. So we cheat and adjust the range depending
    // on whether it's odd, then use the center value.
    //
    // Since it's always the max that's one too low let's go with that and
    // fix it if we run into a device where that isn't the case.
    for axis in ABS_TILT_X..=ABS_TILT_Y {
        let mut abs = device.ev_get_abs_info(axis).expect("tilt axis present");

        // Don't touch axes reporting radians
        if abs.resolution != 0 {
            continue;
        }

        if (absinfo_range(&abs) as i32) % 2 == 1 {
            continue;
        }

        abs.maximum += 1;
        device.ev_set_abs_info(axis, &abs);

        crate::evdev_log_debug!(
            device,
            "Adjusting {} range to [{}, {}]\n",
            crate::evdev_names::libevdev_event_code_get_name(EV_ABS, axis).unwrap_or("?"),
            abs.minimum,
            abs.maximum
        );
    }
}

fn tablet_init_smoothing(
    device: &EvdevDevice,
    tablet: &TabletDispatch,
    is_aes: bool,
    is_virtual: bool,
) {
    let mut history_size = TABLET_HISTORY_LENGTH;

    // By default, always enable smoothing except on AES or uinput devices.
    // AttrTabletSmoothing can override this, if necessary.
    let use_smoothing = match libinput_device_get_quirks(device)
        .and_then(|q| quirks_get_bool(&q, Quirk::AttrTabletSmoothing))
    {
        Some(v) => v,
        None => !is_aes && !is_virtual,
    };

    // Setting the history size to 1 means we never do any actual smoothing.
    if !use_smoothing {
        history_size = 1;
    }

    tablet.state.borrow_mut().history.size = history_size;
}

fn tablet_init_area(tablet: &Sp<TabletDispatch>, device: &EvdevDevice) {
    let rect = LibinputConfigAreaRectangle {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };
    {
        let mut st = tablet.state.borrow_mut();
        st.area.rect = rect;
        st.area.want_rect = rect;
        st.area.x = device.ev_get_abs_info(ABS_X).unwrap_or_default();
        st.area.y = device.ev_get_abs_info(ABS_Y).unwrap_or_default();
    }

    if !device.ev_has_property(INPUT_PROP_DIRECT) {
        // PORT: the area config holds a weak reference to the dispatch (upstream embeds it in the struct).
        device.base.config.area.set(Some(Rc::new(TabletAreaConfig {
            tablet: tablet.downgrade(),
        })));
    }
}

fn tablet_init_proximity_threshold(tablet: &TabletDispatch, device: &EvdevDevice) {
    // This rules out most of the bamboos and other devices, we're
    // pretty much down to
    if !device.ev_has_event_code(EV_KEY, BTN_TOOL_MOUSE)
        && !device.ev_has_event_code(EV_KEY, BTN_TOOL_LENS)
    {
        return;
    }

    // 42 is the default proximity threshold the xf86-input-wacom driver
    // uses for Intuos/Cintiq models. Graphire models have a threshold
    // of 10 but since they haven't been manufactured in ages and the
    // intersection of users having a graphire, running libinput and
    // wanting to use the mouse/lens cursor tool is small enough to not
    // worry about it for now. If we need to, we can introduce a udev
    // property later.
    //
    // Value is in device coordinates.
    tablet.state.borrow_mut().cursor_proximity_threshold = 42;
}

fn tablet_init_accel(device: &EvdevDevice) -> i32 {
    let x = device.ev_get_abs_info(ABS_X).unwrap_or_default();
    let y = device.ev_get_abs_info(ABS_Y).unwrap_or_default();

    // we override the profile hooks for accel configuration with hooks
    // that don't allow selection of profiles (tablet_accel_config_*)
    device.dev_init_tablet_accel(x.resolution, y.resolution)
}

fn tablet_init_left_handed(device: &EvdevDevice, wacom: Option<&Rc<WacomDevice>>) {
    // Without a libwacom entry the device is assumed to be reversible.
    let has_left_handed = wacom.is_none_or(|w| w.is_reversible());

    if has_left_handed {
        device.dev_init_left_handed(tablet_change_to_left_handed);
    }
}

fn tablet_is_display_tablet(wacom: Option<&Rc<WacomDevice>>) -> bool {
    wacom.is_none_or(|w| w.is_integrated_in_system_or_display())
}

fn tablet_is_aes(
    device: &EvdevDevice,
    wacom: Option<&(Rc<WacomDatabase>, Rc<WacomDevice>)>,
) -> bool {
    // Wacom-specific check for whether smoothing is required:
    // libwacom keeps all the AES pens in a single group, so any device
    // that supports AES pens will list all AES pens. 0x11 is one of the
    // lenovo pens so we use that as the flag of whether the tablet
    // is an AES tablet
    if let Some((db, dev)) = wacom {
        if device.dev_id_vendor() == VENDOR_ID_WACOM {
            return db.supports_stylus(dev, AES_STYLUS_ID);
        }
    }

    false
}

fn tablet_init(tablet: &Sp<TabletDispatch>, device: &EvdevDevice) -> i32 {
    tablet.state.borrow_mut().status = TABLET_NONE;
    tablet.state.borrow_mut().current_tool.type_ = None;

    if tablet_reject_device(device) {
        return -1;
    }

    let wacom = crate::libwacom::evdev_device_wacom_logged(device);

    let is_aes = tablet_is_aes(device, wacom.as_ref());
    let is_virtual = device.dev_is_virtual();
    let is_display_tablet = tablet_is_display_tablet(wacom.as_ref().map(|(_, dev)| dev));

    if !device.ev_has_event_code(EV_KEY, BTN_TOOL_PEN) {
        device.ev_enable_event_code(EV_KEY, BTN_TOOL_PEN);
    }

    // Our rotation code only works with Wacoms, let's wait until
    // someone shouts
    if device.dev_id_vendor() != VENDOR_ID_WACOM {
        device.ev_disable_event_code(EV_KEY, BTN_TOOL_MOUSE);
        device.ev_disable_event_code(EV_KEY, BTN_TOOL_LENS);
    }

    tablet_fix_tilt(device);
    if is_display_tablet || device.ev_has_property(INPUT_PROP_DIRECT) {
        device.dev_init_calibration();
    }
    tablet_init_area(tablet, device);
    tablet_init_proximity_threshold(tablet, device);
    if tablet_init_accel(device) != 0 {
        return -1;
    }

    device.dev_init_sendevents(&**tablet);
    tablet_init_left_handed(device, wacom.as_ref().map(|(_, dev)| dev));
    tablet_init_smoothing(device, tablet, is_aes, is_virtual);

    for axis in Axis::X as u32..=LIBINPUT_TABLET_TOOL_AXIS_MAX {
        if tablet.device_has_axis(device, axis_from_u32(axis)) {
            set_bit(&mut tablet.state.borrow_mut().axis_caps, axis as usize);
        }
    }

    tablet.set_status(TABLET_TOOL_OUT_OF_PROXIMITY);

    0
}

thread_local! {
    /// `static unsigned int tablet_ids` of `tablet_init`
    static TABLET_IDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `evdev_tablet_create`: returns a null pointer where upstream returns NULL.
pub fn evdev_tablet_create(device: &EvdevDevice) -> Sp<dyn EvdevDispatch> {
    let tablet_id = TABLET_IDS.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let tablet = make_shared(TabletDispatch {
        device: device.base.self_.get(),
        tablet_id,
        state: Mut::new(TabletState::default()),
        tool_list: Mut::new(Vec::new()),
        sendevents: EvdevDispatchSendevents::default(),
    });

    if tablet_init(&tablet, device) != 0 {
        tablet.destroy();
        return Sp::null();
    }

    upcast!(tablet, dyn EvdevDispatch)
}

#[allow(dead_code)]
fn _unused(_: Usec, _: Option<Bitmask>, _: PressureOffset, _: &Threshold, _: &PhysCoords) {
    let _ = (
        EVDEV_BTN_TOOL_FINGER,
        normalize_distance,
        normalize_slider,
        bitmask_is_empty,
    );
}

#[cfg(test)]
mod tests {
    //! The pure helpers of evdev-tablet.c. The upstream tests (test/test-tablet.c) need the litest
    //! harness and a simulated tablet device; they are not part of this file.
    use super::*;

    fn abs(minimum: i32, maximum: i32, value: i32, resolution: i32) -> InputAbsinfo {
        InputAbsinfo {
            value,
            minimum,
            maximum,
            fuzz: 0,
            flat: 0,
            resolution,
        }
    }

    #[test]
    fn tablet_axis_usage_mapping() {
        use crate::evdev_frame::{EVDEV_ABS_RX, evdev_usage_from};
        assert_eq!(
            evdev_usage_to_axis(evdev_usage_from(EVDEV_ABS_X)),
            Axis::X as u32
        );
        assert_eq!(
            evdev_usage_to_axis(evdev_usage_from(EVDEV_ABS_Z)),
            Axis::RotationZ as u32
        );
        assert_eq!(
            evdev_usage_to_axis(evdev_usage_from(EVDEV_ABS_WHEEL)),
            Axis::Slider as u32
        );
        assert_eq!(
            evdev_usage_to_axis(evdev_usage_from(EVDEV_REL_WHEEL)),
            Axis::RelWheel as u32
        );
        assert_eq!(
            evdev_usage_to_axis(evdev_usage_from(EVDEV_ABS_RX)),
            LIBINPUT_TABLET_TOOL_AXIS_NONE
        );
    }

    #[test]
    fn tablet_axis_evcode_roundtrip() {
        for axis in [
            Axis::X,
            Axis::Y,
            Axis::Distance,
            Axis::Pressure,
            Axis::TiltX,
            Axis::TiltY,
            Axis::RotationZ,
            Axis::Slider,
        ] {
            let code = axis_to_evcode(axis);
            let usage = crate::evdev_frame::evdev_usage_from_code(EV_ABS, code);
            assert_eq!(evdev_usage_to_axis(usage), axis as u32);
        }
    }

    #[test]
    fn tablet_tool_codes_and_names() {
        for v in LibinputTabletToolType::Pen as u32..=LIBINPUT_TABLET_TOOL_TYPE_MAX {
            let t = tool_type_from_u32(v).unwrap();
            let code = tablet_tool_to_evcode(t);
            let usage = crate::evdev_frame::evdev_usage_from_code(EV_KEY, code);
            assert_eq!(tablet_evdev_usage_to_tool(usage), t);
            assert!(!tablet_tool_type_to_string(t).is_empty());
        }
        assert_eq!(tool_type_from_u32(0), None);
        assert_eq!(
            tablet_tool_type_to_string(LibinputTabletToolType::Eraser),
            "eraser"
        );
    }

    #[test]
    fn tablet_history_pushes_until_full_and_smooths() {
        let mut st = TabletState::default();
        st.history.size = TABLET_HISTORY_LENGTH;

        let mut axes = TabletAxes {
            point: DeviceCoords { x: 100, y: 200 },
            ..Default::default()
        };
        axes.tilt.x = 8.0;
        // the first push fills the whole history
        tablet_history_push(&mut st, &axes);
        assert_eq!(st.history.count as usize, TABLET_HISTORY_LENGTH);
        for i in 0..TABLET_HISTORY_LENGTH {
            assert_eq!(
                tablet_history_get(&st, i).point,
                DeviceCoords { x: 100, y: 200 }
            );
        }

        axes.point = DeviceCoords { x: 140, y: 240 };
        tablet_history_push(&mut st, &axes);
        // most recent first
        assert_eq!(tablet_history_get(&st, 0).point.x, 140);
        assert_eq!(tablet_history_get(&st, 1).point.x, 100);
    }

    #[test]
    fn tablet_history_size_one_never_smooths() {
        let mut st = TabletState::default();
        st.history.size = 1;
        let axes = TabletAxes {
            point: DeviceCoords { x: 7, y: 9 },
            ..Default::default()
        };
        tablet_history_push(&mut st, &axes);
        assert_eq!(st.history.count, 1);
        assert_eq!(
            tablet_history_get(&st, 0).point,
            DeviceCoords { x: 7, y: 9 }
        );
    }

    #[test]
    fn button_state_pressed_released_masks() {
        let mut st = TabletState::default();
        set_bit(&mut st.prev_button_state.bits, 0x14b);
        set_bit(&mut st.button_state.bits, 0x14c);
        let pressed = tablet_get_pressed_buttons(&st);
        let released = tablet_get_released_buttons(&st);
        assert!(bit_is_set(&pressed.bits, 0x14c));
        assert!(!bit_is_set(&pressed.bits, 0x14b));
        assert!(bit_is_set(&released.bits, 0x14b));
        assert!(!bit_is_set(&released.bits, 0x14c));

        tablet_force_button_presses(&mut st);
        assert!(bit_is_set(&st.button_state.bits, 0x14b));
        assert!(bit_is_set(&st.button_state.bits, 0x14c));
        assert_eq!(st.prev_button_state, ButtonState::default());
    }

    #[test]
    fn axis_range_percentage_is_linear() {
        let a = abs(0, 1000, 0, 0);
        assert_eq!(axis_range_percentage(&a, 0.0), 0);
        assert_eq!(axis_range_percentage(&a, 50.0), 500);
        assert_eq!(axis_range_percentage(&a, 100.0), 1000);
        let b = abs(-100, 100, 0, 0);
        assert_eq!(axis_range_percentage(&b, 50.0), 0);
    }

    #[test]
    fn pressure_is_normalized_from_the_lower_threshold() {
        let th = LibinputTabletToolPressureThreshold {
            abs_pressure: abs(0, 1000, 0, 0),
            threshold: Threshold {
                upper: 50,
                lower: 10,
            },
            ..Default::default()
        };
        assert_eq!(normalize_pressure(&th, 10), 0.0);
        assert_eq!(normalize_pressure(&th, 1000), 1.0);
        assert_eq!(normalize_pressure(&th, 0), 0.0);
        let mid = normalize_pressure(&th, 505);
        assert!((mid - 0.5).abs() < 1e-9);
    }

    #[test]
    fn pressure_offset_moves_both_thresholds() {
        let mut th = LibinputTabletToolPressureThreshold {
            abs_pressure: abs(0, 1000, 0, 0),
            threshold: Threshold {
                upper: 50,
                lower: 10,
            },
            ..Default::default()
        };
        set_pressure_offset(&mut th, pressure_offset_from_double(0.1));
        assert!(th.has_offset);
        assert_eq!(th.threshold.lower, 100);
        // the gap of 40 units is kept
        assert_eq!(th.threshold.upper, 140);
    }

    #[test]
    fn pressure_heuristic_states_advance_to_done() {
        let mut s = PressureHeuristicState::Proxin1;
        for expected in [
            PressureHeuristicState::Proxin2,
            PressureHeuristicState::Decide,
            PressureHeuristicState::Done,
            PressureHeuristicState::Done,
        ] {
            s = heuristic_state_next(s);
            assert_eq!(s, expected);
        }
    }

    #[test]
    fn tilt_is_mapped_to_degrees() {
        // radians axis: units/radian resolution with a centered range
        let radians = abs(-90, 90, 90, 1);
        assert!((adjust_tilt(&radians) - rad2deg(90.0)).abs() < 1e-9);
        // wacom range [-64, 63] without resolution maps to +-64 degrees
        let wacom = abs(0, 127, 127, 0);
        assert!((adjust_tilt(&wacom) - 64.0).abs() < 1e-9);
        let wacom_min = abs(0, 127, 0, 0);
        assert!((adjust_tilt(&wacom_min) + 64.0).abs() < 1e-9);
    }

    #[test]
    fn slider_distance_and_degrees() {
        let a = abs(0, 100, 50, 0);
        assert!((normalize_slider(&a) - 0.0).abs() < 1e-9);
        assert!((normalize_distance(&a) - 0.5).abs() < 1e-9);
        let rot = abs(0, 359, 90, 0);
        assert!((convert_to_degrees(&rot, 90.0) - (90.0 / 360.0 * 360.0 + 90.0)).abs() < 1e-9);
        let wrap = abs(0, 359, 359, 0);
        assert!(convert_to_degrees(&wrap, 90.0) < 360.0);
    }

    #[test]
    fn invert_axis_mirrors_the_value() {
        assert_eq!(invert_axis(&abs(0, 100, 10, 0)), 90);
        assert_eq!(invert_axis(&abs(10, 110, 10, 0)), 110);
    }

    #[test]
    fn totem_tool_type_has_no_evcode() {
        // LIBINPUT_TABLET_TOOL_TYPE_MAX excludes the totem, which has no BTN_TOOL code
        assert_eq!(
            LIBINPUT_TABLET_TOOL_TYPE_MAX,
            LibinputTabletToolType::Lens as u32
        );
        assert_eq!(
            tool_type_from_u32(LibinputTabletToolType::Totem as u32),
            Some(LibinputTabletToolType::Totem)
        );
    }
}
