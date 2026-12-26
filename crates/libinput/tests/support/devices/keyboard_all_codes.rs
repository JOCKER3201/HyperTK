// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-keyboard-all-codes.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.
// PORT: the key list is built by the create function at runtime from the evdev name tables.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x1,
    product: 0x1,
    version: 0,
};

fn all_codes_create(_d: &LitestDevice) -> bool {
    true // we want litest to create our device
}

/// The `create` of this device in upstream builds its key list at runtime: every `EV_KEY` code below
/// `KEY_MAX` whose libevdev name does not start with `BTN_`, plus the `LED_*` codes.
fn all_codes_events() -> Vec<(u16, u16)> {
    let mut events = Vec::new();
    for code in 0..KEY_MAX {
        let Some(name) = event_code_get_name(EV_KEY, code) else {
            continue;
        };
        if name.starts_with("BTN_") {
            continue;
        }
        events.push((EV_KEY, code));
    }
    events
}

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::KeyboardAllCodes,
    shortname: "LITEST_KEYBOARD_ALL_CODES",
    features: LITEST_KEYS,
    interface: None,
    create: Some(all_codes_create),
    name: "All event codes keyboard",
    id: INPUT_ID,
    events: &[],
    absinfo: &[],
    quirk_file: None,
    udev_properties: &[],
    events_fn: Some(all_codes_events),
};
