// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-touchscreen-mt-tool.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x1,
    vendor: 0x0,
    product: 0x25,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[(EV_KEY, BTN_TOUCH), (INPUT_PROP_MAX, INPUT_PROP_DIRECT)];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 1000,
        maximum: 2500,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 2000,
        maximum: 4500,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 9,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOOL_TYPE,
        minimum: 0,
        maximum: 2,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 1000,
        maximum: 2500,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 2000,
        maximum: 4500,
        fuzz: 0,
        flat: 0,
        resolution: 10,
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
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOOL_TYPE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOOL_TYPE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::TouchscreenMtToolType,
    shortname: "LITEST_TOUCHSCREEN_MT_TOOL_TYPE",
    features: LITEST_TOUCH,
    interface: Some(&INTERFACE),
    create: None,
    name: "touchscreen-mt-tool-type",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
