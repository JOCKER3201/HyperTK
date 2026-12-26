// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-thinkpad-extrabuttons.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x19,
    vendor: 0x17aa,
    product: 0x5054,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_MUTE),
    (EV_KEY, KEY_VOLUMEUP),
    (EV_KEY, KEY_VOLUMEDOWN),
    (EV_KEY, KEY_SCALE),
    (EV_KEY, KEY_SLEEP),
    (EV_KEY, KEY_FILE),
    (EV_KEY, KEY_PROG1),
    (EV_KEY, KEY_COFFEE),
    (EV_KEY, KEY_BACK),
    (EV_KEY, KEY_CONFIG),
    (EV_KEY, KEY_REFRESH),
    (EV_KEY, KEY_F20),
    (EV_KEY, KEY_F21),
    (EV_KEY, KEY_F24),
    (EV_KEY, KEY_SUSPEND),
    (EV_KEY, KEY_CAMERA),
    (EV_KEY, KEY_SEARCH),
    (EV_KEY, KEY_BRIGHTNESSDOWN),
    (EV_KEY, KEY_BRIGHTNESSUP),
    (EV_KEY, KEY_SWITCHVIDEOMODE),
    (EV_KEY, KEY_KBDILLUMTOGGLE),
    (EV_KEY, KEY_BATTERY),
    (EV_KEY, KEY_WLAN),
    (EV_KEY, KEY_UNKNOWN),
    (EV_KEY, KEY_ZOOM),
    (EV_KEY, KEY_FN_F1),
    (EV_KEY, KEY_FN_F10),
    (EV_KEY, KEY_FN_F11),
    (EV_KEY, KEY_VOICECOMMAND),
    (EV_KEY, KEY_BRIGHTNESS_MIN),
    (EV_SW, SW_RFKILL_ALL),
    (EV_SW, SW_TABLET_MODE),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::ThinkpadExtrabuttons,
    shortname: "LITEST_THINKPAD_EXTRABUTTONS",
    features: LITEST_KEYS | LITEST_SWITCH,
    interface: None,
    create: None,
    name: "ThinkPad Extra Buttons",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[("ID_INPUT_SWITCH", "1")],
    events_fn: None,
};
