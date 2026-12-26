// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-aiptek-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x8ca,
    product: 0x10,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_ESC),
    (EV_KEY, KEY_F1),
    (EV_KEY, KEY_F2),
    (EV_KEY, KEY_F3),
    (EV_KEY, KEY_F4),
    (EV_KEY, KEY_F5),
    (EV_KEY, KEY_F6),
    (EV_KEY, KEY_F7),
    (EV_KEY, KEY_F8),
    (EV_KEY, KEY_F9),
    (EV_KEY, KEY_F10),
    (EV_KEY, KEY_F11),
    (EV_KEY, KEY_F12),
    (EV_KEY, KEY_STOP),
    (EV_KEY, KEY_AGAIN),
    (EV_KEY, KEY_PROPS),
    (EV_KEY, KEY_UNDO),
    (EV_KEY, KEY_FRONT),
    (EV_KEY, KEY_COPY),
    (EV_KEY, KEY_OPEN),
    (EV_KEY, KEY_PASTE),
    (EV_KEY, KEY_F13),
    (EV_KEY, KEY_F14),
    (EV_KEY, KEY_F15),
    (EV_KEY, KEY_F16),
    (EV_KEY, KEY_F17),
    (EV_KEY, KEY_F18),
    (EV_KEY, KEY_F19),
    (EV_KEY, KEY_F20),
    (EV_KEY, KEY_F21),
    (EV_KEY, KEY_F22),
    (EV_KEY, KEY_F23),
    (EV_KEY, KEY_F24),
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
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
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
    (EV_MSC, MSC_SERIAL),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 5999,
        fuzz: 0,
        flat: 0,
        resolution: 26,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 4499,
        fuzz: 0,
        flat: 0,
        resolution: 15,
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
        maximum: 1023,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TILT_X,
        minimum: -128,
        maximum: 127,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_TILT_Y,
        minimum: -128,
        maximum: 127,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static PROXIMITY_IN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_PRESSURE, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE => Some(100),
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
    type_: DeviceType::Aiptek,
    shortname: "LITEST_AIPTEK",
    features: LITEST_TABLET | LITEST_HOVER | LITEST_FORCED_PROXOUT,
    interface: Some(&INTERFACE),
    create: None,
    name: "Aiptek",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
