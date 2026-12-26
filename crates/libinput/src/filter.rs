// Ported from libinput 1.31.3 (MIT):
//   src/filter.h
//   src/filter.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: filters are `Box<dyn MotionFilter>` (see filter_private.rs); `filter_destroy` drops the box.
// PORT: `accel_profile_func_t` is generic over the concrete filter type, because every profile function
// PORT: starts with a cast of the `struct motion_filter *` to the filter that owns it.
// PORT: the `create_*` functions declared here live in the filter-*.c ports and are re-exported.

use std::any::Any;

use crate::filter_private::{
    MotionFilter, PointerDeltaSmoothener, PointerTracker, PointerTrackers, v_usec_from_millis,
};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{
    DeviceFloatCoords, LibinputConfigAccel, NormalizedCoords, UNDEFINED_DIRECTION,
    device_float_get_direction,
};
use crate::util_time::{
    Usec, usec_add, usec_as_uint64_t, usec_cmp, usec_delta, usec_from_uint64_t,
};

pub use crate::filter_custom::{
    create_custom_accelerator_filter, custom_accel_profile_fallback, custom_accel_profile_motion,
    custom_accel_profile_scroll,
};
pub use crate::filter_flat::create_pointer_accelerator_filter_flat;
pub use crate::filter_low_dpi::{
    create_pointer_accelerator_filter_linear_low_dpi, pointer_accel_profile_linear_low_dpi,
};
pub use crate::filter_mouse::{
    create_pointer_accelerator_filter_linear, pointer_accel_profile_linear,
};
pub use crate::filter_tablet::create_pointer_accelerator_filter_tablet;
pub use crate::filter_touchpad::{
    create_pointer_accelerator_filter_touchpad, touchpad_accel_profile_linear,
};
pub use crate::filter_touchpad_flat::create_pointer_accelerator_filter_touchpad_flat;
pub use crate::filter_touchpad_x230::{
    create_pointer_accelerator_filter_lenovo_x230, touchpad_lenovo_x230_accel_profile,
};
pub use crate::filter_trackpoint::{
    create_pointer_accelerator_filter_trackpoint, trackpoint_accel_profile,
};
pub use crate::filter_trackpoint_flat::create_pointer_accelerator_filter_trackpoint_flat;

/// 1s in us
const MOTION_TIMEOUT: Usec = Usec(1000 * 1000); // usec_from_millis(1000)

/// `enum filter_scroll_type`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterScrollType {
    Continuous,
    Wheel,
    Finger,
}

/// `accel_profile_func_t`: `profile(filter, data, velocity, time)` for the filter type `F`.
pub type AccelProfileFunc<F> = fn(&F, &dyn Any, f64, Usec) -> f64;

/// Accelerate the given coordinates.
/// Takes a set of unaccelerated deltas and accelerates them based on the
/// current and previous motion.
///
/// This is a superset of filter_dispatch_constant()
///
/// `unaccelerated` is the unaccelerated delta in the device's dpi
/// resolution as specified during filter creation. If a device has uneven
/// resolution for x and y, one axis needs to be scaled to match the
/// originally provided resolution.
///
/// Returns a set of normalized coordinates that can be used for pixel
/// movement. The normalized coordinates are scaled to the default dpi range,
/// i.e. regardless of the resolution of the underlying device, the returned
/// values always reflect a 1000dpi mouse.
pub fn filter_dispatch(
    filter: &mut dyn MotionFilter,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    filter.filter(unaccelerated, data, time)
}

/// Apply constant motion filters, but no acceleration.
///
/// Takes a set of unaccelerated deltas and applies any constant filters to
/// it but does not accelerate the delta in the conventional sense.
pub fn filter_dispatch_constant(
    filter: &mut dyn MotionFilter,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    filter.filter_constant(unaccelerated, data, time)
}

/// Apply a scroll filter.
/// Depending on the device, and the acceleration profile,
/// this filter allows the user to accelerate the scroll movement.
///
/// Takes a set of unaccelerated deltas and applies the scroll filter to it.
pub fn filter_dispatch_scroll(
    filter: &mut dyn MotionFilter,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
    type_: FilterScrollType,
) -> NormalizedCoords {
    filter.filter_scroll(unaccelerated, data, time, type_)
}

pub fn filter_restart(filter: &mut dyn MotionFilter, data: &dyn Any, time: Usec) {
    filter.restart(data, time);
}

/// `filter_destroy`: `None` is the NULL filter.
pub fn filter_destroy(filter: Option<Box<dyn MotionFilter>>) {
    drop(filter);
}

pub fn filter_set_speed(filter: &mut dyn MotionFilter, speed_adjustment: f64) -> bool {
    filter.set_speed(speed_adjustment)
}

pub fn filter_get_speed(filter: &dyn MotionFilter) -> f64 {
    filter.base().speed_adjustment
}

pub fn filter_get_type(filter: &dyn MotionFilter) -> LibinputConfigAccelProfile {
    filter.type_()
}

pub fn filter_set_accel_config(
    filter: &mut dyn MotionFilter,
    accel_config: &LibinputConfigAccel,
) -> bool {
    assert!(filter_get_type(filter) == accel_config.profile);

    filter.set_accel_config(accel_config)
}

pub fn trackers_init(trackers: &mut PointerTrackers, ntrackers: i32) {
    trackers.trackers = vec![PointerTracker::default(); ntrackers as usize];
    trackers.ntrackers = ntrackers as usize;
    trackers.cur_tracker = 0;
    trackers.smoothener = None;
}

pub fn trackers_free(trackers: &mut PointerTrackers) {
    trackers.trackers = Vec::new();
    trackers.smoothener = None;
}

pub fn trackers_reset(trackers: &mut PointerTrackers, time: Usec) {
    for offset in 1..trackers.ntrackers as u32 {
        let tracker = trackers_by_offset_mut(trackers, offset);
        tracker.time = usec_from_uint64_t(0);
        tracker.dir = 0;
        tracker.delta.x = 0.0;
        tracker.delta.y = 0.0;
    }

    let tracker = trackers_by_offset_mut(trackers, 0);
    tracker.time = time;
    tracker.dir = UNDEFINED_DIRECTION;
}

pub fn trackers_feed(trackers: &mut PointerTrackers, delta: &DeviceFloatCoords, time: Usec) {
    assert!(trackers.ntrackers != 0);

    let ntrackers = trackers.ntrackers;
    for t in trackers.trackers.iter_mut().take(ntrackers) {
        t.delta.x += delta.x;
        t.delta.y += delta.y;
    }

    let current = (trackers.cur_tracker as usize + 1) % trackers.ntrackers;
    trackers.cur_tracker = current as u32;

    let ts = &mut trackers.trackers;
    ts[current].delta.x = 0.0;
    ts[current].delta.y = 0.0;
    ts[current].time = time;
    ts[current].dir = device_float_get_direction(*delta);
}

fn trackers_offset_index(trackers: &PointerTrackers, offset: u32) -> usize {
    (trackers.cur_tracker as usize + trackers.ntrackers - offset as usize) % trackers.ntrackers
}

pub fn trackers_by_offset(trackers: &PointerTrackers, offset: u32) -> &PointerTracker {
    let index = trackers_offset_index(trackers, offset);
    &trackers.trackers[index]
}

/// `trackers_by_offset` for callers that write through the returned pointer.
pub fn trackers_by_offset_mut(trackers: &mut PointerTrackers, offset: u32) -> &mut PointerTracker {
    let index = trackers_offset_index(trackers, offset);
    &mut trackers.trackers[index]
}

fn calculate_trackers_velocity(
    tracker: &PointerTracker,
    time: Usec,
    smoothener: Option<&PointerDeltaSmoothener>,
) -> f64 {
    let mut tdelta = usec_delta(time, tracker.time);
    tdelta = usec_add(tdelta, usec_from_uint64_t(1));

    if let Some(smoothener) = smoothener {
        if usec_cmp(tdelta, smoothener.threshold) < 0 {
            tdelta = smoothener.value;
        }
    }

    tracker.delta.x.hypot(tracker.delta.y) / usec_as_uint64_t(tdelta) as f64 /* units/us */
}

fn trackers_velocity_after_timeout(
    tracker: &PointerTracker,
    smoothener: Option<&PointerDeltaSmoothener>,
) -> f64 {
    // First movement after timeout needs special handling.
    //
    // When we trigger the timeout, the last event is too far in the
    // past to use it for velocity calculation across multiple tracker
    // values.
    //
    // Use the motion timeout itself to calculate the speed rather than
    // the last tracker time. This errs on the side of being too fast
    // for really slow movements but provides much more useful initial
    // movement in normal use-cases (pause, move, pause, move)
    calculate_trackers_velocity(tracker, usec_add(tracker.time, MOTION_TIMEOUT), smoothener)
}

/// Calculate the velocity based on the tracker data. Velocity is averaged
/// across multiple historical values, provided those values aren't "too
/// different" to our current one. That includes either being too far in the
/// past, moving into a different direction or having too much of a velocity
/// change between events.
pub fn trackers_velocity(trackers: &PointerTrackers, time: Usec) -> f64 {
    let max_velocity_diff = v_usec_from_millis(1.0); /* units/us */
    let mut result = 0.0;
    let mut initial_velocity = 0.0;

    let mut dir = trackers_by_offset(trackers, 0).dir;

    // Find least recent vector within a timelimit, maximum velocity diff
    // and direction threshold.
    for offset in 1..trackers.ntrackers as u32 {
        let tracker = trackers_by_offset(trackers, offset);

        // Bug: time running backwards
        if usec_cmp(tracker.time, time) > 0 {
            break;
        }

        // Stop if too far away in time
        let tdelta = usec_delta(time, tracker.time);
        if usec_cmp(tdelta, MOTION_TIMEOUT) > 0 {
            if offset == 1 {
                result = trackers_velocity_after_timeout(tracker, trackers.smoothener.as_ref());
            }
            break;
        }

        let velocity = calculate_trackers_velocity(tracker, time, trackers.smoothener.as_ref());

        // Stop if direction changed
        dir &= tracker.dir;
        if dir == 0 {
            // First movement after dirchange - velocity is that
            // of the last movement
            if offset == 1 {
                result = velocity;
            }
            break;
        }

        // Always average the first two events. On some touchpads
        // where the first event is jumpy, this somewhat reduces
        // pointer jumps on slow motions.
        if initial_velocity == 0.0 || offset <= 2 {
            initial_velocity = velocity;
            result = initial_velocity;
        } else {
            // Stop if velocity differs too much from initial
            let velocity_diff = (initial_velocity - velocity).abs();
            if velocity_diff > max_velocity_diff {
                break;
            }

            result = velocity;
        }
    }

    result /* units/us */
}

/// Calculate the acceleration factor for our current velocity, averaging
/// between our current and the most recent velocity to smoothen out changes.
///
/// `velocity` - depending on the caller this may be in device-units per µs or normalized per µs;
/// `last_velocity` is the previous velocity in device-units per µs.
///
/// Returns a unitless acceleration factor, to be applied to the delta.
pub fn calculate_acceleration_simpsons<F: ?Sized>(
    filter: &F,
    profile: AccelProfileFunc<F>,
    data: &dyn Any,
    velocity: f64,
    last_velocity: f64,
    time: Usec,
) -> f64 {
    // Use Simpson's rule to calculate the average acceleration between
    // the previous motion and the most recent.
    let mut factor = profile(filter, data, velocity, time);
    factor += profile(filter, data, last_velocity, time);
    factor += 4.0 * profile(filter, data, (last_velocity + velocity) / 2.0, time);

    factor /= 6.0;

    factor /* unitless factor */
}
