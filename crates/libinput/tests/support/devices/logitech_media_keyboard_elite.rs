// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-logitech-media-keyboard-elite.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x46d,
    product: 0x30f,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_MUTE),
    (EV_KEY, KEY_VOLUMEDOWN),
    (EV_KEY, KEY_VOLUMEUP),
    (EV_KEY, KEY_UNDO),
    (EV_KEY, KEY_HELP),
    (EV_KEY, KEY_CALC),
    (EV_KEY, KEY_MAIL),
    (EV_KEY, KEY_BOOKMARKS),
    (EV_KEY, KEY_BACK),
    (EV_KEY, KEY_FORWARD),
    (EV_KEY, KEY_NEXTSONG),
    (EV_KEY, KEY_PLAYPAUSE),
    (EV_KEY, KEY_PREVIOUSSONG),
    (EV_KEY, KEY_STOPCD),
    (EV_KEY, KEY_REWIND),
    (EV_KEY, KEY_CONFIG),
    (EV_KEY, KEY_HOMEPAGE),
    (EV_KEY, KEY_REDO),
    (EV_KEY, KEY_FASTFORWARD),
    (EV_KEY, KEY_PRINT),
    (EV_KEY, KEY_SEARCH),
    (EV_KEY, KEY_SAVE),
    (EV_KEY, 319),
    (EV_KEY, BTN_TOOL_QUINTTAP),
    (EV_KEY, BTN_STYLUS3),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_KEY, KEY_ZOOMIN),
    (EV_KEY, KEY_ZOOMOUT),
    (EV_KEY, KEY_ZOOMRESET),
    (EV_KEY, KEY_WORDPROCESSOR),
    (EV_KEY, KEY_SPREADSHEET),
    (EV_KEY, KEY_PRESENTATION),
    (EV_KEY, KEY_MESSENGER),
    (EV_MSC, MSC_SCAN),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::KeyboardLogitechMediaKeyboardElite,
    shortname: "LITEST_KEYBOARD_LOGITECH_MEDIA_KEYBOARD_ELITE",
    features: LITEST_KEYS,
    interface: None,
    create: None,
    name: "Logitech Logitech USB Keyboard Consumer Control",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
