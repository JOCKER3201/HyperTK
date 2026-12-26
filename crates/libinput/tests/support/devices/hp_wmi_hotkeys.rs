// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-hp-wmi-hotkeys.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x19,
    vendor: 0x000,
    product: 0x000,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_HELP),
    (EV_KEY, KEY_SETUP),
    (EV_KEY, KEY_PROG1),
    (EV_KEY, KEY_ROTATE_DISPLAY),
    (EV_KEY, KEY_BRIGHTNESSDOWN),
    (EV_KEY, KEY_BRIGHTNESSUP),
    (EV_KEY, KEY_MEDIA),
    (EV_KEY, KEY_UNKNOWN),
    (EV_KEY, KEY_INFO),
    (EV_SW, SW_TABLET_MODE),
    (EV_SW, SW_DOCK),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::HpWmiHotkeys,
    shortname: "LITEST_HP_WMI_HOTKEYS",
    features: LITEST_SWITCH,
    interface: None,
    create: None,
    name: "HP WMI hotkeys",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
