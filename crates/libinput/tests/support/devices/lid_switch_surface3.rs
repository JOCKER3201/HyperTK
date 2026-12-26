// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-lid-switch-surface3.c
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

static EVENTS: &[(u16, u16)] = &[(EV_SW, SW_LID)];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::LidSwitchSurface3,
    shortname: "LITEST_LID_SWITCH_SURFACE3",
    features: LITEST_SWITCH,
    interface: None,
    create: None,
    name: "Lid Switch Surface3",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: Some(
        "[litest Surface Lid]\nMatchName=litest Lid Switch Surface3\nAttrLidSwitchReliability=write_open\n",
    ),
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
