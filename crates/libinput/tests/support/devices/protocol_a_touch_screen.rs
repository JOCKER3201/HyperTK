// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-protocol-a-touch-screen.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: generated from the C definition by a conversion script; the data is the upstream data.
// PORT: protocol A devices need mtdev in libinput (not ported): the device and its hooks are ported,
// PORT: tests using it are ignored until mtdev support exists.

#![allow(unused_imports)]

use super::super::device_def::*;
use super::super::litest::LitestDevice;
use hypertk_evdev::*;
use std::cell::{Cell, RefCell};

static INPUT_ID: InputId = InputId {
    bustype: 0x18,
    vendor: 0xeef,
    product: 0x20,
    version: 0,
};

static EVENTS: &[(u16, u16)] = &[(EV_KEY, BTN_TOUCH), (INPUT_PROP_MAX, INPUT_PROP_DIRECT)];

static ABSINFO: &[AbsDef] = &[
    AbsDef {
        code: ABS_X,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_Y,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_X,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_POSITION_Y,
        minimum: 0,
        maximum: 32767,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
    AbsDef {
        code: ABS_MT_PRESSURE,
        minimum: 0,
        maximum: 1,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    },
];

const PROTOCOL_A_MAX_SLOTS: usize = 10;

#[derive(Clone, Copy, Default)]
struct ProtocolASlot {
    active: bool,
    x: i32,
    y: i32,
    tracking_id: i32,
}

type ProtocolASlots = RefCell<[ProtocolASlot; PROTOCOL_A_MAX_SLOTS]>;

thread_local! {
    static TRACKING_ID: Cell<i32> = const { Cell::new(0) };
}

fn protocol_a_create(d: &LitestDevice) -> bool {
    *d.private.borrow_mut() = Some(Box::new(ProtocolASlots::new(
        [ProtocolASlot::default(); PROTOCOL_A_MAX_SLOTS],
    )));
    true // we want litest to create our device
}

fn with_slots<R>(
    d: &LitestDevice,
    f: impl FnOnce(&mut [ProtocolASlot; PROTOCOL_A_MAX_SLOTS]) -> R,
) -> R {
    let private = d.private.borrow();
    let slots = private
        .as_ref()
        .and_then(|p| p.downcast_ref::<ProtocolASlots>())
        .expect("protocol A private data");
    f(&mut slots.borrow_mut())
}

/// Sends the active slots as a protocol A frame; returns whether any slot was active.
fn send_active_slots(d: &LitestDevice, slots: &[ProtocolASlot], broken_first_y: bool) -> bool {
    let mut first = true;
    for s in slots.iter().filter(|s| s.active) {
        if first {
            d.event(EV_ABS, ABS_X, s.x);
            // upstream sends ABS_X twice in the move and up frames, a typo that is part of the data
            d.event(EV_ABS, if broken_first_y { ABS_X } else { ABS_Y }, s.y);
            first = false;
        }

        d.event(EV_ABS, ABS_MT_TRACKING_ID, s.tracking_id);
        d.event(EV_ABS, ABS_MT_POSITION_X, s.x);
        d.event(EV_ABS, ABS_MT_POSITION_Y, s.y);
        d.event(EV_SYN, SYN_MT_REPORT, 0);
    }
    !first
}

fn protocol_a_down(d: &LitestDevice, slot: u32, x: f64, y: f64) -> bool {
    assert!(slot as usize <= PROTOCOL_A_MAX_SLOTS);

    let x = d.scale(ABS_X, x);
    let y = d.scale(ABS_Y, y);

    let any = with_slots(d, |slots| {
        let s = &mut slots[slot as usize];
        assert!(!s.active);
        s.active = true;
        s.x = x;
        s.y = y;
        s.tracking_id = TRACKING_ID.with(|t| {
            t.set(t.get() + 1);
            t.get()
        });
        let snapshot = *slots;
        send_active_slots(d, &snapshot, false)
    });

    if any {
        d.event(EV_KEY, BTN_TOUCH, 1);
        d.event(EV_SYN, SYN_REPORT, 0);
    }

    true // we handled the event
}

fn protocol_a_move(d: &LitestDevice, slot: u32, x: f64, y: f64) -> bool {
    assert!(slot as usize <= PROTOCOL_A_MAX_SLOTS);

    let x = d.scale(ABS_X, x);
    let y = d.scale(ABS_Y, y);

    let any = with_slots(d, |slots| {
        let s = &mut slots[slot as usize];
        assert!(s.active);
        s.x = x;
        s.y = y;
        let snapshot = *slots;
        send_active_slots(d, &snapshot, true)
    });

    if any {
        d.event(EV_SYN, SYN_REPORT, 0);
    }

    true // we handled the event
}

fn protocol_a_up(d: &LitestDevice, slot: u32) -> bool {
    assert!(slot as usize <= PROTOCOL_A_MAX_SLOTS);

    let any = with_slots(d, |slots| {
        let s = &mut slots[slot as usize];
        assert!(s.active);
        s.active = false;
        d.event(EV_ABS, ABS_MT_TRACKING_ID, s.tracking_id);
        d.event(EV_SYN, SYN_MT_REPORT, 0);
        let snapshot = *slots;
        send_active_slots(d, &snapshot, true)
    });

    if !any {
        d.event(EV_KEY, BTN_TOUCH, 0);
    }
    d.event(EV_SYN, SYN_REPORT, 0);

    true // we handled the event
}

static INTERFACE: Interface = Interface {
    touch_down: Some(protocol_a_down),
    touch_move: Some(protocol_a_move),
    touch_up: Some(protocol_a_up),
    ..Interface::NONE
};

pub static DEFINITION: DeviceDef = DeviceDef {
    type_: DeviceType::ProtocolAScreen,
    shortname: "LITEST_PROTOCOL_A_SCREEN",
    features: LITEST_PROTOCOL_A | LITEST_TOUCH,
    interface: Some(&INTERFACE),
    create: Some(protocol_a_create),
    name: "Protocol A touch screen",
    id: INPUT_ID,
    events: EVENTS,
    absinfo: ABSINFO,
    quirk_file: None,
    udev_properties: &[],
    events_fn: None,
};
