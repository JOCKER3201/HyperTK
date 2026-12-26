// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-xen-virtual-pointer.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;

static INPUT_ID: InputId = InputId {
    bustype: 0x01,
    vendor: 0x5853,
    product: 0xfffe,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_RIGHT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_SIDE),
    (EV_KEY, BTN_EXTRA),
    (EV_KEY, BTN_FORWARD),
    (EV_KEY, BTN_BACK),
    (EV_KEY, BTN_TASK),
    (EV_REL, REL_WHEEL),
];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 800,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 800,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

fn touch_down(d: &LitestDevice, slot: u32, x: f64, y: f64) -> bool {
    assert_eq!(slot, 0);

    d.event(EV_ABS, ABS_X, d.scale(ABS_X, x));
    d.event(EV_ABS, ABS_Y, d.scale(ABS_Y, y));
    d.event(EV_SYN, SYN_REPORT, 0);

    true // we handled the event
}

fn touch_move(d: &LitestDevice, slot: u32, x: f64, y: f64) -> bool {
    assert_eq!(slot, 0);

    d.event(EV_ABS, ABS_X, d.scale(ABS_X, x));
    d.event(EV_ABS, ABS_Y, d.scale(ABS_Y, y));
    d.event(EV_SYN, SYN_REPORT, 0);

    true // we handled the event
}

fn touch_up(d: &LitestDevice, slot: u32) -> bool {
    assert_eq!(slot, 0);
    d.event(EV_SYN, SYN_REPORT, 0);

    true // we handled the event
}

static INTERFACE: Interface = Interface {
    touch_down: Some(touch_down),
    touch_move: Some(touch_move),
    touch_up: Some(touch_up),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::XenVirtualPointer,
    shortname: "LITEST_XEN_VIRTUAL_POINTER",
    features: LITEST_WHEEL | LITEST_BUTTON | LITEST_ABSOLUTE,
    interface: Some(&INTERFACE),
    create: None,
    name: "Xen Virtual Pointer",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
