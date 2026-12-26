// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-cintiq-pro-16-pad.c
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
    product: 0x350,
    version: 0xb,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_STYLUS),
    (EV_KEY, KEY_BUTTONCONFIG),
    (EV_KEY, KEY_CONTROLPANEL),
    (EV_KEY, KEY_ONSCREEN_KEYBOARD),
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
        maximum: 0,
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
    type_: DeviceType::WacomCintiqPro16Pad,
    shortname: "LITEST_WACOM_CINTIQ_PRO16_PAD",
    features: LITEST_TABLET_PAD,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Cintiq Pro 16 Pad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[
        ("ID_INPUT_TABLET_PAD", "1"),
        ("LIBINPUT_DEVICE_GROUP", "wacom-pro16-group"),
    ],
    events_fn: None,
};
