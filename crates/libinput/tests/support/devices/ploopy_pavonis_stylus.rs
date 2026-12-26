// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-ploopy-pavonis-stylus.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0xfeed,
    product: 0x0000,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_TOOL_PEN),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_MSC, MSC_SCAN),
    (INPUT_PROP_MAX, INPUT_PROP_DIRECT),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 15600,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 9900,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    },
];

static PROXIMITY_IN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, 0),
    EventTemplate::new(EV_ABS, ABS_Y, 0),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(_code: u16) -> Option<i32> {
    None
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN,
    tablet_proximity_out_events: PROXIMITY_OUT,
    tablet_motion_events: MOTION,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::PloopyPavonisStylus,
    shortname: "LITEST_PLOOPY_PAVONIS_STYLUS",
    features: LITEST_TABLET,
    interface: Some(&INTERFACE),
    create: None,
    name: "Ploopy Corporation Ploopy Pavonis Trackpad Stylus",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
