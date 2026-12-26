// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-mouse-wheel-click-count.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x1234,
    product: 0x5678,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MouseWheelClickCount,
    shortname: "LITEST_MOUSE_WHEEL_CLICK_COUNT",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: None,
    create: None,
    name: "Wheel Click Count Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[
        ("MOUSE_WHEEL_CLICK_ANGLE", "-15"),
        ("MOUSE_WHEEL_CLICK_ANGLE_HORIZONTAL", "13"),
        ("MOUSE_WHEEL_CLICK_COUNT", "-14"),
        ("MOUSE_WHEEL_CLICK_COUNT_HORIZONTAL", "27"),
    ],
    events_fn: None,
};
