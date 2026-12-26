// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-hid4800-pen.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x18,
    vendor: 0x56a,
    product: 0x4800,
    version: 0x100,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_TOOL_PEN),
    (EV_KEY, BTN_TOOL_RUBBER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_KEY, BTN_STYLUS2),
    (EV_MSC, MSC_SERIAL),
    (INPUT_PROP_MAX, INPUT_PROP_DIRECT),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 21696,
        fuzz: 4,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 13560,
        fuzz: 4,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 2047,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static PROXIMITY_IN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 1),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 297797542),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, 0),
    EventTemplate::new(EV_ABS, ABS_Y, 0),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, 0),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 297797542),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_MSC, MSC_SERIAL, 297797542),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE => Some(100),
        _ => None,
    }
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN,
    tablet_proximity_out_events: PROXIMITY_OUT,
    tablet_motion_events: MOTION,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomHid4800Pen,
    shortname: "LITEST_WACOM_HID4800_PEN",
    features: LITEST_TABLET | LITEST_HOVER,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom HID 4800 Pen",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
