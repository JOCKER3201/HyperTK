// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-generic-singletouch.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x01,
    vendor: 0x02,
    product: 0x03,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[(EV_KEY, BTN_TOUCH), (INPUT_PROP_MAX, INPUT_PROP_DIRECT)];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 10000,
        maximum: 20000,
        fuzz: 0,
        flat: 0,
        resolution: 10,
    },
    AbsDef {
        code: ABS_Y,
        minimum: -2000,
        maximum: 2000,
        fuzz: 0,
        flat: 0,
        resolution: 9,
    },
];

static DOWN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_KEY, BTN_TOUCH, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_KEY, BTN_TOUCH, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::GenericSingletouch,
    shortname: "LITEST_GENERIC_SINGLETOUCH",
    features: LITEST_SINGLE_TOUCH,
    interface: Some(&INTERFACE),
    create: None,
    name: "generic_singletouch",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
