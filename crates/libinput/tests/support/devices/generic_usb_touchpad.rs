// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-generic-usb-touchpad.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x3,
    vendor: 0x1209,
    product: 0x1,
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
        maximum: 1151,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 738,
        fuzz: 0,
        flat: 0,
        resolution: 14,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 14,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 1151,
        fuzz: 0,
        flat: 0,
        resolution: 12,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 738,
        fuzz: 0,
        flat: 0,
        resolution: 14,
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
    type_: DeviceType::GenericUsbcomboTouchpad,
    shortname: "LITEST_GENERIC_USBCOMBO_TOUCHPAD",
    features: LITEST_TOUCHPAD | LITEST_CLICKPAD | LITEST_BUTTON,
    interface: Some(&INTERFACE),
    create: None,
    name: "Generic USB KeyTouch Combo Touchpad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: Some(
        "[litest Generic USB KeyTouch Combo Touchpad]\nMatchName=litest Generic USB KeyTouch Combo Touchpad\nAttrTPKComboLayout=below\n",
    ),
    udev_properties: &[("ID_INPUT_TOUCHPAD_INTEGRATION", "external")],
    events_fn: None,
};
