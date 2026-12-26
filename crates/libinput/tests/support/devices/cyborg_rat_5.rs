// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-cyborg-rat-5.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x6a3,
    product: 0xcd5,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_SIDE),
    (EV_KEY, BTN_EXTRA),
    (EV_KEY, BTN_FORWARD),
    (EV_KEY, BTN_TASK),
    (EV_KEY, 0x118),
    (EV_KEY, 0x119),
    (EV_KEY, 0x11a),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::CyborgRat,
    shortname: "LITEST_CYBORG_RAT",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: None,
    create: None,
    name: "Saitek Cyborg R.A.T.5 Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
