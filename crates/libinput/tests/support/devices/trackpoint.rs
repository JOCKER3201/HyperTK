// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-trackpoint.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x2,
    product: 0xa,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
    (INPUT_PROP_MAX, INPUT_PROP_POINTING_STICK),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::Trackpoint,
    shortname: "LITEST_TRACKPOINT",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_POINTINGSTICK,
    interface: None,
    create: None,
    name: "TPPS/2 IBM TrackPoint",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
