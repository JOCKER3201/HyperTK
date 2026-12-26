// Ported from libinput 1.31.3 (MIT):
//   src/filter-custom.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct custom_accel_function` keeps its points in a `Vec` instead of a flexible array member.
// PORT: a missing fallback function (NULL upstream, a crash on use) panics where it is dereferenced.

use std::any::Any;

use crate::filter::FilterScrollType;
use crate::filter_private::{MotionFilter, MotionFilterBase, min};
use crate::libinput::{LibinputConfigAccelProfile, LibinputConfigAccelType};
use crate::libinput_private::{
    DeviceFloatCoords, LIBINPUT_ACCEL_NPOINTS_MAX, LIBINPUT_ACCEL_NPOINTS_MIN,
    LIBINPUT_ACCEL_POINT_MAX_VALUE, LIBINPUT_ACCEL_POINT_MIN_VALUE, LIBINPUT_ACCEL_STEP_MAX,
    LibinputConfigAccel, NormalizedCoords,
};
use crate::util_time::{Usec, us2ms_f, usec_cmp, usec_delta, usec_from_uint64_t};

const MOTION_TIMEOUT: Usec = Usec(1000 * 1000); // usec_from_millis(1000)
/// random but good enough interval for very first event
const FIRST_MOTION_TIME_INTERVAL: Usec = Usec(7 * 1000); // usec_from_millis(7)

/// `struct custom_accel_function`
#[derive(Clone, Debug, PartialEq)]
pub struct CustomAccelFunction {
    last_time: Usec,
    last_delta_time: Usec,
    step: f64,
    npoints: usize,
    points: Vec<f64>,
}

/// `create_custom_accel_function`; `None` is the NULL return for invalid input.
fn create_custom_accel_function(
    step: f64,
    points: &[f64],
    npoints: usize,
) -> Option<CustomAccelFunction> {
    if !(LIBINPUT_ACCEL_NPOINTS_MIN..=LIBINPUT_ACCEL_NPOINTS_MAX).contains(&npoints) {
        return None;
    }

    if step <= 0.0 || step > LIBINPUT_ACCEL_STEP_MAX {
        return None;
    }

    for point in &points[..npoints] {
        if *point < LIBINPUT_ACCEL_POINT_MIN_VALUE || *point > LIBINPUT_ACCEL_POINT_MAX_VALUE {
            return None;
        }
    }

    Some(CustomAccelFunction {
        last_time: usec_from_uint64_t(0),
        last_delta_time: FIRST_MOTION_TIME_INTERVAL,
        step,
        npoints,
        points: points[..npoints].to_vec(),
    })
}

fn custom_accel_function_calculate_speed(
    cf: &mut CustomAccelFunction,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> f64 {
    // Although most devices have a constant polling rate, and for fast
    // movements these distances do represent the actual speed,
    // for slow movements it is not the case.
    //
    // Since all devices have a finite resolution, real world events
    // for a slow smooth movement could look like:
    //   Event 1 - (0,  1) - time 0
    //   Event 2 - (0,  0) - time 7  - filtered (zero event)
    //   Event 3 - (1,  0) - time 14
    //   Event 4 - (0,  0) - time 21 - filtered (zero event)
    //   Event 5 - (0,  0) - time 28 - filtered (zero event)
    //   Event 6 - (0,  1) - time 35
    //
    // Not taking the time into account would mean interpreting those events as:
    //   Move 1 unit over 7 ms
    //   Pause for 7 ms
    //   Move 1 unit over 7 ms
    //   Pause for 14 ms
    //   Move 1 unit over 7ms
    //
    // Where in reality this was one smooth movement without pauses,
    // so after normalizing for time we get:
    //   Move 1 unit over 7 ms
    //   Move 1 unit over 14 ms
    //   Move 1 unit over 21ms
    //
    // which should give us better speed estimation.

    // calculate speed based on time passed since last event
    let distance = unaccelerated.x.hypot(unaccelerated.y);
    // delta_time can be zero when:
    // - the fallback acceleration function is used for multiple movement types
    //   (for example, pointer motion and wheel scrolling simultaneously)
    // - two different methods produce the same movement at the same time
    //   (for example, button-scrolling and wheel-scrolling)
    //
    // Reusing the last delta_time is a graceful fallback even if there are
    // duplicate events or event-ordering bugs.
    let mut delta_time = if usec_cmp(time, cf.last_time) > 0 {
        usec_delta(time, cf.last_time)
    } else {
        cf.last_delta_time
    };
    // handle first event in a motion
    if usec_cmp(delta_time, MOTION_TIMEOUT) > 0 {
        delta_time = FIRST_MOTION_TIME_INTERVAL;
    }

    // speed is in device-units per ms
    let speed = distance / us2ms_f(delta_time);
    cf.last_time = time;
    cf.last_delta_time = delta_time;

    speed
}

fn custom_accel_function_profile(cf: &CustomAccelFunction, speed_in: f64) -> f64 {
    let npoints = cf.npoints;
    let step = cf.step;
    let points = &cf.points;

    // calculate the index of the first point used for interpolation
    let mut i = (speed_in / step) as usize;

    // if speed is greater than custom curve's max speed,
    // use last 2 points for linear extrapolation
    // (same calculation as linear interpolation)
    i = min(i, npoints - 2);

    // the 2 points used for linear interpolation
    let x0 = step * i as f64;
    let x1 = step * (i + 1) as f64;
    let y0 = points[i];
    let y1 = points[i + 1];

    // linear interpolation
    let speed_out = (y0 * (x1 - speed_in) + y1 * (speed_in - x0)) / step;

    // We moved (dx, dy) device units within the last N ms. This gives us a
    // given speed S in units/ms, that's our accel input. Our curve says map
    // that speed S to some other speed S'.
    //
    // Our device delta is represented by the vector, that vector needs to
    // be modified to represent our intended speed.
    //
    // Example: we moved a delta of 7 over the last 7ms. Our speed is
    // thus 1 u/ms, our out speed is 2 u/ms because we want to double our
    // speed (points: [0.0, 2.0]). Our delta must thus be 14 - factor of 2,
    // or out-speed/in-speed.
    //
    // Example: we moved a delta of 1 over the last 7ms. Our input speed is
    // 1/7 u/ms, our out speed is 1/7ms because we set up a flat accel
    // curve (points: [0.0, 1.0]). Our delta must thus be 1 - factor of 1,
    // or out-speed/in-speed.
    //
    // Example: we moved a delta of 1 over the last 21ms. Our input speed is
    // 1/21 u/ms, our out speed is 1u/ms because we set up a fixed-speed
    // curve (points: [1.0, 1.0]). Our delta must thus be 21 - factor of 21,
    // or out-speed/in-speed.
    //
    // Example: we moved a delta of 21 over the last 7ms. Our input speed is
    // 3 u/ms, our out speed is 1u/ms because we set up a fixed-speed
    // curve (points: [1.0, 1.0]). Our delta must thus be 7 - factor of 1/3,
    // or out-speed/in-speed.

    // calculate the acceleration factor based on the user desired speed out
    speed_out / speed_in
}

fn custom_accel_function_filter(
    cf: &mut CustomAccelFunction,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> NormalizedCoords {
    let speed = custom_accel_function_calculate_speed(cf, unaccelerated, time);

    let accel_factor = custom_accel_function_profile(cf, speed);

    NormalizedCoords {
        x: unaccelerated.x * accel_factor,
        y: unaccelerated.y * accel_factor,
    }
}

#[derive(Default)]
struct CustomAccelFuncs {
    fallback: Option<CustomAccelFunction>,
    motion: Option<CustomAccelFunction>,
    scroll: Option<CustomAccelFunction>,
}

/// `struct custom_accelerator`
pub struct CustomAccelerator {
    base: MotionFilterBase,
    funcs: CustomAccelFuncs,
}

fn custom_accelerator_get_custom_function(
    f: &CustomAccelerator,
    accel_type: LibinputConfigAccelType,
) -> &CustomAccelFunction {
    let cf = match accel_type {
        LibinputConfigAccelType::Fallback => f.funcs.fallback.as_ref(),
        LibinputConfigAccelType::Motion => f.funcs.motion.as_ref().or(f.funcs.fallback.as_ref()),
        LibinputConfigAccelType::Scroll => f.funcs.scroll.as_ref().or(f.funcs.fallback.as_ref()),
    };

    cf.expect("custom accel function missing (NULL upstream)")
}

/// `custom_accelerator_get_custom_function` for callers that write through the returned pointer.
fn custom_accelerator_get_custom_function_mut(
    f: &mut CustomAccelerator,
    accel_type: LibinputConfigAccelType,
) -> &mut CustomAccelFunction {
    let funcs = &mut f.funcs;
    let cf = match accel_type {
        LibinputConfigAccelType::Fallback => funcs.fallback.as_mut(),
        LibinputConfigAccelType::Motion => funcs.motion.as_mut().or(funcs.fallback.as_mut()),
        LibinputConfigAccelType::Scroll => funcs.scroll.as_mut().or(funcs.fallback.as_mut()),
    };

    cf.expect("custom accel function missing (NULL upstream)")
}

fn custom_accelerator_profile(
    accel_type: LibinputConfigAccelType,
    f: &CustomAccelerator,
    speed_in: f64,
) -> f64 {
    let cf = custom_accelerator_get_custom_function(f, accel_type);

    custom_accel_function_profile(cf, speed_in)
}

fn custom_accelerator_filter(
    accel_type: LibinputConfigAccelType,
    f: &mut CustomAccelerator,
    unaccelerated: &DeviceFloatCoords,
    time: Usec,
) -> NormalizedCoords {
    let cf = custom_accelerator_get_custom_function_mut(f, accel_type);

    custom_accel_function_filter(cf, unaccelerated, time)
}

fn custom_accelerator_restart(_f: &mut CustomAccelerator, _data: &dyn Any, _time: Usec) {
    // noop, this function has no effect in the custom interface
}

fn custom_accelerator_set_speed(_f: &mut CustomAccelerator, speed_adjustment: f64) -> bool {
    assert!((-1.0..=1.0).contains(&speed_adjustment));

    // noop, this function has no effect in the custom interface

    true
}

fn custom_accelerator_set_accel_config(
    f: &mut CustomAccelerator,
    config: &LibinputConfigAccel,
) -> bool {
    let mut fallback = None;
    let mut motion = None;
    let mut scroll = None;

    // PORT: the early `goto out` returns are plain returns; the functions created so far drop on return.
    if let Some(func) = &config.custom.fallback {
        fallback = create_custom_accel_function(func.step, &func.points, func.npoints);
        if fallback.is_none() {
            return false;
        }
    }

    if let Some(func) = &config.custom.motion {
        motion = create_custom_accel_function(func.step, &func.points, func.npoints);
        if motion.is_none() {
            return false;
        }
    }

    if let Some(func) = &config.custom.scroll {
        scroll = create_custom_accel_function(func.step, &func.points, func.npoints);
        if scroll.is_none() {
            return false;
        }
    }

    f.funcs.fallback = fallback;
    f.funcs.motion = motion;
    f.funcs.scroll = scroll;

    true
}

// custom profiles and filters for the different accel types:

pub fn custom_accel_profile_fallback(
    filter: &CustomAccelerator,
    _data: &dyn Any,
    speed_in: f64,
    _time: Usec,
) -> f64 {
    custom_accelerator_profile(LibinputConfigAccelType::Fallback, filter, speed_in)
}

fn custom_accelerator_filter_fallback(
    filter: &mut CustomAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    custom_accelerator_filter(
        LibinputConfigAccelType::Fallback,
        filter,
        unaccelerated,
        time,
    )
}

pub fn custom_accel_profile_motion(
    filter: &CustomAccelerator,
    _data: &dyn Any,
    speed_in: f64,
    _time: Usec,
) -> f64 {
    custom_accelerator_profile(LibinputConfigAccelType::Motion, filter, speed_in)
}

fn custom_accelerator_filter_motion(
    filter: &mut CustomAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    time: Usec,
) -> NormalizedCoords {
    custom_accelerator_filter(LibinputConfigAccelType::Motion, filter, unaccelerated, time)
}

pub fn custom_accel_profile_scroll(
    filter: &CustomAccelerator,
    _data: &dyn Any,
    speed_in: f64,
    _time: Usec,
) -> f64 {
    custom_accelerator_profile(LibinputConfigAccelType::Scroll, filter, speed_in)
}

fn custom_accelerator_filter_scroll(
    filter: &mut CustomAccelerator,
    unaccelerated: &DeviceFloatCoords,
    _data: &dyn Any,
    time: Usec,
    _type: FilterScrollType,
) -> NormalizedCoords {
    custom_accelerator_filter(LibinputConfigAccelType::Scroll, filter, unaccelerated, time)
}

impl MotionFilter for CustomAccelerator {
    fn base(&self) -> &MotionFilterBase {
        &self.base
    }

    fn base_mut(&mut self) -> &mut MotionFilterBase {
        &mut self.base
    }

    fn type_(&self) -> LibinputConfigAccelProfile {
        LibinputConfigAccelProfile::Custom
    }

    fn filter(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        custom_accelerator_filter_motion(self, unaccelerated, data, time)
    }

    fn filter_constant(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
    ) -> NormalizedCoords {
        custom_accelerator_filter_fallback(self, unaccelerated, data, time)
    }

    fn filter_scroll(
        &mut self,
        unaccelerated: &DeviceFloatCoords,
        data: &dyn Any,
        time: Usec,
        type_: FilterScrollType,
    ) -> NormalizedCoords {
        custom_accelerator_filter_scroll(self, unaccelerated, data, time, type_)
    }

    fn restart(&mut self, data: &dyn Any, time: Usec) {
        custom_accelerator_restart(self, data, time);
    }

    fn set_speed(&mut self, speed_adjustment: f64) -> bool {
        custom_accelerator_set_speed(self, speed_adjustment)
    }

    fn set_accel_config(&mut self, accel_config: &LibinputConfigAccel) -> bool {
        custom_accelerator_set_accel_config(self, accel_config)
    }
}

pub fn create_custom_accelerator_filter() -> Box<dyn MotionFilter> {
    let mut f = CustomAccelerator {
        base: MotionFilterBase::default(),
        funcs: CustomAccelFuncs::default(),
    };

    // the unit function by default, speed in = speed out,
    // i.e. no acceleration
    let default_step = 1.0;
    let default_points = [0.0, 1.0];

    // initialize default acceleration, used as fallback
    f.funcs.fallback =
        create_custom_accel_function(default_step, &default_points, default_points.len());
    // Don't initialize other acceleration functions. Those will be
    // initialized if the user sets their points, otherwise the fallback
    // acceleration function is used

    Box::new(f)
}
