// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-apple-magicmouse.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x5,
    vendor: 0x5ac,
    product: 0x30d,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
    (EV_REL, REL_HWHEEL),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 15,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MAJOR,
        minimum: 0,
        maximum: 1020,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MINOR,
        minimum: 0,
        maximum: 1020,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_ORIENTATION,
        minimum: -31,
        maximum: 32,
        fuzz: 1,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: -1100,
        maximum: 1258,
        fuzz: 4,
        flat: 0,
        resolution: 26,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: -1589,
        maximum: 2047,
        fuzz: 4,
        flat: 0,
        resolution: 26,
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
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 272),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 400),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 272),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 400),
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
    type_: DeviceType::Magicmouse,
    shortname: "LITEST_MAGICMOUSE",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: Some(&INTERFACE),
    create: None,
    name: "Apple Magic Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("MOUSE_DPI", "1000")],
    events_fn: None,
};
