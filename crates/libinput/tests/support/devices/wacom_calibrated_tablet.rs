// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-calibrated-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x56a,
    product: 0x501e,
    version: 0x111,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_TOOL_PEN),
    (EV_KEY, BTN_TOOL_RUBBER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_KEY, BTN_STYLUS2),
    (INPUT_PROP_MAX, INPUT_PROP_DIRECT),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 29476,
        fuzz: 4,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 16624,
        fuzz: 4,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 1023,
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
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, 0),
    EventTemplate::new(EV_ABS, ABS_Y, 0),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, 0),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE => Some(100),
        _ => None,
    }
}

fn inverter(
    _d: &LitestDevice,
    x: &mut f64,
    y: &mut f64,
    _axes: Option<&[AxisReplacement]>,
) -> bool {
    // Input data is in percent (0-100), so let's swap x and y around. With our matrix this should
    // be undone by libinput later and the tablet behaves as if normal
    *x = 100.0 - *x;
    *y = 100.0 - *y;

    // let the generic code handle the event
    false
}

fn proximity_in_handler(
    d: &LitestDevice,
    _tool_type: u16,
    x: &mut f64,
    y: &mut f64,
    axes: Option<&[AxisReplacement]>,
) -> bool {
    // let the generic code handle the event
    inverter(d, x, y, axes)
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN,
    tablet_proximity_out_events: PROXIMITY_OUT,
    tablet_motion_events: MOTION,
    get_axis_default: Some(get_axis_default),
    tablet_proximity_in: Some(proximity_in_handler),
    tablet_tip_down: Some(inverter),
    tablet_tip_up: Some(inverter),
    tablet_motion: Some(inverter),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomCalibratedTabletPen,
    shortname: "LITEST_WACOM_CALIBRATED_TABLET_PEN",
    features: LITEST_TABLET | LITEST_PRECALIBRATED,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom MultiTouch Sensor Pen",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[("LIBINPUT_CALIBRATION_MATRIX", "-1 0 1 0 -1 1")],
    events_fn: None,
};
