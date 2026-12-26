// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wheel-only.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x1,
    product: 0x2,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[(EV_REL, REL_WHEEL)];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WheelOnly,
    shortname: "LITEST_WHEEL_ONLY",
    features: LITEST_WHEEL,
    interface: None,
    create: None,
    name: "wheel only device",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[("ID_INPUT_KEY", "1")],
    events_fn: None,
};
