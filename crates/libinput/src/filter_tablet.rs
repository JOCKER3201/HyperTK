// Ported from libinput 1.31.3 (MIT):
//   src/filter-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `void *data` is the `struct libinput_tablet_tool *`: the filter accepts a `&LibinputTabletTool` or a
// PORT: `&Sp<LibinputTabletTool>` behind the `&dyn Any` and panics on anything else (a NULL tool upstream crashes).

use std::any::Any;

use hyperwm_utils::memory::Sp;

use crate::filter_private::{DEFAULT_MOUSE_DPI, MotionFilter, MotionFilterBase};
use crate::libinput::{LibinputConfigAccelProfile, LibinputTabletToolType};
use crate::libinput_private::{DeviceFloatCoords, LibinputTabletTool, NormalizedCoords};
use crate::util_time::Usec;

/// `struct tablet_accelerator_flat`
pub struct TabletAcceleratorFlat {
    base: MotionFilterBase,

    factor: f64,
    xres: i32,
    yres: i32,
    xres_scale: f64, /* 1000dpi : tablet res */
    yres_scale: f64, /* 1000dpi : tablet res */
}

fn tablet_accelerator_filter_flat_mouse(
    filter: &TabletAcceleratorFlat,
    units: &DeviceFloatCoords,
) -> NormalizedCoords {
    // Tablets are high res (Intuos 4 is 5080 dpi) and unmodified deltas
    // are way too high. Slow it down to the equivalent of a 1000dpi
    // mouse. The ratio of that is:
    //      ratio = 1000/(resolution_per_mm * 25.4)
    //
    // i.e. on the Intuos4 it's a ratio of ~1/5.
    let mut accelerated = NormalizedCoords {
        x: units.x * filter.xres_scale,
        y: units.y * filter.yres_scale,
    };

    accelerated.x *= filter.factor;
    accelerated.y *= filter.factor;

    accelerated
}

fn tablet_accelerator_filter_flat_pen(
    filter: &TabletAcceleratorFlat,
    units: &DeviceFloatCoords,
) -> NormalizedCoords {
    // Tablet input is in device units, output is supposed to be in
    // logical pixels roughly equivalent to a mouse/touchpad.
    //
    // This is a magical constant found by trial and error. On a 96dpi
    // screen 0.4mm of movement correspond to 1px logical pixel which
    // is almost identical to the tablet mapped to screen in absolute
    // mode. Tested on a Intuos5, other tablets may vary.
    const DPI_CONVERSION: f64 = 96.0 / 25.4 * 2.5; /* unitless factor */

    let mm = NormalizedCoords {
        x: 1.0 * units.x / filter.xres as f64,
        y: 1.0 * units.y / filter.yres as f64,
    };

    NormalizedCoords {
        x: mm.x * filter.factor * DPI_CONVERSION,
        y: mm.y * filter.factor * DPI_CONVERSION,
    }
}

/// `libinput_tablet_tool_get_type((struct libinput_tablet_tool *)data)`
fn tablet_tool_type_from_data(data: &dyn Any) -> LibinputTabletToolType {
    if let Some(tool) = data.downcast_ref::<LibinputTabletTool>() {
        return tool.type_;
    }
    if let Some(tool) = data.downcast_ref::<Sp<LibinputTabletTool>>() {
        return tool.type_;
    }
    panic!("tablet filter data is not a tablet tool")
}

fn tablet_accelerator_filter_flat(
    accel_filter: &mut TabletAcceleratorFlat,
    units: &DeviceFloatCoords,
    data: &dyn Any,
    _time: Usec,
) -> NormalizedCoords {
    let type_ = tablet_tool_type_from_data(data);

    match type_ {
        LibinputTabletToolType::Mouse | LibinputTabletToolType::Lens => {
            tablet_accelerator_filter_flat_mouse(accel_filter, units)
        }
        _ => tablet_accelerator_filter_flat_pen(accel_filter, units),
    }
}

fn tablet_accelerator_set_speed(
    accel_filter: &mut TabletAcceleratorFlat,
    speed_adjustment: f64,
) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    accel_filter.factor = speed_adjustment + 1.0;

    true
}

impl MotionFilter for TabletAcceleratorFlat {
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
        tablet_accelerator_filter_flat(self, unaccelerated, data, time)
    }

    // .filter_constant, .filter_scroll and .restart are NULL upstream

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        tablet_accelerator_set_speed(self, speed_adjustment)
    }
}

fn create_tablet_filter_flat(xres: i32, yres: i32) -> TabletAcceleratorFlat {
    TabletAcceleratorFlat {
        base: MotionFilterBase::default(),
        factor: 1.0,
        xres,
        yres,
        xres_scale: DEFAULT_MOUSE_DPI as f64 / (25.4 * xres as f64),
        yres_scale: DEFAULT_MOUSE_DPI as f64 / (25.4 * yres as f64),
    }
}

pub fn create_pointer_accelerator_filter_tablet(xres: i32, yres: i32) -> Box<dyn MotionFilter> {
    Box::new(create_tablet_filter_flat(xres, yres))
}
