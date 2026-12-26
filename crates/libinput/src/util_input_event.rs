// Ported from libinput 1.31.3 (MIT):
//   src/util-input-event.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct input_event`/`struct input_absinfo` are hypertk-evdev's `InputEvent`/`InputAbsinfo`.

use crate::util_time::{Usec, usec_from_timeval, usec_to_timeval};

pub use hypertk_evdev::{InputAbsinfo, InputEvent};

pub fn input_event_init(time: Usec, type_: u32, code: u32, value: i32) -> InputEvent {
    let (sec, usec) = usec_to_timeval(time);
    InputEvent {
        input_event_sec: sec,
        input_event_usec: usec,
        type_: type_ as u16,
        code: code as u16,
        value,
    }
}

pub fn input_event_time(e: &InputEvent) -> Usec {
    usec_from_timeval(e.input_event_sec, e.input_event_usec)
}

pub fn input_event_set_time(e: &mut InputEvent, time: Usec) {
    let (sec, usec) = usec_to_timeval(time);
    e.input_event_sec = sec;
    e.input_event_usec = usec;
}

pub fn absinfo_range(abs: &InputAbsinfo) -> f64 {
    (abs.maximum - abs.minimum + 1) as f64
}

pub fn absinfo_normalize_value(abs: &InputAbsinfo, value: i32) -> f64 {
    1.0f64.min(0.0f64.max((value - abs.minimum) as f64 / (abs.maximum - abs.minimum) as f64))
}

pub fn absinfo_normalize(abs: &InputAbsinfo) -> f64 {
    absinfo_normalize_value(abs, abs.value)
}

pub fn absinfo_scale_axis(absinfo: &InputAbsinfo, val: f64, to_range: f64) -> f64 {
    (val - absinfo.minimum as f64) * to_range / absinfo_range(absinfo)
}

pub fn absinfo_convert_to_mm(absinfo: &InputAbsinfo, v: f64) -> f64 {
    let value = v - absinfo.minimum as f64;
    value / absinfo.resolution as f64
}
