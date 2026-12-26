// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-wacom-cintiq-24hdt-pad.c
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
    product: 0xf8,
    version: 0x110,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, KEY_PROG1),
    (EV_KEY, KEY_PROG2),
    (EV_KEY, KEY_PROG3),
    (EV_KEY, BTN_0),
    (EV_KEY, BTN_1),
    (EV_KEY, BTN_2),
    (EV_KEY, BTN_3),
    (EV_KEY, BTN_4),
    (EV_KEY, BTN_5),
    (EV_KEY, BTN_6),
    (EV_KEY, BTN_7),
    (EV_KEY, BTN_8),
    (EV_KEY, BTN_9),
    (EV_KEY, BTN_SOUTH),
    (EV_KEY, BTN_EAST),
    (EV_KEY, BTN_C),
    (EV_KEY, BTN_NORTH),
    (EV_KEY, BTN_WEST),
    (EV_KEY, BTN_Z),
    (EV_KEY, BTN_STYLUS),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_WHEEL,
        minimum: 0,
        maximum: 71,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_THROTTLE,
        minimum: 0,
        maximum: 71,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MISC,
        minimum: 0,
        maximum: 0,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

static DOWN: &[EventTemplate] = &[];

static MOVE: &[EventTemplate] = &[];

static RING_START: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_WHEEL, AUTO),
    EventTemplate::new(EV_ABS, ABS_MISC, 15),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static RING_CHANGE: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_WHEEL, AUTO),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static RING_END: &[EventTemplate] = &[
    EventTemplate::new(EV_ABS, ABS_WHEEL, 0),
    EventTemplate::new(EV_ABS, ABS_MISC, 0),
    EventTemplate::new(EV_SYN, SYN_REPORT, 0),
];

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    pad_ring_start_events: RING_START,
    pad_ring_change_events: RING_CHANGE,
    pad_ring_end_events: RING_END,
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::WacomCintiq24hdtPad,
    shortname: "LITEST_WACOM_CINTIQ_24HDT_PAD",
    features: LITEST_TABLET_PAD | LITEST_RING,
    interface: Some(&INTERFACE),
    create: None,
    name: "Wacom Cintiq 24 HD touch Pad",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[
        ("ID_INPUT_TABLET_PAD", "1"),
        ("LIBINPUT_DEVICE_GROUP", "wacom-24hdt-group"),
    ],
    events_fn: None,
};
