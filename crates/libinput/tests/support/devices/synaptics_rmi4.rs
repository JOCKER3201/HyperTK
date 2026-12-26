// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-synaptics-rmi4.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x1d,
    vendor: 0x6cb,
    product: 0x0,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_TOOL_FINGER),
    (EV_KEY, BTN_TOOL_QUINTTAP),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_TOOL_DOUBLETAP),
    (EV_KEY, BTN_TOOL_TRIPLETAP),
    (EV_KEY, BTN_TOOL_QUADTAP),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
    (INPUT_PROP_MAX, INPUT_PROP_BUTTONPAD),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 1940,
        fuzz: 0,
        flat: 0,
        resolution: 20,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 1062,
        fuzz: 0,
        flat: 0,
        resolution: 20,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 255,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 4,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MAJOR,
        minimum: 0,
        maximum: 15,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TOUCH_MINOR,
        minimum: 0,
        maximum: 15,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_ORIENTATION,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 1940,
        fuzz: 0,
        flat: 0,
        resolution: 20,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 1062,
        fuzz: 0,
        flat: 0,
        resolution: 20,
    },
    AbsDef {
        code: ABS_MT_TOOL_TYPE,
        minimum: 0,
        maximum: 2,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_TRACKING_ID,
        minimum: 0,
        maximum: 65535,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_PRESSURE,
        minimum: 0,
        maximum: 255,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, 0),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 2),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 2),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_PRESSURE, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_ORIENTATION, 0),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 2),
    EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 2),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

fn get_axis_default(code: u16) -> Option<i32> {
    match code {
        ABS_PRESSURE | ABS_MT_PRESSURE => Some(30),
        _ => None,
    }
}

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    get_axis_default: Some(get_axis_default),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::SynapticsRmi4,
    shortname: "LITEST_SYNAPTICS_RMI4",
    features: LITEST_TOUCHPAD | LITEST_CLICKPAD | LITEST_BUTTON,
    interface: Some(&INTERFACE),
    create: None,
    name: "Synaptics TM3053-004",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
