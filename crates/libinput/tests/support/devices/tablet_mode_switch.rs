// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-tablet-mode-switch.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x18,
    vendor: 0x123,
    product: 0x456,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_SW, SW_TABLET_MODE),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::TabletModeUnreliable,
    shortname: "LITEST_TABLET_MODE_UNRELIABLE",
    features: LITEST_SWITCH,
    interface: None,
    create: None,
    name: "Unreliable Tablet Mode Switch device",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: Some(
        "[litest unreliable tablet mode switch]\nMatchName=litest Unreliable Tablet Mode Switch device\nModelTabletModeSwitchUnreliable=1\n",
    ),
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
