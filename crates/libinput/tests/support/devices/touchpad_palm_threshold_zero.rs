// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-touchpad-palm-threshold-zero.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x2,
    product: 0x7,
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
    (EV_KEY, BTN_0),
    (EV_KEY, BTN_1),
    (EV_KEY, BTN_2),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
    (INPUT_PROP_MAX, INPUT_PROP_BUTTONPAD),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 1266,
        maximum: 5676,
        fuzz: 0,
        flat: 0,
        resolution: 45,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 1096,
        maximum: 4758,
        fuzz: 0,
        flat: 0,
        resolution: 68,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 255,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TOOL_WIDTH,
        minimum: 0,
        maximum: 15,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 1266,
        maximum: 5676,
        fuzz: 0,
        flat: 0,
        resolution: 45,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 1096,
        maximum: 4758,
        fuzz: 0,
        flat: 0,
        resolution: 68,
    },
    AbsDef {
        code: ABS_MT_TRACKING_ID,
        minimum: 0,
        maximum: 65535,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_PRESSURE,
        minimum: 0,
        maximum: 255,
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
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE | ABS_MT_PRESSURE => Some(30),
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
    type_: DeviceType::TouchpadPalmpressureZero,
    shortname: "LITEST_TOUCHPAD_PALMPRESSURE_ZERO",
    features: LITEST_IGNORED,
    interface: Some(&INTERFACE),
    create: None,
    name: "Touchpad PalmPressureThreshold 0",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: Some(
        "[litest TouchpadPalmPressure Zero]\nMatchName=litest Touchpad PalmPressureThreshold 0\nAttrPalmPressureThreshold=0\n",
    ),
    udev_properties: &[],
    events_fn: None,
};
