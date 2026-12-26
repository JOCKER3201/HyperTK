// Ported from libinput 1.31.3 (MIT):
//   src/evdev-frame.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `enum evdev_usage` has aliases (BTN_MISC == BTN_0), so its members are `u32` constants and
// PORT: `evdev_usage_t` (DECLARE_NEWTYPE) is the `EvdevUsage` newtype; `evdev_usage_enum` returns the raw u32.
// PORT: `struct evdev_frame` with its flexible array is a struct over a `Vec`; functions that take `struct evdev_frame *` without keeping it take `&EvdevFrame`/`&mut EvdevFrame`.
// PORT: a holder that keeps a reference (`struct evdev_frame *` with its refcount) holds an `EvdevFrameRef` (`Rc<RefCell<EvdevFrame>>`, the strong count is the refcount):
// PORT: `evdev_frame_ref` clones the `Rc`, `evdev_frame_unref` drops one; `evdev_frame_share` gives a new frame its first reference.
// PORT: `-ENOMEM` returns are `Err(Errno::NOMEM)`.
// PORT: `infmask_t` fields of `struct evdev_mask` are `Infmask`; `evdev_mask_destroy` is `drop`.

use crate::evdev_names::{libevdev_event_code_get_name, libevdev_event_type_get_name};
use crate::util_bits::{
    Bitmask, Infmask, bitmask_bit_is_set, bitmask_new, bitmask_set_bit, infmask_bit_is_set,
    infmask_reset, infmask_set_bit,
};
use crate::util_input_event::{InputEvent, input_event_time};
use crate::util_time::{Usec, usec_to_timeval};
use rustix::io::Errno;
use std::cell::RefCell;
use std::rc::Rc;

const EV_SYN: u32 = 0x00;
const EV_KEY: u32 = 0x01;
const EV_REL: u32 = 0x02;
const EV_ABS: u32 = 0x03;
const EV_MSC: u32 = 0x04;
const EV_SW: u32 = 0x05;
const EV_MAX: u32 = 0x1f;
const KEY_MAX: u32 = 0x2ff;
const BTN_MISC: u32 = 0x100;
const ABS_MAX: u32 = 0x3f;
const REL_MAX: u32 = 0x0f;
const SW_MAX: u32 = 0x11;

/// `_evbit(t_, c_)`
pub const fn evbit(t: u32, c: u32) -> u32 {
    (t << 16) | c
}

pub const EVDEV_SYN_REPORT: u32 = evbit(EV_SYN, 0x0);
pub const EVDEV_KEY_RESERVED: u32 = evbit(EV_KEY, 0x0);
pub const EVDEV_KEY_ESC: u32 = evbit(EV_KEY, 0x1);
pub const EVDEV_KEY_A: u32 = evbit(EV_KEY, 0x1e);
pub const EVDEV_KEY_CAPSLOCK: u32 = evbit(EV_KEY, 0x3a);
pub const EVDEV_KEY_KP7: u32 = evbit(EV_KEY, 0x47);
pub const EVDEV_KEY_KPDOT: u32 = evbit(EV_KEY, 0x53);
pub const EVDEV_KEY_MICMUTE: u32 = evbit(EV_KEY, 0xf8);
pub const EVDEV_KEY_OK: u32 = evbit(EV_KEY, 0x160);
pub const EVDEV_KEY_LIGHTS_TOGGLE: u32 = evbit(EV_KEY, 0x21e);
pub const EVDEV_KEY_ALS_TOGGLE: u32 = evbit(EV_KEY, 0x230);
pub const EVDEV_KEY_MAX: u32 = evbit(EV_KEY, 0x2ff);
pub const EVDEV_BTN_LEFT: u32 = evbit(EV_KEY, 0x110);
pub const EVDEV_BTN_RIGHT: u32 = evbit(EV_KEY, 0x111);
pub const EVDEV_BTN_MIDDLE: u32 = evbit(EV_KEY, 0x112);
pub const EVDEV_BTN_SIDE: u32 = evbit(EV_KEY, 0x113);
pub const EVDEV_BTN_EXTRA: u32 = evbit(EV_KEY, 0x114);
pub const EVDEV_BTN_FORWARD: u32 = evbit(EV_KEY, 0x115);
pub const EVDEV_BTN_BACK: u32 = evbit(EV_KEY, 0x116);
pub const EVDEV_BTN_TASK: u32 = evbit(EV_KEY, 0x117);
pub const EVDEV_BTN_JOYSTICK: u32 = evbit(EV_KEY, 0x120);
pub const EVDEV_BTN_0: u32 = evbit(EV_KEY, 0x100);
pub const EVDEV_BTN_1: u32 = evbit(EV_KEY, 0x101);
pub const EVDEV_BTN_2: u32 = evbit(EV_KEY, 0x102);
pub const EVDEV_BTN_STYLUS: u32 = evbit(EV_KEY, 0x14b);
pub const EVDEV_BTN_STYLUS2: u32 = evbit(EV_KEY, 0x14c);
pub const EVDEV_BTN_STYLUS3: u32 = evbit(EV_KEY, 0x149);
pub const EVDEV_BTN_TOUCH: u32 = evbit(EV_KEY, 0x14a);
pub const EVDEV_BTN_TOOL_PEN: u32 = evbit(EV_KEY, 0x140);
pub const EVDEV_BTN_TOOL_RUBBER: u32 = evbit(EV_KEY, 0x141);
pub const EVDEV_BTN_TOOL_BRUSH: u32 = evbit(EV_KEY, 0x142);
pub const EVDEV_BTN_TOOL_PENCIL: u32 = evbit(EV_KEY, 0x143);
pub const EVDEV_BTN_TOOL_AIRBRUSH: u32 = evbit(EV_KEY, 0x144);
pub const EVDEV_BTN_TOOL_MOUSE: u32 = evbit(EV_KEY, 0x146);
pub const EVDEV_BTN_TOOL_LENS: u32 = evbit(EV_KEY, 0x147);
pub const EVDEV_BTN_TOOL_QUINTTAP: u32 = evbit(EV_KEY, 0x148);
pub const EVDEV_BTN_TOOL_DOUBLETAP: u32 = evbit(EV_KEY, 0x14d);
pub const EVDEV_BTN_TOOL_TRIPLETAP: u32 = evbit(EV_KEY, 0x14e);
pub const EVDEV_BTN_TOOL_QUADTAP: u32 = evbit(EV_KEY, 0x14f);
pub const EVDEV_BTN_TOOL_FINGER: u32 = evbit(EV_KEY, 0x145);
pub const EVDEV_BTN_MISC: u32 = evbit(EV_KEY, 0x100);
pub const EVDEV_BTN_DIGI: u32 = evbit(EV_KEY, 0x140);
pub const EVDEV_BTN_WHEEL: u32 = evbit(EV_KEY, 0x150);
pub const EVDEV_BTN_GEAR_UP: u32 = evbit(EV_KEY, 0x151);
pub const EVDEV_BTN_DPAD_UP: u32 = evbit(EV_KEY, 0x220);
pub const EVDEV_BTN_DPAD_RIGHT: u32 = evbit(EV_KEY, 0x223);
pub const EVDEV_BTN_TRIGGER_HAPPY: u32 = evbit(EV_KEY, 0x2c0);
pub const EVDEV_BTN_TRIGGER_HAPPY40: u32 = evbit(EV_KEY, 0x2e7);
pub const EVDEV_REL_X: u32 = evbit(EV_REL, 0x0);
pub const EVDEV_REL_Y: u32 = evbit(EV_REL, 0x1);
pub const EVDEV_REL_WHEEL: u32 = evbit(EV_REL, 0x8);
pub const EVDEV_REL_WHEEL_HI_RES: u32 = evbit(EV_REL, 0xb);
pub const EVDEV_REL_HWHEEL: u32 = evbit(EV_REL, 0x6);
pub const EVDEV_REL_HWHEEL_HI_RES: u32 = evbit(EV_REL, 0xc);
pub const EVDEV_REL_DIAL: u32 = evbit(EV_REL, 0x7);
pub const EVDEV_REL_MAX: u32 = evbit(EV_REL, 0xf);
pub const EVDEV_ABS_X: u32 = evbit(EV_ABS, 0x0);
pub const EVDEV_ABS_Y: u32 = evbit(EV_ABS, 0x1);
pub const EVDEV_ABS_Z: u32 = evbit(EV_ABS, 0x2);
pub const EVDEV_ABS_RX: u32 = evbit(EV_ABS, 0x3);
pub const EVDEV_ABS_RY: u32 = evbit(EV_ABS, 0x4);
pub const EVDEV_ABS_RZ: u32 = evbit(EV_ABS, 0x5);
pub const EVDEV_ABS_PRESSURE: u32 = evbit(EV_ABS, 0x18);
pub const EVDEV_ABS_DISTANCE: u32 = evbit(EV_ABS, 0x19);
pub const EVDEV_ABS_THROTTLE: u32 = evbit(EV_ABS, 0x6);
pub const EVDEV_ABS_RUDDER: u32 = evbit(EV_ABS, 0x7);
pub const EVDEV_ABS_WHEEL: u32 = evbit(EV_ABS, 0x8);
pub const EVDEV_ABS_MISC: u32 = evbit(EV_ABS, 0x28);
pub const EVDEV_ABS_TILT_X: u32 = evbit(EV_ABS, 0x1a);
pub const EVDEV_ABS_TILT_Y: u32 = evbit(EV_ABS, 0x1b);
pub const EVDEV_ABS_MT_SLOT: u32 = evbit(EV_ABS, 0x2f);
pub const EVDEV_ABS_MT_POSITION_X: u32 = evbit(EV_ABS, 0x35);
pub const EVDEV_ABS_MT_POSITION_Y: u32 = evbit(EV_ABS, 0x36);
pub const EVDEV_ABS_MT_TOOL_TYPE: u32 = evbit(EV_ABS, 0x37);
pub const EVDEV_ABS_MT_TRACKING_ID: u32 = evbit(EV_ABS, 0x39);
pub const EVDEV_ABS_MT_TOUCH_MAJOR: u32 = evbit(EV_ABS, 0x30);
pub const EVDEV_ABS_MT_TOUCH_MINOR: u32 = evbit(EV_ABS, 0x31);
pub const EVDEV_ABS_MT_ORIENTATION: u32 = evbit(EV_ABS, 0x34);
pub const EVDEV_ABS_MT_PRESSURE: u32 = evbit(EV_ABS, 0x3a);
pub const EVDEV_ABS_MT_DISTANCE: u32 = evbit(EV_ABS, 0x3b);
pub const EVDEV_ABS_MAX: u32 = evbit(EV_ABS, 0x3f);
pub const EVDEV_SW_LID: u32 = evbit(EV_SW, 0x0);
pub const EVDEV_SW_TABLET_MODE: u32 = evbit(EV_SW, 0x1);
pub const EVDEV_SW_KEYPAD_SLIDE: u32 = evbit(EV_SW, 0xa);
pub const EVDEV_SW_MAX: u32 = evbit(EV_SW, 0x11);
pub const EVDEV_MSC_SCAN: u32 = evbit(EV_MSC, 0x4);
pub const EVDEV_MSC_SERIAL: u32 = evbit(EV_MSC, 0x0);
pub const EVDEV_MSC_TIMESTAMP: u32 = evbit(EV_MSC, 0x5);

/// `evdev_usage_t`: an EV_* type in the high 16 bits and the code in the low 16 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EvdevUsage(pub u32);

pub fn evdev_usage_from_uint32_t(v: u32) -> EvdevUsage {
    EvdevUsage(v)
}

pub fn evdev_usage_as_uint32_t(usage: EvdevUsage) -> u32 {
    usage.0
}

pub fn evdev_usage_eq(a: EvdevUsage, b: u32) -> bool {
    a.0 == b
}

pub fn evdev_usage_ne(a: EvdevUsage, b: u32) -> bool {
    a.0 != b
}

pub fn evdev_usage_le(a: EvdevUsage, b: u32) -> bool {
    a.0 <= b
}

pub fn evdev_usage_lt(a: EvdevUsage, b: u32) -> bool {
    a.0 < b
}

pub fn evdev_usage_ge(a: EvdevUsage, b: u32) -> bool {
    a.0 >= b
}

pub fn evdev_usage_gt(a: EvdevUsage, b: u32) -> bool {
    a.0 > b
}

pub fn evdev_usage_cmp(a: EvdevUsage, b: EvdevUsage) -> i32 {
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub fn evdev_usage_name(usage: EvdevUsage) -> Option<&'static str> {
    match usage.0 {
        EVDEV_SYN_REPORT => Some("EVDEV_SYN_REPORT"),
        EVDEV_KEY_RESERVED => Some("EVDEV_KEY_RESERVED"),
        EVDEV_KEY_ESC => Some("EVDEV_KEY_ESC"),
        EVDEV_KEY_MICMUTE => Some("EVDEV_KEY_MICMUTE"),
        EVDEV_KEY_OK => Some("EVDEV_KEY_OK"),
        EVDEV_KEY_LIGHTS_TOGGLE => Some("EVDEV_KEY_LIGHTS_TOGGLE"),
        EVDEV_KEY_ALS_TOGGLE => Some("EVDEV_KEY_ALS_TOGGLE"),
        EVDEV_KEY_MAX => Some("EVDEV_KEY_MAX"),
        EVDEV_BTN_LEFT => Some("EVDEV_BTN_LEFT"),
        EVDEV_BTN_RIGHT => Some("EVDEV_BTN_RIGHT"),
        EVDEV_BTN_MIDDLE => Some("EVDEV_BTN_MIDDLE"),
        EVDEV_BTN_SIDE => Some("EVDEV_BTN_SIDE"),
        EVDEV_BTN_EXTRA => Some("EVDEV_BTN_EXTRA"),
        EVDEV_BTN_FORWARD => Some("EVDEV_BTN_FORWARD"),
        EVDEV_BTN_BACK => Some("EVDEV_BTN_BACK"),
        EVDEV_BTN_TASK => Some("EVDEV_BTN_TASK"),
        EVDEV_BTN_JOYSTICK => Some("EVDEV_BTN_JOYSTICK"),
        EVDEV_BTN_0 => Some("EVDEV_BTN_0"),
        EVDEV_BTN_1 => Some("EVDEV_BTN_1"),
        EVDEV_BTN_2 => Some("EVDEV_BTN_2"),
        EVDEV_BTN_STYLUS => Some("EVDEV_BTN_STYLUS"),
        EVDEV_BTN_STYLUS2 => Some("EVDEV_BTN_STYLUS2"),
        EVDEV_BTN_STYLUS3 => Some("EVDEV_BTN_STYLUS3"),
        EVDEV_BTN_TOUCH => Some("EVDEV_BTN_TOUCH"),
        EVDEV_BTN_TOOL_PEN => Some("EVDEV_BTN_TOOL_PEN"),
        EVDEV_BTN_TOOL_RUBBER => Some("EVDEV_BTN_TOOL_RUBBER"),
        EVDEV_BTN_TOOL_BRUSH => Some("EVDEV_BTN_TOOL_BRUSH"),
        EVDEV_BTN_TOOL_PENCIL => Some("EVDEV_BTN_TOOL_PENCIL"),
        EVDEV_BTN_TOOL_AIRBRUSH => Some("EVDEV_BTN_TOOL_AIRBRUSH"),
        EVDEV_BTN_TOOL_MOUSE => Some("EVDEV_BTN_TOOL_MOUSE"),
        EVDEV_BTN_TOOL_LENS => Some("EVDEV_BTN_TOOL_LENS"),
        EVDEV_BTN_TOOL_QUINTTAP => Some("EVDEV_BTN_TOOL_QUINTTAP"),
        EVDEV_BTN_TOOL_DOUBLETAP => Some("EVDEV_BTN_TOOL_DOUBLETAP"),
        EVDEV_BTN_TOOL_TRIPLETAP => Some("EVDEV_BTN_TOOL_TRIPLETAP"),
        EVDEV_BTN_TOOL_QUADTAP => Some("EVDEV_BTN_TOOL_QUADTAP"),
        EVDEV_BTN_TOOL_FINGER => Some("EVDEV_BTN_TOOL_FINGER"),
        EVDEV_BTN_WHEEL => Some("EVDEV_BTN_WHEEL"),
        EVDEV_BTN_GEAR_UP => Some("EVDEV_BTN_GEAR_UP"),
        EVDEV_BTN_DPAD_UP => Some("EVDEV_BTN_DPAD_UP"),
        EVDEV_BTN_DPAD_RIGHT => Some("EVDEV_BTN_DPAD_RIGHT"),
        EVDEV_BTN_TRIGGER_HAPPY => Some("EVDEV_BTN_TRIGGER_HAPPY"),
        EVDEV_BTN_TRIGGER_HAPPY40 => Some("EVDEV_BTN_TRIGGER_HAPPY40"),
        EVDEV_REL_X => Some("EVDEV_REL_X"),
        EVDEV_REL_Y => Some("EVDEV_REL_Y"),
        EVDEV_REL_WHEEL => Some("EVDEV_REL_WHEEL"),
        EVDEV_REL_WHEEL_HI_RES => Some("EVDEV_REL_WHEEL_HI_RES"),
        EVDEV_REL_HWHEEL => Some("EVDEV_REL_HWHEEL"),
        EVDEV_REL_HWHEEL_HI_RES => Some("EVDEV_REL_HWHEEL_HI_RES"),
        EVDEV_REL_DIAL => Some("EVDEV_REL_DIAL"),
        EVDEV_REL_MAX => Some("EVDEV_REL_MAX"),
        EVDEV_ABS_X => Some("EVDEV_ABS_X"),
        EVDEV_ABS_Y => Some("EVDEV_ABS_Y"),
        EVDEV_ABS_Z => Some("EVDEV_ABS_Z"),
        EVDEV_ABS_RX => Some("EVDEV_ABS_RX"),
        EVDEV_ABS_RY => Some("EVDEV_ABS_RY"),
        EVDEV_ABS_RZ => Some("EVDEV_ABS_RZ"),
        EVDEV_ABS_PRESSURE => Some("EVDEV_ABS_PRESSURE"),
        EVDEV_ABS_DISTANCE => Some("EVDEV_ABS_DISTANCE"),
        EVDEV_ABS_THROTTLE => Some("EVDEV_ABS_THROTTLE"),
        EVDEV_ABS_RUDDER => Some("EVDEV_ABS_RUDDER"),
        EVDEV_ABS_WHEEL => Some("EVDEV_ABS_WHEEL"),
        EVDEV_ABS_MISC => Some("EVDEV_ABS_MISC"),
        EVDEV_ABS_TILT_X => Some("EVDEV_ABS_TILT_X"),
        EVDEV_ABS_TILT_Y => Some("EVDEV_ABS_TILT_Y"),
        EVDEV_ABS_MT_SLOT => Some("EVDEV_ABS_MT_SLOT"),
        EVDEV_ABS_MT_POSITION_X => Some("EVDEV_ABS_MT_POSITION_X"),
        EVDEV_ABS_MT_POSITION_Y => Some("EVDEV_ABS_MT_POSITION_Y"),
        EVDEV_ABS_MT_TOOL_TYPE => Some("EVDEV_ABS_MT_TOOL_TYPE"),
        EVDEV_ABS_MT_TRACKING_ID => Some("EVDEV_ABS_MT_TRACKING_ID"),
        EVDEV_ABS_MT_TOUCH_MAJOR => Some("EVDEV_ABS_MT_TOUCH_MAJOR"),
        EVDEV_ABS_MT_TOUCH_MINOR => Some("EVDEV_ABS_MT_TOUCH_MINOR"),
        EVDEV_ABS_MT_ORIENTATION => Some("EVDEV_ABS_MT_ORIENTATION"),
        EVDEV_ABS_MT_PRESSURE => Some("EVDEV_ABS_MT_PRESSURE"),
        EVDEV_ABS_MT_DISTANCE => Some("EVDEV_ABS_MT_DISTANCE"),
        EVDEV_ABS_MAX => Some("EVDEV_ABS_MAX"),
        EVDEV_SW_LID => Some("EVDEV_SW_LID"),
        EVDEV_SW_TABLET_MODE => Some("EVDEV_SW_TABLET_MODE"),
        EVDEV_SW_KEYPAD_SLIDE => Some("EVDEV_SW_KEYPAD_SLIDE"),
        EVDEV_SW_MAX => Some("EVDEV_SW_MAX"),
        EVDEV_MSC_SCAN => Some("EVDEV_MSC_SCAN"),
        EVDEV_MSC_SERIAL => Some("EVDEV_MSC_SERIAL"),
        EVDEV_MSC_TIMESTAMP => Some("EVDEV_MSC_TIMESTAMP"),
        _ => None,
    }
}

pub fn evdev_usage_from(usage: u32) -> EvdevUsage {
    EvdevUsage(usage)
}

pub fn evdev_usage_enum(usage: EvdevUsage) -> u32 {
    usage.0
}

pub fn evdev_usage_from_code(type_: u32, code: u32) -> EvdevUsage {
    EvdevUsage(evbit(type_, code))
}

pub fn evdev_usage_type(usage: EvdevUsage) -> u16 {
    (usage.0 >> 16) as u16
}

pub fn evdev_usage_code(usage: EvdevUsage) -> u16 {
    (usage.0 & 0xFFFF) as u16
}

pub fn evdev_usage_code_name(usage: EvdevUsage) -> Option<&'static str> {
    libevdev_event_code_get_name(
        evdev_usage_type(usage) as u32,
        evdev_usage_code(usage) as u32,
    )
}

pub fn evdev_usage_type_name(usage: EvdevUsage) -> Option<&'static str> {
    libevdev_event_type_get_name(evdev_usage_type(usage) as u32)
}

pub fn evdev_usage_next(usage: EvdevUsage) -> EvdevUsage {
    evdev_usage_from_code(
        evdev_usage_type(usage) as u32,
        evdev_usage_code(usage) as u32 + 1,
    )
}

pub fn evdev_usage_is_button(usage: EvdevUsage) -> bool {
    match usage.0 {
        EVDEV_BTN_TOOL_PEN
        | EVDEV_BTN_TOOL_RUBBER
        | EVDEV_BTN_TOOL_BRUSH
        | EVDEV_BTN_TOOL_PENCIL
        | EVDEV_BTN_TOOL_AIRBRUSH
        | EVDEV_BTN_TOOL_MOUSE
        | EVDEV_BTN_TOOL_LENS
        | EVDEV_BTN_TOOL_QUINTTAP
        | EVDEV_BTN_TOOL_DOUBLETAP
        | EVDEV_BTN_TOOL_TRIPLETAP
        | EVDEV_BTN_TOOL_QUADTAP
        | EVDEV_BTN_TOOL_FINGER
        | EVDEV_BTN_TOUCH => false,
        EVDEV_BTN_STYLUS | EVDEV_BTN_STYLUS2 | EVDEV_BTN_STYLUS3 => true,
        u if (EVDEV_BTN_MISC..EVDEV_BTN_DIGI).contains(&u) => true,
        u if (EVDEV_BTN_WHEEL..=EVDEV_BTN_GEAR_UP).contains(&u) => true,
        u if (EVDEV_BTN_DPAD_UP..=EVDEV_BTN_DPAD_RIGHT).contains(&u) => true,
        u if (EVDEV_BTN_TRIGGER_HAPPY..=EVDEV_BTN_TRIGGER_HAPPY40).contains(&u) => true,
        _ => false,
    }
}

pub fn evdev_usage_is_key(usage: EvdevUsage) -> bool {
    let u = usage.0;
    (EVDEV_KEY_ESC..=EVDEV_KEY_MICMUTE).contains(&u)
        || (EVDEV_KEY_OK..=EVDEV_KEY_LIGHTS_TOGGLE).contains(&u)
        || (EVDEV_KEY_ALS_TOGGLE..EVDEV_BTN_TRIGGER_HAPPY).contains(&u)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvdevEvent {
    /// This may be a value outside the known usages above but it's just an int.
    pub usage: EvdevUsage,
    pub value: i32,
}

pub fn evdev_event_type(e: &EvdevEvent) -> u16 {
    evdev_usage_type(e.usage)
}

pub fn evdev_event_code(e: &EvdevEvent) -> u16 {
    evdev_usage_code(e.usage)
}

pub fn evdev_event_get_type_name(e: &EvdevEvent) -> Option<&'static str> {
    evdev_usage_type_name(e.usage)
}

pub fn evdev_event_get_code_name(e: &EvdevEvent) -> Option<&'static str> {
    evdev_usage_code_name(e.usage)
}

pub fn evdev_event_to_input_event(e: &EvdevEvent, time: Usec) -> InputEvent {
    let (sec, usec) = usec_to_timeval(time);
    InputEvent {
        type_: evdev_event_type(e),
        code: evdev_event_code(e),
        value: e.value,
        input_event_sec: sec,
        input_event_usec: usec,
    }
}

/// Returns the event and the time of `e`.
pub fn evdev_event_from_input_event(e: &InputEvent) -> (EvdevEvent, Usec) {
    (
        EvdevEvent {
            usage: evdev_usage_from_code(e.type_ as u32, e.code as u32),
            value: e.value,
        },
        input_event_time(e),
    )
}

/// A frame of evdev events, always terminated by a SYN_REPORT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvdevFrame {
    pub max_size: usize,
    pub count: usize,
    pub time: Usec,
    pub events: Vec<EvdevEvent>,
}

/// A reference to a frame (`struct evdev_frame *` with its `refcount`).
pub type EvdevFrameRef = Rc<RefCell<EvdevFrame>>;

/// `evdev_frame_ref`: takes another reference to `frame` and returns it.
pub fn evdev_frame_ref(frame: &EvdevFrameRef) -> EvdevFrameRef {
    assert!(Rc::strong_count(frame) > 0);
    Rc::clone(frame)
}

/// `evdev_frame_unref`: drops the reference `frame` (`None` is permitted); the frame is freed with its last
/// reference. Always returns `None`.
pub fn evdev_frame_unref(frame: Option<EvdevFrameRef>) -> Option<EvdevFrameRef> {
    if let Some(frame) = frame {
        assert!(Rc::strong_count(&frame) > 0);
        if Rc::strong_count(&frame) == 1 {
            let mut f = frame.borrow_mut(); // leaf
            f.max_size = 0;
            f.count = 0;
        }
    }
    None
}

/// Puts `frame` behind its first reference, as upstream's `evdev_frame_new` and `evdev_frame_clone` return it.
// PORT: `evdev_frame_new` and `evdev_frame_clone` return plain values; holders that keep references share them with this.
pub fn evdev_frame_share(frame: EvdevFrame) -> EvdevFrameRef {
    Rc::new(RefCell::new(frame))
}

pub fn evdev_frame_is_empty(frame: &EvdevFrame) -> bool {
    frame.count == 1
}

pub fn evdev_frame_get_count(frame: &EvdevFrame) -> usize {
    frame.count
}

/// The events including the terminating SYN_REPORT.
pub fn evdev_frame_get_events(frame: &EvdevFrame) -> &[EvdevEvent] {
    &frame.events[..frame.count]
}

pub fn evdev_frame_get_events_mut(frame: &mut EvdevFrame) -> &mut [EvdevEvent] {
    let count = frame.count;
    &mut frame.events[..count]
}

pub fn evdev_frame_set_time(frame: &mut EvdevFrame, time: Usec) {
    frame.time = time;
}

pub fn evdev_frame_get_time(frame: &EvdevFrame) -> Usec {
    frame.time
}

pub fn evdev_frame_reset(frame: &mut EvdevFrame) -> Result<(), Errno> {
    frame
        .events
        .iter_mut()
        .for_each(|e| *e = EvdevEvent::default());
    frame.count = 1; // SYN_REPORT is always there
    Ok(())
}

pub fn evdev_frame_new(max_size: usize) -> EvdevFrame {
    EvdevFrame {
        max_size,
        count: 1,
        time: Usec(0),
        events: vec![EvdevEvent::default(); max_size.max(1)],
    }
}

/// Appends events, stopping at the first SYN_REPORT (whose value is kept).
pub fn evdev_frame_append(frame: &mut EvdevFrame, events: &[EvdevEvent]) -> Result<(), Errno> {
    assert!(!events.is_empty());
    let mut nevents = events.len();
    let mut syn_report_value = 0;

    for (i, e) in events.iter().enumerate() {
        if evdev_usage_eq(e.usage, EVDEV_SYN_REPORT) {
            nevents = i;
            syn_report_value = e.value;
            break;
        }
    }

    if nevents > 0 {
        if frame.count + nevents > frame.max_size {
            return Err(Errno::NOMEM);
        }
        let start = frame.count - 1;
        frame.events[start..start + nevents].copy_from_slice(&events[..nevents]);
        frame.count += nevents;
    }

    let last = frame.count - 1;
    frame.events[last] = EvdevEvent {
        usage: EvdevUsage(EVDEV_SYN_REPORT),
        value: syn_report_value,
    };
    Ok(())
}

pub fn evdev_frame_append_one(
    frame: &mut EvdevFrame,
    usage: EvdevUsage,
    value: i32,
) -> Result<(), Errno> {
    if evdev_usage_eq(usage, EVDEV_SYN_REPORT) {
        let last = frame.count - 1;
        frame.events[last] = EvdevEvent {
            usage: EvdevUsage(EVDEV_SYN_REPORT),
            value,
        };
        return Ok(());
    }

    if frame.count >= frame.max_size {
        return Err(Errno::NOMEM);
    }

    let last = frame.count - 1;
    frame.events[last] = EvdevEvent { usage, value };
    frame.count += 1;
    Ok(())
}

pub fn evdev_frame_append_input_event(
    frame: &mut EvdevFrame,
    event: &InputEvent,
) -> Result<(), Errno> {
    let (e, _) = evdev_event_from_input_event(event);
    if evdev_usage_as_uint32_t(e.usage) == EVDEV_SYN_REPORT {
        let time = input_event_time(event);
        evdev_frame_set_time(frame, time);
    }
    evdev_frame_append(frame, &[e])
}

pub fn evdev_frame_set(frame: &mut EvdevFrame, events: &[EvdevEvent]) -> Result<(), Errno> {
    assert!(!events.is_empty());
    let count = events
        .iter()
        .position(|e| evdev_usage_as_uint32_t(e.usage) == EVDEV_SYN_REPORT)
        .unwrap_or(events.len());

    if count > frame.max_size - 1 {
        return Err(Errno::NOMEM);
    }

    evdev_frame_reset(frame)?;
    evdev_frame_append(frame, events)
}

pub fn evdev_frame_clone(frame: &EvdevFrame) -> EvdevFrame {
    let events = evdev_frame_get_events(frame);
    let mut clone = evdev_frame_new(events.len());
    let _ = evdev_frame_append(&mut clone, events);
    evdev_frame_set_time(&mut clone, evdev_frame_get_time(frame));
    clone
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvdevMask {
    pub ev: Bitmask,
    pub rel: Bitmask,
    pub sw: Bitmask,
    /// < BTN_MISC
    pub key: Infmask,
    /// >= BTN_MISC
    pub btn: Infmask,
    pub abs: Infmask,
}

pub fn evdev_mask_reset(mask: &mut EvdevMask) {
    mask.ev = bitmask_new();
    mask.rel = bitmask_new();
    mask.sw = bitmask_new();
    infmask_reset(&mut mask.key);
    infmask_reset(&mut mask.btn);
    infmask_reset(&mut mask.abs);
}

pub fn evdev_mask_new() -> EvdevMask {
    EvdevMask::default()
}

pub fn evdev_mask_set_usage(mask: &mut EvdevMask, usage: EvdevUsage) {
    let type_ = evdev_usage_type(usage) as u32;
    let code = evdev_usage_code(usage) as u32;

    if type_ >= EV_MAX {
        return;
    }

    bitmask_set_bit(&mut mask.ev, type_);

    match type_ {
        EV_ABS => {
            if code <= ABS_MAX {
                infmask_set_bit(&mut mask.abs, code);
            }
        }
        EV_KEY => {
            if code < BTN_MISC {
                infmask_set_bit(&mut mask.key, code);
            } else if code <= KEY_MAX {
                infmask_set_bit(&mut mask.btn, code - BTN_MISC);
            }
        }
        EV_REL => {
            if code <= REL_MAX {
                bitmask_set_bit(&mut mask.rel, code);
            }
        }
        EV_SW => {
            if code <= SW_MAX {
                bitmask_set_bit(&mut mask.sw, code);
            }
        }
        _ => {}
    }
}

pub fn evdev_mask_set_enum(mask: &mut EvdevMask, usage: u32) {
    evdev_mask_set_usage(mask, evdev_usage_from(usage));
}

pub fn evdev_mask_is_set(mask: &EvdevMask, usage: EvdevUsage) -> bool {
    let type_ = evdev_usage_type(usage) as u32;
    let code = evdev_usage_code(usage) as u32;

    if type_ >= EV_MAX {
        return false;
    }

    if !bitmask_bit_is_set(mask.ev, type_) {
        return false;
    }

    match type_ {
        EV_ABS => infmask_bit_is_set(&mask.abs, code),
        EV_KEY => {
            if code < BTN_MISC {
                infmask_bit_is_set(&mask.key, code)
            } else {
                infmask_bit_is_set(&mask.btn, code - BTN_MISC)
            }
        }
        EV_REL => code < 32 && bitmask_bit_is_set(mask.rel, code),
        EV_SW => code < 32 && bitmask_bit_is_set(mask.sw, code),
        _ => false,
    }
}
