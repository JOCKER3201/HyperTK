// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-elan-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x18,
    vendor: 0x4f3,
    product: 0x23b9,
    version: 0x100,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_TOOL_PEN),
    (EV_KEY, BTN_TOOL_RUBBER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_STYLUS),
    (EV_MSC, MSC_SCAN),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 18176,
        fuzz: 0,
        flat: 0,
        resolution: 62,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 10240,
        fuzz: 0,
        flat: 0,
        resolution: 62,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 4096,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static PROXIMITY_IN_EVENTS: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 1),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static PROXIMITY_OUT_EVENTS: &[EventTemplate] = &[
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOTION_EVENTS: &[EventTemplate] = &[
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

fn proximity_in(
    d: &LitestDevice,
    tool_type: u16,
    x: &mut f64,
    y: &mut f64,
    _axes: Option<&[AxisReplacement]>,
) -> bool {
    // nothing special needed for the pen tool, so let litest handle this
    if tool_type == BTN_TOOL_PEN {
        return false;
    }

    // a non-pen tool requires the pen to be in proximity as well.
    let sx = d.scale(ABS_X, *x);
    let sy = d.scale(ABS_Y, *y);
    d.event(EV_ABS, ABS_X, sx);
    d.event(EV_ABS, ABS_X, sy);
    d.event(EV_KEY, BTN_TOOL_PEN, 1);
    d.event(EV_SYN, SYN_REPORT, 0);

    // litest will append the proximity_in_events if we return false, including the right tool event
    false
}

fn proximity_out(d: &LitestDevice, tool_type: u16) -> bool {
    // a non-pen tool requires the pen to go out of proximity as well. litest will append the
    // proximity_out_events if we return false
    if tool_type != BTN_TOOL_PEN {
        d.event(EV_KEY, BTN_TOOL_PEN, 0);
    }

    false
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN_EVENTS,
    tablet_proximity_out_events: PROXIMITY_OUT_EVENTS,
    tablet_motion_events: MOTION_EVENTS,
    get_axis_default: Some(get_axis_default),
    tablet_proximity_in: Some(proximity_in),
    tablet_proximity_out: Some(proximity_out),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::ElanTablet,
    shortname: "LITEST_ELAN_TABLET",
    features: LITEST_TABLET,
    interface: Some(&INTERFACE),
    create: None,
    name: "ELAN2514:00 04F3:23B9",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
