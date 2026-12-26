// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-sony-vaio-keys.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x10,
    vendor: 0x104d,
    product: 0x00,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_UP),
    (EV_KEY, KEY_DOWN),
    (EV_KEY, KEY_MUTE),
    (EV_KEY, KEY_VOLUMEDOWN),
    (EV_KEY, KEY_VOLUMEUP),
    (EV_KEY, KEY_HELP),
    (EV_KEY, KEY_PROG1),
    (EV_KEY, KEY_PROG2),
    (EV_KEY, KEY_BACK),
    (EV_KEY, KEY_EJECTCD),
    (EV_KEY, KEY_F13),
    (EV_KEY, KEY_F14),
    (EV_KEY, KEY_F15),
    (EV_KEY, KEY_F21),
    (EV_KEY, KEY_PROG3),
    (EV_KEY, KEY_PROG4),
    (EV_KEY, KEY_SUSPEND),
    (EV_KEY, KEY_CAMERA),
    (EV_KEY, KEY_BRIGHTNESSDOWN),
    (EV_KEY, KEY_BRIGHTNESSUP),
    (EV_KEY, KEY_MEDIA),
    (EV_KEY, KEY_SWITCHVIDEOMODE),
    (EV_KEY, KEY_BLUETOOTH),
    (EV_KEY, KEY_WLAN),
    (EV_KEY, BTN_THUMB),
    (EV_KEY, KEY_VENDOR),
    (EV_KEY, KEY_FULL_SCREEN),
    (EV_KEY, KEY_ZOOMIN),
    (EV_KEY, KEY_ZOOMOUT),
    (EV_KEY, KEY_FN),
    (EV_KEY, KEY_FN_ESC),
    (EV_KEY, KEY_FN_F8),
    (EV_KEY, KEY_FN_F11),
    (EV_KEY, KEY_FN_1),
    (EV_KEY, KEY_FN_2),
    (EV_KEY, KEY_FN_D),
    (EV_KEY, KEY_FN_E),
    (EV_KEY, KEY_FN_F),
    (EV_KEY, KEY_FN_S),
    (EV_KEY, KEY_FN_B),
    (EV_MSC, MSC_SCAN),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::SonyVaioKeys,
    shortname: "LITEST_SONY_VAIO_KEYS",
    features: LITEST_KEYS,
    interface: None,
    create: None,
    name: "Sony Vaio Keys",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
