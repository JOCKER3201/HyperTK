// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-keypad-slide-switch.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x19,
    vendor: 0x0,
    product: 0x5,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_SW, SW_KEYPAD_SLIDE),
    (EV_SW, SW_CAMERA_LENS_COVER),
    (EV_KEY, KEY_CAMERA_FOCUS),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::KeypadSlideSwitch,
    shortname: "LITEST_KEYPAD_SLIDE_SWITCH",
    features: LITEST_SWITCH,
    interface: None,
    create: None,
    name: "Keypad Slide Switch",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
