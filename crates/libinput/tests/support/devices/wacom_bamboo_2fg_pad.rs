// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-bamboo-2fg-pad.c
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
    version: 0x100,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_FORWARD),
    (EV_KEY, BTN_BACK),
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
];

static DOWN: &[EventTemplate] = &[];

static MOVE: &[EventTemplate] = &[];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomBamboo2fgPad,
    shortname: "LITEST_WACOM_BAMBOO_2FG_PAD",
    features: LITEST_TABLET_PAD,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Bamboo 2FG 4x5 Pad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("ID_INPUT_TABLET_PAD", "1"), ("LIBINPUT_DEVICE_GROUP", "1")],
    events_fn: None,
};
