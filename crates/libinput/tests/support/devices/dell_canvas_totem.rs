// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-dell-canvas-totem.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x2575,
    product: 0x0204,
    version: 0x111,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_0),
    (EV_MSC, MSC_TIMESTAMP),
    (INPUT_PROP_MAX, INPUT_PROP_DIRECT),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 4,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MAJOR,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MINOR,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_MT_ORIENTATION,
        minimum: -89,
        maximum: 89,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 55,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 98,
    },
    AbsDef {
        code: ABS_MT_TOOL_TYPE,
        minimum: 9,
        maximum: 10,
        fuzz: 0,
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
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, 0),
    EventTemplate::new(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_DIAL),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 718),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 718),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static UP: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, 0),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, -1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, 0),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 718),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 718),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_MT_ORIENTATION => Some(0),
        _ => None,
    }
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: DOWN,
    tablet_proximity_out_events: UP,
    tablet_motion_events: MOVE,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::DellCanvasTotem,
    shortname: "LITEST_DELL_CANVAS_TOTEM",
    features: LITEST_TOTEM | LITEST_TABLET,
    interface: Some(&INTERFACE),
    create: None,
    name: "Advanced Silicon S.A. CoolTouch® System System Multi Axis",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("LIBINPUT_DEVICE_GROUP", "dell-canvas-totem-group")],
    events_fn: None,
};
