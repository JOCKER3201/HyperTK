// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-mouse-wheel-tilt.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x17ef,
    product: 0x6019,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
    (EV_REL, REL_HWHEEL),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MouseWheelTilt,
    shortname: "LITEST_MOUSE_WHEEL_TILT",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: None,
    create: None,
    name: "Wheel Tilt Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[
        ("MOUSE_WHEEL_TILT_HORIZONTAL", "1"),
        ("MOUSE_WHEEL_TILT_VERTICAL", "1"),
    ],
    events_fn: None,
};
