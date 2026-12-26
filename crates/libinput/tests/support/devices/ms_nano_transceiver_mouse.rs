// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-ms-nano-transceiver-mouse.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x045e,
    product: 0x0800,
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
    (EV_REL, REL_DIAL),
    (EV_REL, REL_HWHEEL),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MsNanoTransceiverMouse,
    shortname: "LITEST_MS_NANO_TRANSCEIVER_MOUSE",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL | LITEST_NO_DEBOUNCE,
    interface: None,
    create: None,
    name: "Microsoft Microsoft® Nano Transceiver v2.0",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
