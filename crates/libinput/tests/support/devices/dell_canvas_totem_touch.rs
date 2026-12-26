// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-dell-canvas-totem-touch.c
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
    (EV_KEY, BTN_TOUCH),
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
        code: ABS_X,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 55,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 98,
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
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::DellCanvasTotemTouch,
    shortname: "LITEST_DELL_CANVAS_TOTEM_TOUCH",
    features: LITEST_TOUCH,
    interface: Some(&INTERFACE),
    create: None,
    name: "Advanced Silicon S.A. CoolTouch® System",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("LIBINPUT_DEVICE_GROUP", "dell-canvas-totem-group")],
    events_fn: None,
};
