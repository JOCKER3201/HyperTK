// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-logitech-trackball.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x46d,
    product: 0xc408,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_SIDE),
    (EV_KEY, BTN_EXTRA),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::LogitechTrackball,
    shortname: "LITEST_LOGITECH_TRACKBALL",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_TRACKBALL,
    interface: None,
    create: None,
    name: "Logitech USB Trackball",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
