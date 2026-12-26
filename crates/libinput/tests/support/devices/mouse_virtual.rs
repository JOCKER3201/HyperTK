// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-mouse-virtual.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x1,
    product: 0x2,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[(EV_REL, REL_WHEEL), (EV_REL, REL_WHEEL_HI_RES)];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MouseVirtual,
    shortname: "LITEST_MOUSE_VIRTUAL",
    features: LITEST_WHEEL | LITEST_IGNORED,
    interface: None,
    create: None,
    name: "Virtual Mouse",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: Some(
        "[litest Virtual Mouse is virtual]\nMatchName=litest Virtual Mouse\nAttrIsVirtual=1\n",
    ),
    udev_properties: &[],
    events_fn: None,
};
