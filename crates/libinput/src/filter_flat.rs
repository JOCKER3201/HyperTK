// Ported from libinput 1.31.3 (MIT):
//   src/filter-flat.c
// See LICENSES/libinput-MIT.txt.

use std::any::Any;

use crate::filter::FilterScrollType;
use crate::filter_private::{MotionFilter, MotionFilterBase, max};
use crate::libinput::LibinputConfigAccelProfile;
use crate::libinput_private::{DeviceFloatCoords, NormalizedCoords};
use crate::util_time::Usec;

/// `struct pointer_accelerator_flat`
pub struct PointerAcceleratorFlat {
    base: MotionFilterBase,

    factor: f64,
    #[allow(dead_code)] // as upstream: stored, never read
    dpi: i32,
}

fn accelerator_filter_flat(
    accel_filter: &mut PointerAcceleratorFlat,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    // You want flat acceleration, you get flat acceleration for the
    // device
    let factor = accel_filter.factor; /* unitless factor */

    NormalizedCoords {
        x: factor * unaccelerated.x,
        y: factor * unaccelerated.y,
    }
}

fn accelerator_filter_constant_flat(
    filter: &mut PointerAcceleratorFlat,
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
    accelerator_filter_flat(filter, unaccelerated, data, time)
}

fn accelerator_filter_scroll_flat(
    filter: &mut PointerAcceleratorFlat,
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

    accelerator_filter_constant_flat(filter, unaccelerated, data, time)
}

fn accelerator_set_speed_flat(filter: &mut PointerAcceleratorFlat, speed_adjustment: f64) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    // Speed range is 0-200% of the nominal speed, with 0 mapping to the
    // nominal speed. Anything above 200 is pointless, we're already
    // skipping over ever second pixel at 200% speed.

    filter.factor = max(0.005, 1.0 + speed_adjustment);
    filter.base.speed_adjustment = speed_adjustment;

    true
}

impl MotionFilter for PointerAcceleratorFlat {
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
        accelerator_filter_flat(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        accelerator_filter_constant_flat(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        accelerator_filter_scroll_flat(self, unaccelerated, data, time, type_)
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        accelerator_set_speed_flat(self, speed_adjustment)
    }
}

pub fn create_pointer_accelerator_filter_flat(dpi: i32) -> Box<dyn MotionFilter> {
    Box::new(PointerAcceleratorFlat {
        base: MotionFilterBase::default(),
        factor: 0.0,
        dpi,
    })
}
