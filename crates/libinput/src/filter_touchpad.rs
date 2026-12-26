// Ported from libinput 1.31.3 (MIT):
//   src/filter-touchpad.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::{
    AccelProfileFunc, FilterScrollType, calculate_acceleration_simpsons, trackers_feed,
    trackers_init, trackers_reset, trackers_velocity,
};
use crate::filter_private::{
    MotionFilter, MotionFilterBase, PointerTrackers, min, normalize_for_dpi,
    pointer_delta_smoothener_create, v_us2s,
};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords};
use crate::util_time::Usec;

// Once normalized, touchpads see the same acceleration as mice. that is
// technically correct but subjectively wrong, we expect a touchpad to be a
// lot slower than a mouse. Apply a magic factor to slow down all movements
const TP_MAGIC_SLOWDOWN: f64 = 0.2968; /* unitless factor */

/// `struct touchpad_accelerator`
pub struct TouchpadAccelerator {
    base: MotionFilterBase,

    profile: AccelProfileFunc<TouchpadAccelerator>,

    #[allow(dead_code)] // as upstream: stored, never read
    velocity: f64, /* units/us */
    last_velocity: f64, /* units/us */

    trackers: PointerTrackers,

    threshold: f64, /* mm/s */
    #[allow(dead_code)] // as upstream: stored, never read
    accel: f64, /* unitless factor */

    dpi: i32,

    speed_factor: f64, /* factor based on speed setting */
}

/// Calculate the acceleration factor for the given delta with the timestamp.
///
/// `unaccelerated` is the raw delta in the device's dpi;
/// returns a unitless acceleration factor, to be applied to the delta.
fn calculate_acceleration_factor(
    accel: &mut TouchpadAccelerator,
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

fn accelerator_filter_touchpad(
    accel: &mut TouchpadAccelerator,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    // Accelerate for device units, normalize afterwards
    let accel_factor = calculate_acceleration_factor(accel, unaccelerated, data, time);
    let accelerated = DeviceFloatCoords {
        x: unaccelerated.x * accel_factor,
        y: unaccelerated.y * accel_factor,
    };

    normalize_for_dpi(&accelerated, accel.dpi)
}

/// Maps the [-1, 1] speed setting into a constant acceleration
/// range. This isn't a linear scale, we keep 0 as the 'optimized'
/// mid-point and scale down to 0.05 for setting -1 and up to 5 for
/// setting 1. On the premise that if you want a faster cursor, it
/// doesn't matter as much whether you have 0.56789 or 0.56790,
/// but for lower settings it does because you may lose movements.
/// *shrug*.
fn speed_factor(s: f64) -> f64 {
    (s + 1.0).powf(2.38) * 0.95 + 0.05
}

fn touchpad_accelerator_set_speed(
    accel_filter: &mut TouchpadAccelerator,
    speed_adjustment: f64,
) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    accel_filter.base.speed_adjustment = speed_adjustment;
    accel_filter.speed_factor = speed_factor(speed_adjustment);

    true
}

fn touchpad_constant_filter(
    accel: &mut TouchpadAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    // We need to use the same baseline here as the accelerated code,
    // otherwise our unaccelerated speed is different to the accelerated
    // speed on the plateau.
    //
    // This is a hack, the baseline should be incorporated into the
    // TP_MAGIC_SLOWDOWN so we only have one number here but meanwhile
    // this will do.
    const BASELINE: f64 = 0.9;

    let mut normalized = normalize_for_dpi(unaccelerated, accel.dpi);
    normalized.x *= BASELINE * TP_MAGIC_SLOWDOWN;
    normalized.y *= BASELINE * TP_MAGIC_SLOWDOWN;

    normalized
}

fn touchpad_scroll_filter(
    filter: &mut TouchpadAccelerator,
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

    touchpad_constant_filter(filter, unaccelerated, data, time)
}

fn touchpad_accelerator_restart(accel: &mut TouchpadAccelerator, _data: &dyn Any, time: Usec) {
    trackers_reset(&mut accel.trackers, time);
}

pub fn touchpad_accel_profile_linear(
    accel_filter: &TouchpadAccelerator,
    _data: &dyn Any,
    mut speed_in: f64, /* in device units/µs */
    _time: Usec,
) -> f64 {
    let threshold = accel_filter.threshold; /* mm/s */
    const BASELINE: f64 = 0.9;
    let mut factor: f64; /* unitless */

    // Convert to mm/s because that's something one can understand
    speed_in = v_us2s(speed_in) * 25.4 / accel_filter.dpi as f64;

    // Our acceleration function calculates a factor to accelerate input
    // deltas with. The function is a double incline with a plateau,
    // with a rough shape like this:
    //
    //  accel
    // factor
    //   ^         ______
    //   |        )
    //   |  _____)
    //   | /
    //   |/
    //   +-------------> speed in
    //
    // Except the second incline is a curve, but well, asciiart.
    //
    // The first incline is a linear function in the form
    //         y = ax + b
    //         where y is speed_out
    //               x is speed_in
    //               a is the incline of acceleration
    //               b is minimum acceleration factor
    // for speeds up to the lower threshold, we decelerate, down to 30%
    // of input speed.
    //         hence 1 = a * 7 + 0.3
    //             0.7 = a * 7  => a := 0.1
    //         deceleration function is thus:
    //              y = 0.1x + 0.3
    //
    // The first plateau is the baseline.
    //
    // The second incline is a curve up, based on magic numbers
    // obtained by trial-and-error.
    //
    // Above the second incline we have another plateau because
    // by then you're moving so fast that extra acceleration doesn't
    // help.
    //
    // Note:
    // * The minimum threshold is a result of trial-and-error and
    //   has no other special meaning.
    // * 0.3 is chosen simply because it is above the Nyquist frequency
    //   for subpixel motion within a pixel.

    if speed_in < 7.0 {
        factor = min(BASELINE, 0.1 * speed_in + 0.3);
        // up to the threshold, we keep factor 1, i.e. 1:1 movement
    } else if speed_in < threshold {
        factor = BASELINE;
    } else {
        // Acceleration function above the threshold is a curve up
        // to four times the threshold, because why not.
        //
        // Don't assume anything about the specific numbers though, this was
        // all just trial and error by tweaking numbers here and there, then
        // the formula was optimized doing basic maths.
        //
        // You could replace this with some other random formula that gives
        // the same numbers and it would be just as correct.
        let upper_threshold = threshold * 4.0;
        speed_in = min(speed_in, upper_threshold);

        factor = 0.0025 * (speed_in / threshold) * (speed_in - threshold) + BASELINE;
    }

    factor *= accel_filter.speed_factor;
    factor * TP_MAGIC_SLOWDOWN
}

impl MotionFilter for TouchpadAccelerator {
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
        accelerator_filter_touchpad(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        touchpad_constant_filter(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        touchpad_scroll_filter(self, unaccelerated, data, time, type_)
    }

    fn restart(&mut self, data: &dyn Any, time: Usec) {
        touchpad_accelerator_restart(self, data, time);
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        touchpad_accelerator_set_speed(self, speed_adjustment)
    }
}

pub fn create_pointer_accelerator_filter_touchpad(
    dpi: i32,
    event_delta_smooth_threshold: Usec,
    event_delta_smooth_value: Usec,
    use_velocity_averaging: bool,
) -> Box<dyn MotionFilter> {
    let mut filter = TouchpadAccelerator {
        base: MotionFilterBase::default(),
        profile: touchpad_accel_profile_linear,
        velocity: 0.0,
        last_velocity: 0.0,
        trackers: PointerTrackers::default(),
        threshold: 0.0,
        accel: 0.0,
        dpi: 0,
        speed_factor: 0.0,
    };

    trackers_init(
        &mut filter.trackers,
        if use_velocity_averaging { 16 } else { 2 },
    );

    filter.threshold = 130.0;
    filter.dpi = dpi;

    filter.profile = touchpad_accel_profile_linear;
    filter.trackers.smoothener = Some(pointer_delta_smoothener_create(
        event_delta_smooth_threshold,
        event_delta_smooth_value,
    ));

    Box::new(filter)
}
