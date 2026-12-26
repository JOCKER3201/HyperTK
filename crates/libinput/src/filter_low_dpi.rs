// Ported from libinput 1.31.3 (MIT):
//   src/filter-low-dpi.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::{
    AccelProfileFunc, FilterScrollType, calculate_acceleration_simpsons, trackers_feed,
    trackers_init, trackers_reset, trackers_velocity,
};
use crate::filter_private::{
    DEFAULT_MOUSE_DPI, MotionFilter, MotionFilterBase, PointerTrackers, min, v_us2ms,
    v_usec_from_millis,
};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords};
use crate::util_time::Usec;

// Default parameters for pointer acceleration profiles.

const DEFAULT_THRESHOLD: f64 = v_usec_from_millis(0.4); /* in units/us */
const MINIMUM_THRESHOLD: f64 = v_usec_from_millis(0.2); /* in units/us */
const DEFAULT_ACCELERATION: f64 = 2.0; /* unitless factor */
const DEFAULT_INCLINE: f64 = 1.1; /* unitless factor */

/// `struct pointer_accelerator_low_dpi`
pub struct PointerAcceleratorLowDpi {
    base: MotionFilterBase,

    profile: AccelProfileFunc<PointerAcceleratorLowDpi>,

    #[allow(dead_code)] // as upstream: stored, never read
    velocity: f64, /* units/us */
    last_velocity: f64, /* units/us */

    trackers: PointerTrackers,

    threshold: f64, /* units/us */
    accel: f64,     /* unitless factor */
    incline: f64,   /* incline of the function */

    dpi: i32,
}

/// Custom acceleration function for mice < 1000dpi.
/// At slow motion, a single device unit causes a one-pixel movement.
/// The threshold/max accel depends on the DPI, the smaller the DPI the
/// earlier we accelerate and the higher the maximum acceleration is. Result:
/// at low speeds we get pixel-precision, at high speeds we get approx. the
/// same movement as a high-dpi mouse.
///
/// Note: data fed to this function is in device units, not normalized.
pub fn pointer_accel_profile_linear_low_dpi(
    accel_filter: &PointerAcceleratorLowDpi,
    _data: &dyn Any,
    speed_in: f64, /* in device units (units/us) */
    _time: Usec,
) -> f64 {
    let mut max_accel = accel_filter.accel; /* unitless factor */
    let mut threshold = accel_filter.threshold; /* units/us */
    let incline = accel_filter.incline;
    let dpi_factor = accel_filter.dpi as f64 / DEFAULT_MOUSE_DPI as f64;
    let mut factor: f64; /* unitless */

    // dpi_factor is always < 1.0, increase max_accel, reduce
    // the threshold so it kicks in earlier
    max_accel /= dpi_factor;
    threshold *= dpi_factor;

    // see pointer_accel_profile_linear for a long description
    if v_us2ms(speed_in) < 0.07 {
        factor = 10.0 * v_us2ms(speed_in) + 0.3;
    } else if speed_in < threshold {
        factor = 1.0;
    } else {
        factor = incline * v_us2ms(speed_in - threshold) + 1.0;
    }

    factor = min(max_accel, factor);

    factor
}

fn calculate_acceleration_factor(
    accel: &mut PointerAcceleratorLowDpi,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> f64 {
    trackers_feed(&mut accel.trackers, unaccelerated, time);
    let velocity = trackers_velocity(&accel.trackers, time); /* units/us in device-native dpi*/
    let accel_factor = calculate_acceleration_simpsons(
        &*accel,
        accel.profile,
        data,
        velocity,
        accel.last_velocity,
        time,
    );
    accel.last_velocity = velocity;

    accel_factor
}

fn accelerator_filter_low_dpi(
    accel: &mut PointerAcceleratorLowDpi,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    // Accelerate for device units and return device units
    let accel_factor = calculate_acceleration_factor(accel, unaccelerated, data, time);

    NormalizedCoords {
        x: accel_factor * unaccelerated.x,
        y: accel_factor * unaccelerated.y,
    }
}

fn accelerator_filter_constant(
    _filter: &mut PointerAcceleratorLowDpi,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    NormalizedCoords {
        x: unaccelerated.x,
        y: unaccelerated.y,
    }
}

fn accelerator_filter_scroll(
    filter: &mut PointerAcceleratorLowDpi,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
    _type: FilterScrollType,
) -> NormalizedCoords {
    accelerator_filter_constant(filter, unaccelerated, data, time)
}

fn accelerator_restart(accel: &mut PointerAcceleratorLowDpi, _data: &dyn Any, time: Usec) {
    trackers_reset(&mut accel.trackers, time);
}

fn accelerator_set_speed(
    accel_filter: &mut PointerAcceleratorLowDpi,
    speed_adjustment: f64,
) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    // Note: the numbers below are nothing but trial-and-error magic,
    // don't read more into them other than "they mostly worked ok"

    // delay when accel kicks in
    accel_filter.threshold = DEFAULT_THRESHOLD - v_usec_from_millis(0.25) * speed_adjustment;
    if accel_filter.threshold < MINIMUM_THRESHOLD {
        accel_filter.threshold = MINIMUM_THRESHOLD;
    }

    // adjust max accel factor
    accel_filter.accel = DEFAULT_ACCELERATION + speed_adjustment * 1.5;

    // higher speed -> faster to reach max
    accel_filter.incline = DEFAULT_INCLINE + speed_adjustment * 0.75;

    accel_filter.base.speed_adjustment = speed_adjustment;
    true
}

impl MotionFilter for PointerAcceleratorLowDpi {
    fn base(&self) -> &MotionFilterBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut MotionFilterBase {
        &mut self.base
    }

    fn type_(&self) -> LibinputConfigAccelProfile {
        LibinputConfigAccelProfile::Adaptive
    }

    fn filter(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        accelerator_filter_low_dpi(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        accelerator_filter_constant(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        accelerator_filter_scroll(self, unaccelerated, data, time, type_)
    }

    fn restart(&mut self, data: &dyn Any, time: Usec) {
        accelerator_restart(self, data, time);
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        accelerator_set_speed(self, speed_adjustment)
    }
}

fn create_default_filter(dpi: i32, use_velocity_averaging: bool) -> PointerAcceleratorLowDpi {
    let mut filter = PointerAcceleratorLowDpi {
        base: MotionFilterBase::default(),
        profile: pointer_accel_profile_linear_low_dpi,
        velocity: 0.0,
        last_velocity: 0.0,
        trackers: PointerTrackers::default(),
        threshold: 0.0,
        accel: 0.0,
        incline: 0.0,
        dpi: 0,
    };

    trackers_init(
        &mut filter.trackers,
        if use_velocity_averaging { 16 } else { 2 },
    );

    filter.threshold = DEFAULT_THRESHOLD;
    filter.accel = DEFAULT_ACCELERATION;
    filter.incline = DEFAULT_INCLINE;
    filter.dpi = dpi;

    filter
}

pub fn create_pointer_accelerator_filter_linear_low_dpi(
    dpi: i32,
    use_velocity_averaging: bool,
) -> Box<dyn MotionFilter> {
    let mut filter = create_default_filter(dpi, use_velocity_averaging);

    filter.profile = pointer_accel_profile_linear_low_dpi;

    Box::new(filter)
}
