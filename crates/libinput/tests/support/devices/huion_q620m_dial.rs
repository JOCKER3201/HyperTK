// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-huion-q620m-dial.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x256c,
    product: 0x006d,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_0),
    (EV_REL, REL_WHEEL),
    (EV_REL, REL_WHEEL_HI_RES),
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
        code: ABS_MISC,
        minimum: 0,
        maximum: 255,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[];

static MOVE: &[EventTemplate] = &[];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::HuionQ620mDial,
    shortname: "LITEST_HUION_Q620M_DIAL",
    features: LITEST_TABLET_PAD | LITEST_DIAL,
    interface: Some(&INTERFACE),
    create: None,
    name: "HUION Huion Tablet_Q620M Dial",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("ID_INPUT_TABLET_PAD", "1")],
    events_fn: None,
};
