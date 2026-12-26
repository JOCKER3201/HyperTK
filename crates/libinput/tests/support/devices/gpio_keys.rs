// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-gpio-keys.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x19,
    vendor: 0x1,
    product: 0x1,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_SW, SW_LID),
    (EV_SW, SW_TABLET_MODE),
    (EV_KEY, KEY_POWER),
    (EV_KEY, KEY_VOLUMEUP),
    (EV_KEY, KEY_VOLUMEDOWN),
    (EV_KEY, KEY_POWER),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::GpioKeys,
    shortname: "LITEST_GPIO_KEYS",
    features: LITEST_SWITCH,
    interface: None,
    create: None,
    name: "gpio-keys",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: Some(
        "[litest gpio quirk]\nMatchName=litest gpio-keys\nAttrLidSwitchReliability=reliable\n",
    ),
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
