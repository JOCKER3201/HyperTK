// Ported from libinput 1.31.3 (MIT):
//   src/filter-touchpad-x230.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::{
    AccelProfileFunc, FilterScrollType, trackers_by_offset_mut, trackers_feed, trackers_init,
    trackers_velocity,
};
use crate::filter_private::{
    MotionFilter, MotionFilterBase, PointerTrackers, min, normalize_for_dpi, v_us2ms,
    v_usec_from_millis,
};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords, UNDEFINED_DIRECTION};
use crate::util_time::{Usec, usec_from_uint64_t};

// Trackpoint acceleration for the Lenovo x230. DO NOT TOUCH.
// This code is only invoked on the X230 and is quite flimsy,
// custom-designed to make this touchpad less terrible than the
// out-of-the-box experience. The x230 was released in 2013, it's
// not worth trying to optimize the code or de-duplicate the various
// copy-pastes.

// Default parameters for pointer acceleration profiles.

const DEFAULT_THRESHOLD: f64 = v_usec_from_millis(0.4); /* in units/us */
const MINIMUM_THRESHOLD: f64 = v_usec_from_millis(0.2); /* in units/us */
const DEFAULT_ACCELERATION: f64 = 2.0; /* unitless factor */
const DEFAULT_INCLINE: f64 = 1.1; /* unitless factor */

// for the Lenovo x230 custom accel. do not touch
const X230_THRESHOLD: f64 = v_usec_from_millis(0.4); /* in units/us */
const X230_ACCELERATION: f64 = 2.0; /* unitless factor */
const X230_INCLINE: f64 = 1.1; /* unitless factor */
const X230_MAGIC_SLOWDOWN: f64 = 0.4; /* unitless */
const X230_TP_MAGIC_LOW_RES_FACTOR: f64 = 4.0; /* unitless */

/// `struct pointer_accelerator_x230`
pub struct PointerAcceleratorX230 {
    base: MotionFilterBase,

    profile: AccelProfileFunc<PointerAcceleratorX230>,

    #[allow(dead_code)] // as upstream: stored, never read
    velocity: f64, /* units/us */
    last_velocity: f64, /* units/us */

    trackers: PointerTrackers,

    threshold: f64, /* units/us */
    accel: f64,     /* unitless factor */
    incline: f64,   /* incline of the function */

    dpi: i32,
}

/// Apply the acceleration profile to the given velocity.
///
/// `velocity` is in device-units per µs; returns a unitless acceleration factor, to be applied to the delta.
fn acceleration_profile(
    accel: &PointerAcceleratorX230,
    data: &dyn Any,
    velocity: f64,
    time: Usec,
) -> f64 {
    (accel.profile)(accel, data, velocity, time)
}

/// Calculate the acceleration factor for our current velocity, averaging
/// between our current and the most recent velocity to smoothen out changes.
///
/// `velocity` and `last_velocity` are in device-units per µs;
/// returns a unitless acceleration factor, to be applied to the delta.
fn calculate_acceleration(
    accel: &PointerAcceleratorX230,
    data: &dyn Any,
    velocity: f64,
    last_velocity: f64,
    time: Usec,
) -> f64 {
    // Use Simpson's rule to calculate the average acceleration between
    // the previous motion and the most recent.
    let mut factor = acceleration_profile(accel, data, velocity, time);
    factor += acceleration_profile(accel, data, last_velocity, time);
    factor += 4.0 * acceleration_profile(accel, data, (last_velocity + velocity) / 2.0, time);

    factor /= 6.0;

    factor /* unitless factor */
}

fn accelerator_filter_x230(
    accel: &mut PointerAcceleratorX230,
    raw: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    // This filter is a "do not touch me" filter. So the hack here is
    // just to replicate the old behavior before filters switched to
    // device-native dpi:
    // 1) convert from device-native to 1000dpi normalized
    // 2) run all calculation on 1000dpi-normalized data
    // 3) apply accel factor no normalized data
    let unaccelerated = normalize_for_dpi(raw, accel.dpi);
    let delta_normalized = DeviceFloatCoords {
        x: unaccelerated.x,
        y: unaccelerated.y,
    };

    trackers_feed(&mut accel.trackers, &delta_normalized, time);
    let velocity = trackers_velocity(&accel.trackers, time); /* units/us */
    let accel_factor = calculate_acceleration(accel, data, velocity, accel.last_velocity, time); /* unitless factor */
    accel.last_velocity = velocity;

    NormalizedCoords {
        x: accel_factor * delta_normalized.x,
        y: accel_factor * delta_normalized.y,
    }
}

fn accelerator_filter_constant_x230(
    accel: &mut PointerAcceleratorX230,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    let factor = X230_MAGIC_SLOWDOWN / X230_TP_MAGIC_LOW_RES_FACTOR;

    let mut normalized = normalize_for_dpi(unaccelerated, accel.dpi);
    normalized.x *= factor;
    normalized.y *= factor;

    normalized
}

fn accelerator_filter_scroll_x230(
    filter: &mut PointerAcceleratorX230,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
    type_: FilterScrollType,
) -> NormalizedCoords {
    // Scroll wheels were not historically accelerated and have different
    // units than button scrolling. Maintain the status quo and do not
    // accelerate wheel events.
    if type_ == FilterScrollType::Wheel {
        return NormalizedCoords {
            x: unaccelerated.x,
            y: unaccelerated.y,
        };
    }

    accelerator_filter_constant_x230(filter, unaccelerated, data, time)
}

fn accelerator_restart_x230(accel: &mut PointerAcceleratorX230, _data: &dyn Any, time: Usec) {
    for offset in 1..accel.trackers.ntrackers as u32 {
        let tracker = trackers_by_offset_mut(&mut accel.trackers, offset);
        tracker.time = usec_from_uint64_t(0);
        tracker.dir = 0;
        tracker.delta.x = 0.0;
        tracker.delta.y = 0.0;
    }

    let tracker = trackers_by_offset_mut(&mut accel.trackers, 0);
    tracker.time = time;
    tracker.dir = UNDEFINED_DIRECTION;
}

fn accelerator_set_speed_x230(
    accel_filter: &mut PointerAcceleratorX230,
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

pub fn touchpad_lenovo_x230_accel_profile(
    accel_filter: &PointerAcceleratorX230,
    _data: &dyn Any,
    mut speed_in: f64, /* 1000dpi-units/µs */
    _time: Usec,
) -> f64 {
    // Those touchpads presents an actual lower resolution that what is
    // advertised. We see some jumps from the cursor due to the big steps
    // in X and Y when we are receiving data.
    // Apply a factor to minimize those jumps at low speed, and try
    // keeping the same feeling as regular touchpads at high speed.
    // It still feels slower but it is usable at least
    let max_accel = accel_filter.accel * X230_TP_MAGIC_LOW_RES_FACTOR; /* unitless factor */
    let threshold = accel_filter.threshold / X230_TP_MAGIC_LOW_RES_FACTOR; /* units/us */
    let incline = accel_filter.incline * X230_TP_MAGIC_LOW_RES_FACTOR;

    // Note: the magic values in this function are obtained by
    // trial-and-error. No other meaning should be interpreted.
    // The calculation is a compressed form of
    // pointer_accel_profile_linear(), look at the git history of that
    // function for an explanation of what the min/max/etc. does.
    speed_in *= X230_MAGIC_SLOWDOWN / X230_TP_MAGIC_LOW_RES_FACTOR;

    let f1 = min(1.0, v_us2ms(speed_in) * 5.0); /* unitless */
    let f2 = 1.0 + (v_us2ms(speed_in) - v_us2ms(threshold)) * incline; /* unitless */

    let factor = min(max_accel, if f2 > 1.0 { f2 } else { f1 }); /* unitless */

    factor * X230_MAGIC_SLOWDOWN / X230_TP_MAGIC_LOW_RES_FACTOR
}

impl MotionFilter for PointerAcceleratorX230 {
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
        accelerator_filter_x230(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        accelerator_filter_constant_x230(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        accelerator_filter_scroll_x230(self, unaccelerated, data, time, type_)
    }

    fn restart(&mut self, data: &dyn Any, time: Usec) {
        accelerator_restart_x230(self, data, time);
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        accelerator_set_speed_x230(self, speed_adjustment)
    }
}

/// The Lenovo x230 has a bad touchpad. This accel method has been
/// trial-and-error'd, any changes to it will require re-testing everything.
/// Don't touch this.
pub fn create_pointer_accelerator_filter_lenovo_x230(
    dpi: i32,
    use_velocity_averaging: bool,
) -> Box<dyn MotionFilter> {
    let mut filter = PointerAcceleratorX230 {
        base: MotionFilterBase::default(),
        profile: touchpad_lenovo_x230_accel_profile,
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

    filter.threshold = X230_THRESHOLD;
    filter.accel = X230_ACCELERATION; /* unitless factor */
    filter.incline = X230_INCLINE; /* incline of the acceleration function */
    filter.dpi = dpi;

    Box::new(filter)
}
