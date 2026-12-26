// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-alps-3fg.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;
use std::cell::{Cell, RefCell};

static INPUT_ID: InputId = InputId {
    bustype: 0x11,
    vendor: 0x2,
    product: 0x8,
    version: 0x700,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_TOOL_FINGER),
    (EV_KEY, BTN_TOUCH),
    (EV_KEY, BTN_TOOL_DOUBLETAP),
    (EV_KEY, BTN_TOOL_TRIPLETAP),
    (EV_KEY, BTN_TOOL_QUADTAP),
    (EV_KEY, BTN_TOOL_QUINTTAP),
    (INPUT_PROP_MAX, INPUT_PROP_POINTER),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 4095,
        fuzz: 0,
        flat: 0,
        resolution: 37,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 2047,
        fuzz: 0,
        flat: 0,
        resolution: 26,
    },
    AbsDef {
        code: ABS_PRESSURE,
        minimum: 0,
        maximum: 127,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_SLOT,
        minimum: 0,
        maximum: 3,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 4095,
        fuzz: 0,
        flat: 0,
        resolution: 37,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 2047,
        fuzz: 0,
        flat: 0,
        resolution: 26,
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

struct Alps {
    first: Cell<u32>,
    second: Cell<u32>,
    active_touches: Cell<u32>,
}

fn alps_create(d: &LitestDevice) -> bool {
    *d.private.borrow_mut() = Some(Box::new(Alps {
        first: Cell::new(0),
        second: Cell::new(0),
        active_touches: Cell::new(0),
    }));
    true // we want litest to create our device
}

fn with_alps<R>(d: &LitestDevice, f: impl FnOnce(&Alps) -> R) -> R {
    let private = d.private.borrow();
    f(private
        .as_ref()
        .and_then(|p| p.downcast_ref::<Alps>())
        .expect("alps private data"))
}

fn touch_down(d: &LitestDevice, slot: u32, _x: f64, _y: f64) -> bool {
    let active = with_alps(d, |alps| {
        alps.active_touches.set(alps.active_touches.get() + 1);
        if alps.active_touches.get() == 1 {
            alps.first.set(slot);
        }
        if alps.active_touches.get() == 2 {
            alps.second.set(slot);
        }
        alps.active_touches.get()
    });

    // This device announces 4 slots but only does two slots. So anything over 2 slots we just
    // drop for events, litest takes care of BTN_TOOL_* for us.
    if active > 2 {
        // Need to send SYN_REPORT to flush litest's BTN_TOOL_* updates
        d.event(EV_SYN, SYN_REPORT, 0);
        return true;
    }

    false
}

fn touch_move(d: &LitestDevice, slot: u32, _x: f64, _y: f64) -> bool {
    with_alps(d, |alps| {
        alps.active_touches.get() > 2 && slot != alps.first.get() && slot != alps.second.get()
    })
}

fn touch_up(d: &LitestDevice, slot: u32) -> bool {
    let (active, first, second) = with_alps(d, |alps| {
        assert!(alps.active_touches.get() >= 1);
        alps.active_touches.set(alps.active_touches.get() - 1);
        (
            alps.active_touches.get(),
            alps.first.get(),
            alps.second.get(),
        )
    });

    // Need to send SYN_REPORT to flush litest's BTN_TOOL_* updates
    if active > 2 && slot != first && slot != second {
        d.event(EV_SYN, SYN_REPORT, 0);
        return true;
    }

    with_alps(d, |alps| {
        if slot == alps.first.get() {
            alps.first.set(u32::MAX);
        }
        if slot == alps.second.get() {
            alps.second.set(u32::MAX);
        }
    });

    false
}

static INTERFACE: Interface = Interface {
    touch_down_events: DOWN,
    touch_move_events: MOVE,
    touch_down: Some(touch_down),
    touch_move: Some(touch_move),
    touch_up: Some(touch_up),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::Alps3fg,
    shortname: "LITEST_ALPS_3FG",
    features: LITEST_TOUCHPAD | LITEST_BUTTON,
    interface: Some(&INTERFACE),
    create: Some(alps_create),
    name: "AlpsPS/2 ALPS GlidePoint",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
