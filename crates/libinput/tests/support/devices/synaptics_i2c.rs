// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-synaptics-i2c.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x18,
    vendor: 0x6cb,
    product: 0x76ad,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_TOOL_FINGER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_TOOL_DOUBLETAP),
    (EV_KEY, BTN_TOOL_TRIPLETAP),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
    (INPUT_PROP_MAX, INPUT_PROP_BUTTONPAD),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 1216,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 680,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 1216,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 680,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_MT_TRACKING_ID,
        minimum: 0,
        maximum: 65535,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static MOVE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
    EventTemplate::new(EV_ABS, ABS_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_Y, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_X, AUTO),
    EventTemplate::new(EV_ABS, ABS_MT_POSITION_Y, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::SynapticsI2c,
    shortname: "LITEST_SYNAPTICS_I2C",
    features: LITEST_TOUCHPAD | LITEST_CLICKPAD | LITEST_BUTTON,
    interface: Some(&INTERFACE),
    create: None,
    name: "DLL0704:01 06CB:76AD Touchpad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: Some(
        "[litest Synaptics i2c Touchpad]\nMatchName=litest DLL0704:01 06CB:76AD Touchpad\nModelTouchpadVisibleMarker=1\n",
    ),
    udev_properties: &[],
    events_fn: None,
};
