// Ported from libinput 1.31.3 (MIT):
//   src/filter-private.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct motion_filter` plus `struct motion_filter_interface` become the `MotionFilter` trait
// PORT: (the interface, with default bodies where upstream leaves a member NULL) and `MotionFilterBase`
// PORT: (the shared `speed_adjustment` member); each filter embeds a `base: MotionFilterBase`.
// PORT: `void *data` is `&dyn Any`: callers pass the device, the touchpad dispatch or the tablet tool, and
// PORT: pass `&()` where upstream passes NULL. Only the tablet filter looks at it.
// PORT: `struct pointer_delta_smoothener` is a plain value held in an `Option` instead of a heap pointer.
// PORT: the `min`/`max`/`DEFAULT_MOUSE_DPI` helpers of `libinput-util.h` that the filters need live here.

use std::any::Any;

use crate::filter::FilterScrollType;
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, LibinputConfigAccel, NormalizedCoords};
use crate::util_time::Usec;

/// `DEFAULT_MOUSE_DPI` of `libinput-util.h`.
pub const DEFAULT_MOUSE_DPI: i32 = 1000;

/// The `min()` macro of `util-macros.h`: `(a < b) ? a : b`, which differs from `f64::min` for NaN.
pub fn min<T: PartialOrd>(a: T, b: T) -> T {
    if a < b { a } else { b }
}

/// The `max()` macro of `util-macros.h`: `(a > b) ? a : b`, which differs from `f64::max` for NaN.
pub fn max<T: PartialOrd>(a: T, b: T) -> T {
    if a > b { a } else { b }
}

/// `struct motion_filter`: the members every filter shares.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotionFilterBase {
    /// Normalized [-1, 1]
    pub speed_adjustment: f64,
}

/// `struct motion_filter_interface` and the `struct motion_filter` that points at it.
///
/// Every filter struct embeds a [`MotionFilterBase`] and implements this trait; a filter is held as a
/// `Box<dyn MotionFilter>` and dropping the box is `filter_destroy`.
pub trait MotionFilter {
    fn base(&self) -> &MotionFilterBase;
    fn base_mut(&mut self) -> &mut MotionFilterBase;

    /// `.type`
    fn type_(&self) -> LibinputConfigAccelProfile;

    /// `.filter`
    fn filter(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords;

    /// `.filter_constant`. A NULL member upstream, calling it crashes there and panics here.
    fn filter_constant(
        &mut self,
        _unaccelerated: &DeviceFloatCoords,
        _data: &dyn Any,
        _time: Usec,
    ) -> NormalizedCoords {
        panic!("motion filter has no constant filter (NULL .filter_constant upstream)")
    }

    /// `.filter_scroll`. A NULL member upstream, calling it crashes there and panics here.
    fn filter_scroll(
        &mut self,
        _unaccelerated: &DeviceFloatCoords,
        _data: &dyn Any,
        _time: Usec,
        _type: FilterScrollType,
    ) -> NormalizedCoords {
        panic!("motion filter has no scroll filter (NULL .filter_scroll upstream)")
    }

    /// `.restart`; a NULL member (no-op) by default.
    fn restart(&mut self, _data: &dyn Any, _time: Usec) {}

    /// `.set_speed`
    fn set_speed(&mut self, speed_adjustment: f64) -> bool;

    /// `.set_accel_config`; a NULL member (always false) by default.
    fn set_accel_config(&mut self, _accel_config: &LibinputConfigAccel) -> bool {
        false
    }
}

/// `struct pointer_tracker`
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerTracker {
    /// Delta to most recent event
    pub delta: DeviceFloatCoords,
    /// us
    pub time: Usec,
    pub dir: u32,
}

/// `struct pointer_delta_smoothener`: for smoothing timestamps from devices with unreliable timing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerDeltaSmoothener {
    pub threshold: Usec,
    pub value: Usec,
}

pub fn pointer_delta_smoothener_create(
    event_delta_smooth_threshold: Usec,
    event_delta_smooth_value: Usec,
) -> PointerDeltaSmoothener {
    PointerDeltaSmoothener {
        threshold: event_delta_smooth_threshold,
        value: event_delta_smooth_value,
    }
}

/// `struct pointer_trackers`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointerTrackers {
    pub trackers: Vec<PointerTracker>,
    pub ntrackers: usize,
    pub cur_tracker: u32,

    pub smoothener: Option<PointerDeltaSmoothener>,
}

/// Convert speed/velocity from units/us to units/ms
pub const fn v_us2ms(units_per_us: f64) -> f64 {
    units_per_us * 1000.0
}

pub const fn v_us2s(units_per_us: f64) -> f64 {
    units_per_us * 1000000.0
}

/// Convert speed/velocity from units/ms to units/us
pub const fn v_usec_from_millis(units_per_ms: f64) -> f64 {
    units_per_ms / 1000.0
}

pub fn normalize_for_dpi(coords: &DeviceFloatCoords, dpi: i32) -> NormalizedCoords {
    NormalizedCoords {
        x: coords.x * DEFAULT_MOUSE_DPI as f64 / dpi as f64,
        y: coords.y * DEFAULT_MOUSE_DPI as f64 / dpi as f64,
    }
}
