// Ported from libinput 1.31.3 (MIT):
//   src/filter-mouse.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::{
    AccelProfileFunc, FilterScrollType, calculate_acceleration_simpsons, trackers_feed,
    trackers_init, trackers_reset, trackers_velocity,
};
use crate::filter_private::{
    MotionFilter, MotionFilterBase, PointerTrackers, min, normalize_for_dpi, v_us2ms,
    v_usec_from_millis,
};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords};
use crate::util_time::Usec;

// Default parameters for pointer acceleration profiles.

const DEFAULT_THRESHOLD: f64 = v_usec_from_millis(0.4); /* in 1000dpi units/us */
const MINIMUM_THRESHOLD: f64 = v_usec_from_millis(0.2); /* in 1000dpi units/us */
const DEFAULT_ACCELERATION: f64 = 2.0; /* unitless factor */
const DEFAULT_INCLINE: f64 = 1.1; /* unitless factor */

/// `struct pointer_accelerator`
pub struct PointerAccelerator {
    base: MotionFilterBase,

    profile: AccelProfileFunc<PointerAccelerator>,

    #[allow(dead_code)] // as upstream: stored, never read
    velocity: f64, /* units/us */
    last_velocity: f64, /* units/us */

    trackers: PointerTrackers,

    threshold: f64, /* 1000dpi units/us */
    accel: f64,     /* unitless factor */
    incline: f64,   /* incline of the function */

    dpi: i32,
}

/// Calculate the acceleration factor for the given delta with the timestamp.
///
/// `unaccelerated` is the raw delta in the device's dpi (here already normalized, see below);
/// returns a unitless acceleration factor, to be applied to the delta.
fn calculate_acceleration_factor(
    accel: &mut PointerAccelerator,
    unaccelerated: &NormalizedCoords,
    data: &dyn Any,
    time: Usec,
) -> f64 {
    // The trackers API need device_float_coords, but note that we have
    // normalized coordinates
    let unaccel = DeviceFloatCoords {
        x: unaccelerated.x,
        y: unaccelerated.y,
    };
    trackers_feed(&mut accel.trackers, &unaccel, time);
    let velocity = trackers_velocity(&accel.trackers, time); /* units/us in normalized 1000dpi units*/
    // This will call into our pointer_accel_profile_linear() profile func
    let accel_factor = calculate_acceleration_simpsons(
        &*accel,
        accel.profile,
        data,
        velocity,            /* normalized coords */
        accel.last_velocity, /* normalized coords */
        time,
    );
    accel.last_velocity = velocity;

    accel_factor
}

fn accelerator_filter_linear(
    accel: &mut PointerAccelerator,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    // Accelerate for normalized units and return normalized units
    let normalized = normalize_for_dpi(unaccelerated, accel.dpi);
    let accel_factor = calculate_acceleration_factor(accel, &normalized, data, time);

    NormalizedCoords {
        x: normalized.x * accel_factor,
        y: normalized.y * accel_factor,
    }
}

/// Generic filter that does nothing beyond converting from the device's
/// native dpi into normalized coordinates.
///
/// Returns an accelerated tuple of coordinates representing normalized motion.
fn accelerator_filter_constant(
    accel: &mut PointerAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    normalize_for_dpi(unaccelerated, accel.dpi)
}

fn accelerator_filter_scroll(
    accel: &mut PointerAccelerator,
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

    accelerator_filter_constant(accel, unaccelerated, data, time)
}

fn accelerator_restart(accel: &mut PointerAccelerator, _data: &dyn Any, time: Usec) {
    trackers_reset(&mut accel.trackers, time);
}

fn accelerator_set_speed(accel_filter: &mut PointerAccelerator, speed_adjustment: f64) -> bool {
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

pub fn pointer_accel_profile_linear(
    accel_filter: &PointerAccelerator,
    _data: &dyn Any,
    speed_in: f64, /* in normalized units */
    _time: Usec,
) -> f64 {
    let max_accel = accel_filter.accel; /* unitless factor */
    let threshold = accel_filter.threshold; /* 1000dpi units/us */
    let incline = accel_filter.incline;
    let mut factor: f64; /* unitless */

    // Our acceleration function calculates a factor to accelerate input
    // deltas with. The function is a double incline with a plateau,
    // with a rough shape like this:
    //
    //  accel
    // factor
    //   ^
    //   |        /
    //   |  _____/
    //   | /
    //   |/
    //   +-------------> speed in
    //
    // The two inclines are linear functions in the form
    //         y = ax + b
    //         where y is speed_out
    //               x is speed_in
    //               a is the incline of acceleration
    //               b is minimum acceleration factor
    //
    // for speeds up to 0.07 u/ms, we decelerate, down to 30% of input
    // speed.
    //         hence 1 = a * 0.07 + 0.3
    //             0.7 = a * 0.07 => a := 10
    //         deceleration function is thus:
    //              y = 10x + 0.3
    //
    // Note:
    // * 0.07u/ms as threshold is a result of trial-and-error and
    //   has no other intrinsic meaning.
    // * 0.3 is chosen simply because it is above the Nyquist frequency
    //   for subpixel motion within a pixel.
    if v_us2ms(speed_in) < 0.07 {
        factor = 10.0 * v_us2ms(speed_in) + 0.3;
        // up to the threshold, we keep factor 1, i.e. 1:1 movement
    } else if speed_in < threshold {
        factor = 1.0;
    } else {
        // Acceleration function above the threshold:
        //      y = ax' + b
        //      where T is threshold
        //            x is speed_in
        //            x' is speed
        //      and
        //          y(T) == 1
        //      hence 1 = ax' + 1
        //          => x' := (x - T)
        factor = incline * v_us2ms(speed_in - threshold) + 1.0;
    }

    // Cap at the maximum acceleration factor
    factor = min(max_accel, factor);

    factor
}

impl MotionFilter for PointerAccelerator {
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
        accelerator_filter_linear(self, unaccelerated, data, time)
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

fn create_default_filter(dpi: i32, use_velocity_averaging: bool) -> PointerAccelerator {
    let mut filter = PointerAccelerator {
        base: MotionFilterBase::default(),
        profile: pointer_accel_profile_linear,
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

pub fn create_pointer_accelerator_filter_linear(
    dpi: i32,
    use_velocity_averaging: bool,
) -> Box<dyn MotionFilter> {
    let mut filter = create_default_filter(dpi, use_velocity_averaging);

    filter.profile = pointer_accel_profile_linear;

    Box::new(filter)
}
