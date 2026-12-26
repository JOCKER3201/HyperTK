// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-mouse-wheel-hires-disabled.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x1234,
    product: 0xabcd,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
    (EV_REL, REL_WHEEL_HI_RES),
    (EV_REL, REL_HWHEEL),
    (EV_REL, REL_HWHEEL_HI_RES),
];

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::MouseWheelHiresDisabled,
    shortname: "LITEST_MOUSE_WHEEL_HIRES_DISABLED",
    features: LITEST_RELATIVE | LITEST_BUTTON | LITEST_WHEEL,
    interface: None,
    create: None,
    name: "Mouse with disabled high-res wheels",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: &[],
    quirk_file: Some(
        "[litest hires wheel disabled mouse]\nMatchName=litest Mouse with disabled high-res wheels\nAttrEventCode=-REL_WHEEL_HI_RES;-REL_HWHEEL_HI_RES\n",
    ),
    udev_properties: &[],
    events_fn: None,
};
