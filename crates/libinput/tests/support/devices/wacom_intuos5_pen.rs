// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-intuos5-pen.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x56a,
    product: 0x27,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_0),
    (EV_KEY, BTN_1),
    (EV_KEY, BTN_2),
    (EV_KEY, BTN_3),
    (EV_KEY, BTN_4),
    (EV_KEY, BTN_5),
    (EV_KEY, BTN_6),
    (EV_KEY, BTN_7),
    (EV_KEY, BTN_8),
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_SIDE),
    (EV_KEY, BTN_EXTRA),
    (EV_KEY, BTN_TOOL_PEN),
    (EV_KEY, BTN_TOOL_RUBBER),
    (EV_KEY, BTN_TOOL_BRUSH),
    (EV_KEY, BTN_TOOL_PENCIL),
    (EV_KEY, BTN_TOOL_AIRBRUSH),
    (EV_KEY, BTN_TOOL_MOUSE),
    (EV_KEY, BTN_TOOL_LENS),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_KEY, BTN_STYLUS2),
    (EV_REL, REL_WHEEL),
    (EV_MSC, MSC_SERIAL),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 44704,
        fuzz: 4,
        flat: 0,
        resolution: 200,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 27940,
        fuzz: 4,
        flat: 0,
        resolution: 200,
    },
    AbsDef {
        code: ABS_Z,
        minimum: -900,
        maximum: 899,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_THROTTLE,
        minimum: -1023,
        maximum: 1023,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_WHEEL,
        minimum: 0,
        maximum: 1023,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 2047,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_DISTANCE,
        minimum: 0,
        maximum: 63,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TILT_X,
        minimum: 0,
        maximum: 127,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TILT_Y,
        minimum: 0,
        maximum: 127,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MISC,
        minimum: 0,
        maximum: 0,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static PROXIMITY_IN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_DISTANCE, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_TILT_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_TILT_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MISC, 1050626),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 578837976),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, 0),
    EventTemplate::new(EV_ABS, ABS_Y, 0),
    EventTemplate::new(EV_ABS, ABS_DISTANCE, 0),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, 0),
    EventTemplate::new(EV_ABS, ABS_TILT_X, 0),
    EventTemplate::new(EV_ABS, ABS_TILT_Y, 0),
    EventTemplate::new(EV_ABS, ABS_MISC, 0),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 578837976),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_DISTANCE, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_TILT_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_TILT_Y, AUTO),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 578837976),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_TILT_X | ABS_TILT_Y => Some(0),
        ABS_PRESSURE => Some(100),
        ABS_DISTANCE => Some(0),
        _ => None,
    }
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN,
    tablet_proximity_out_events: PROXIMITY_OUT,
    tablet_motion_events: MOTION,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomIntuos5Pen,
    shortname: "LITEST_WACOM_INTUOS5_PEN",
    features: LITEST_TABLET
        | LITEST_DISTANCE
        | LITEST_TOOL_SERIAL
        | LITEST_TILT
        | LITEST_TOOL_MOUSE
        | LITEST_HOVER,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Intuos5 touch M Pen",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("LIBINPUT_DEVICE_GROUP", "wacom-i5-group")],
    events_fn: None,
};
