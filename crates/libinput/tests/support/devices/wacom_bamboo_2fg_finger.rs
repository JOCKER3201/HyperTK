// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-bamboo-2fg-finger.c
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
    product: 0xd1,
    version: 0x110,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_TOOL_FINGER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_TOOL_DOUBLETAP),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 15360,
        fuzz: 0,
        flat: 0,
        resolution: 128,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 10240,
        fuzz: 0,
        flat: 0,
        resolution: 128,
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
        minimum: 0,
        maximum: 15360,
        fuzz: 0,
        flat: 0,
        resolution: 128,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 10240,
        fuzz: 0,
        flat: 0,
        resolution: 128,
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
        code: ABS_MISC,
        minimum: 0,
        maximum: 0,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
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
    type_: DeviceType::WacomBamboo2fgFinger,
    shortname: "LITEST_WACOM_BAMBOO_2FG_FINGER",
    features: LITEST_TOUCHPAD,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Bamboo 2FG 4x5 Finger",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[
        ("LIBINPUT_DEVICE_GROUP", "wacom-bamboo-2fg-group"),
        ("ID_INPUT_TABLET", "1"),
        ("ID_INPUT_TOUCHPAD", "1"),
    ],
    events_fn: None,
};
