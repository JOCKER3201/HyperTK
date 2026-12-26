// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-bcm5974.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x5ac,
    product: 0x249,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_TOOL_FINGER),
    (EV_KEY, BTN_TOOL_QUINTTAP),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_TOOL_DOUBLETAP),
    (EV_KEY, BTN_TOOL_TRIPLETAP),
    (EV_KEY, BTN_TOOL_QUADTAP),
    (INPUT_PROP_MAX, INPUT_PROP_BUTTONPAD),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: -4824,
        maximum: 4824,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_Y,
        minimum: -172,
        maximum: 4290,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 256,
        fuzz: 5,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TOOL_WIDTH,
        minimum: 0,
        maximum: 16,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 15,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: -4824,
        maximum: 4824,
        fuzz: 17,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: -172,
        maximum: 4290,
        fuzz: 17,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_ORIENTATION,
        minimum: -16384,
        maximum: 16384,
        fuzz: 3276,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MAJOR,
        minimum: 0,
        maximum: 2048,
        fuzz: 81,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MINOR,
        minimum: 0,
        maximum: 2048,
        fuzz: 81,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_WIDTH_MAJOR,
        minimum: 0,
        maximum: 2048,
        fuzz: 81,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_WIDTH_MINOR,
        minimum: 0,
        maximum: 2048,
        fuzz: 81,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TRACKING_ID,
        minimum: 0,
        maximum: 65535,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE | ABS_MT_PRESSURE => Some(30),
        ABS_MT_TOUCH_MAJOR | ABS_MT_TOUCH_MINOR => Some(200),
        // success without a value: the event is not sent (the C function returns 0 and leaves the value alone)
        ABS_MT_ORIENTATION => Some(AUTO),
        _ => None,
    }
}

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::Bcm5974,
    shortname: "LITEST_BCM5974",
    features: LITEST_TOUCHPAD | LITEST_CLICKPAD | LITEST_BUTTON | LITEST_APPLE_CLICKPAD,
    interface: Some(&INTERFACE),
    create: None,
    name: "bcm5974",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
