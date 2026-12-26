// Ported from libinput 1.31.3 (MIT):
//   src/filter-trackpoint-flat.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::FilterScrollType;
use crate::filter_private::{MotionFilter, MotionFilterBase};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords};
use crate::util_time::Usec;

/// `struct trackpoint_flat_accelerator`
pub struct TrackpointFlatAccelerator {
    base: MotionFilterBase,

    speed_factor: f64,
    multiplier: f64,
}

fn trackpoint_flat_filter(
    accel_filter: &mut TrackpointFlatAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    let factor = accel_filter.speed_factor;
    let multiplier = accel_filter.multiplier;

    NormalizedCoords {
        x: factor * multiplier * unaccelerated.x,
        y: factor * multiplier * unaccelerated.y,
    }
}

fn trackpoint_flat_filter_constant(
    filter: &mut TrackpointFlatAccelerator,
    unaccelerated: &DeviceFloatCoords,
    data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    // We map the unaccelerated flat filter to have the same behavior as
    // the "accelerated" flat filter.
    // The filter by definition is flat, i.e. it does not actually
    // apply any acceleration (merely a constant factor) and we can assume
    // that a user wants all mouse movement to have the same speed, mapped
    // 1:1 to the input speed.
    //
    // Thus we apply the same factor to our non-accelerated motion - this way
    // things like button scrolling end up having the same movement as
    // pointer motion.
    trackpoint_flat_filter(filter, unaccelerated, data, time)
}

fn trackpoint_flat_filter_scroll(
    filter: &mut TrackpointFlatAccelerator,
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

    trackpoint_flat_filter_constant(filter, unaccelerated, data, time)
}

/// Maps the [-1, 1] speed setting into a constant acceleration
/// range. This isn't a linear scale, we keep 0 as the 'optimized'
/// mid-point and scale down to 0 for setting -1 and up to 5 for
/// setting 1. On the premise that if you want a faster cursor, it
/// doesn't matter as much whether you have 0.56789 or 0.56790,
/// but for lower settings it does because you may lose movements.
/// *shrug*.
///
/// Magic numbers calculated by MyCurveFit.com, data points were
///  0.0 0.0
///  0.1 0.1 (because we need 4 points)
///  1   1
///  2   5
///
///  This curve fits nicely into the range necessary.
fn speed_factor(mut s: f64) -> f64 {
    s += 1.0; /* map to [0, 2] */
    435837.2 + (0.04762636 - 435837.2) / (1.0 + (s / 240.4549).powf(2.377168))
}

fn trackpoint_flat_set_speed(
    accel_filter: &mut TrackpointFlatAccelerator,
    speed_adjustment: f64,
) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    accel_filter.base.speed_adjustment = speed_adjustment;
    accel_filter.speed_factor = speed_factor(speed_adjustment);

    true
}

impl MotionFilter for TrackpointFlatAccelerator {
    fn base(&self) -> &MotionFilterBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut MotionFilterBase {
        &mut self.base
    }

    fn type_(&self) -> LibinputConfigAccelProfile {
        LibinputConfigAccelProfile::Flat
    }

    fn filter(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        trackpoint_flat_filter(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        trackpoint_flat_filter_constant(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        trackpoint_flat_filter_scroll(self, unaccelerated, data, time, type_)
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        trackpoint_flat_set_speed(self, speed_adjustment)
    }
}

pub fn create_pointer_accelerator_filter_trackpoint_flat(multiplier: f64) -> Box<dyn MotionFilter> {
    Box::new(TrackpointFlatAccelerator {
        base: MotionFilterBase::default(),
        speed_factor: 0.0,
        multiplier,
    })
}
