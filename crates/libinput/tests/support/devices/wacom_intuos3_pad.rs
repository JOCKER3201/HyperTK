// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-intuos3-pad.c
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
    product: 0xb7,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_0),
    (EV_KEY, BTN_1),
    (EV_KEY, BTN_2),
    (EV_KEY, BTN_3),
    (EV_KEY, BTN_STYLUS),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_RX,
        minimum: 0,
        maximum: 4096,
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

static DOWN: &[EventTemplate] = &[];

static MOVE: &[EventTemplate] = &[];

static STRIP_START: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_RX, AUTO),
    EventTemplate::new(EV_ABS, ABS_MISC, 15),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static STRIP_CHANGE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_RX, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static STRIP_END: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_RX, 0),
    EventTemplate::new(EV_ABS, ABS_MISC, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    pad_strip_start_events: STRIP_START,
    pad_strip_change_events: STRIP_CHANGE,
    pad_strip_end_events: STRIP_END,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomIntuos3Pad,
    shortname: "LITEST_WACOM_INTUOS3_PAD",
    features: LITEST_TABLET_PAD | LITEST_STRIP,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Intuos3 4x6 Pad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("ID_INPUT_TABLET_PAD", "1")],
    events_fn: None,
};
