// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-isdv4-524c-pen.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;
use std::cell::{Cell, RefCell};

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x2d1f,
    product: 0x524c,
    version: 0,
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
        maximum: 30931,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 17399,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    },
    AbsDef {
        code: ABS_TILT_X,
        minimum: -90,
        maximum: 90,
        fuzz: 0,
        flat: 0,
        resolution: 57,
    },
    AbsDef {
        code: ABS_TILT_Y,
        minimum: -90,
        maximum: 90,
        fuzz: 0,
        flat: 0,
        resolution: 57,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 4095,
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
    EventTemplate::new(EV_KEY, LITEST_BTN_TOOL_AUTO, 0),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, 0),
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
        ABS_PRESSURE => Some(4000),
        ABS_TILT_X | ABS_TILT_Y => panic!("no default for axis {code}"),
        _ => None,
    }
}

fn create(d: &LitestDevice) -> bool {
    *d.private.borrow_mut() = Some(Box::new(Cell::new(0u16))); // the current tool
    true // we want litest to create our device
}

fn set_tool(d: &LitestDevice, tool: u16) {
    if let Some(cell) = d
        .private
        .borrow()
        .as_ref()
        .and_then(|p| p.downcast_ref::<Cell<u16>>())
    {
        cell.set(tool);
    }
}

fn tool(d: &LitestDevice) -> u16 {
    d.private
        .borrow()
        .as_ref()
        .and_then(|p| p.downcast_ref::<Cell<u16>>())
        .map_or(0, Cell::get)
}

fn prox_in(
    d: &LitestDevice,
    tool_type: u16,
    _x: &mut f64,
    _y: &mut f64,
    _axes: Option<&[AxisReplacement]>,
) -> bool {
    set_tool(d, tool_type);

    false
}

fn prox_out(d: &LitestDevice, _tool_type: u16) -> bool {
    set_tool(d, 0);

    false
}

fn tip_down(
    d: &LitestDevice,
    _x: &mut f64,
    _y: &mut f64,
    _axes: Option<&[AxisReplacement]>,
) -> bool {
    d.event(EV_KEY, BTN_TOOL_PEN, 1);
    false // use the default behavior otherwise
}

fn tip_up(d: &LitestDevice, _x: &mut f64, _y: &mut f64, _axes: Option<&[AxisReplacement]>) -> bool {
    if tool(d) != BTN_TOOL_PEN {
        d.event(EV_KEY, BTN_TOOL_PEN, 0);
    }
    false // use the default behavior otherwise
}

static INTERFACE: Interface = Interface {
    tablet_proximity_in_events: PROXIMITY_IN,
    tablet_proximity_out_events: PROXIMITY_OUT,
    tablet_motion_events: MOTION,
    get_axis_default: Some(get_axis_default),
    tablet_proximity_in: Some(prox_in),
    tablet_proximity_out: Some(prox_out),
    tablet_tip_down: Some(tip_down),
    tablet_tip_up: Some(tip_up),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomIsdv4524cPen,
    shortname: "LITEST_WACOM_ISDV4_524C_PEN",
    features: LITEST_TABLET | LITEST_HOVER,
    interface: Some(&INTERFACE),
    create: Some(create),
    name: "Wacom Co.,Ltd. Pen and multitouch sensor Stylus",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
