// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-mouse-ps2.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x0002,
    product: 0x0006,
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
    (EV_REL, REL_WHEEL),
    (EV_REL, REL_HWHEEL),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MousePs2,
    shortname: "LITEST_MOUSE_PS2",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: None,
    create: None,
    name: "ImExPS/2 Generic Explorer Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
