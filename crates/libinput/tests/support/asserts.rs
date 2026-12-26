// Ported from libinput 1.31.3 (MIT):
//   test/litest.c (litest_is_*_event, litest_assert_*, litest_wait_for_event, litest_drain_events)
//   test/litest.h (the litest_assert_* macros)
// See LICENSES/libinput-MIT.txt.
//
// PORT: events are `Box<LibinputEvent>` and the typed views borrow from them; destroying an event is dropping it.
// PORT: the litest_assert_* macros are `assert!` and `assert_eq!`; a failed assertion is a panic with a location.
// PORT: logcapture is in logcapture.rs, the comparison macros in checks.rs.

//! Event assertion helpers.

use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::Timespec;
use std::os::fd::BorrowedFd;

/// `litest_event_type_str`
pub fn litest_event_type_str(type_: LibinputEventType) -> &'static str {
    use LibinputEventType::*;
    match type_ {
        None => panic!("LIBINPUT_EVENT_NONE has no name"),
        DeviceAdded => "ADDED",
        DeviceRemoved => "REMOVED",
        KeyboardKey => "KEY",
        PointerMotion => "MOTION",
        PointerMotionAbsolute => "ABSOLUTE",
        PointerButton => "BUTTON",
        PointerAxis => "AXIS",
        PointerScrollWheel => "SCROLL_WHEEL",
        PointerScrollFinger => "SCROLL_FINGER",
        PointerScrollContinuous => "SCROLL_CONTINUOUS",
        TouchDown => "TOUCH DOWN",
        TouchUp => "TOUCH UP",
        TouchMotion => "TOUCH MOTION",
        TouchCancel => "TOUCH CANCEL",
        TouchFrame => "TOUCH FRAME",
        GestureSwipeBegin => "GESTURE SWIPE BEGIN",
        GestureSwipeUpdate => "GESTURE SWIPE UPDATE",
        GestureSwipeEnd => "GESTURE SWIPE END",
        GesturePinchBegin => "GESTURE PINCH BEGIN",
        GesturePinchUpdate => "GESTURE PINCH UPDATE",
        GesturePinchEnd => "GESTURE PINCH END",
        GestureHoldBegin => "GESTURE HOLD BEGIN",
        GestureHoldEnd => "GESTURE HOLD END",
        TabletToolAxis => "TABLET TOOL AXIS",
        TabletToolProximity => "TABLET TOOL PROX",
        TabletToolTip => "TABLET TOOL TIP",
        TabletToolButton => "TABLET TOOL BUTTON",
        TabletPadButton => "TABLET PAD BUTTON",
        TabletPadRing => "TABLET PAD RING",
        TabletPadStrip => "TABLET PAD STRIP",
        TabletPadKey => "TABLET PAD KEY",
        TabletPadDial => "TABLET PAD DIAL",
        SwitchToggle => "SWITCH TOGGLE",
    }
}

/// `litest_print_event`
pub fn litest_print_event(event: &LibinputEvent, message: &str) {
    let event_str = hypertk_libinput::util_libinput::libinput_event_to_str(event, 0, None);
    eprintln!("litest: {message} {event_str}");
}

/// `litest_assert_event_type`
#[track_caller]
pub fn litest_assert_event_type(event: &LibinputEvent, type_: LibinputEventType) {
    litest_assert_event_type_is_one_of(event, &[type_]);
}

/// `litest_assert_event_type_is_one_of`
#[track_caller]
pub fn litest_assert_event_type_is_one_of(event: &LibinputEvent, types: &[LibinputEventType]) {
    let t = libinput_event_get_type(event);
    if types.contains(&t) {
        return;
    }
    let want: Vec<String> = types
        .iter()
        .map(|t| format!("{} ({})", litest_event_type_str(*t), *t as u32))
        .collect();
    eprintln!(
        "FAILED EVENT TYPE: {}: have {} ({}) but want {}",
        libinput_device_get_name(&libinput_event_get_device(event)),
        litest_event_type_str(t),
        t as u32,
        want.join(" || ")
    );
    litest_print_event(event, "Wrong event is:");
    panic!("wrong event type");
}

/// `litest_assert_event_type_not_one_of`
#[track_caller]
pub fn litest_assert_event_type_not_one_of(event: &LibinputEvent, types: &[LibinputEventType]) {
    let t = libinput_event_get_type(event);
    if !types.contains(&t) {
        return;
    }
    eprintln!(
        "FAILED EVENT TYPE: {}: have {} ({}) but didn't want that",
        libinput_device_get_name(&libinput_event_get_device(event)),
        litest_event_type_str(t),
        t as u32
    );
    litest_print_event(event, "\nWrong event is: ");
    panic!("unwanted event type");
}

/// `litest_is_button_event`
#[track_caller]
pub fn litest_is_button_event(
    event: &LibinputEvent,
    button: u32,
    state: LibinputButtonState,
) -> LibinputEventPointer<'_> {
    litest_assert_event_type(event, LibinputEventType::PointerButton);
    let ptrev = libinput_event_get_pointer_event(event).expect("pointer event");
    assert_eq!(libinput_event_pointer_get_button(ptrev), button);
    assert_eq!(libinput_event_pointer_get_button_state(ptrev), state);
    ptrev
}

/// `litest_is_axis_event`: `source` is `None` for upstream's 0 ("any").
#[track_caller]
pub fn litest_is_axis_event(
    event: &LibinputEvent,
    axis_type: LibinputEventType,
    axis: LibinputPointerAxis,
    source: Option<LibinputPointerAxisSource>,
) -> LibinputEventPointer<'_> {
    assert!(matches!(
        axis_type,
        LibinputEventType::PointerScrollWheel
            | LibinputEventType::PointerScrollFinger
            | LibinputEventType::PointerScrollContinuous
    ));
    litest_assert_event_type_is_one_of(event, &[LibinputEventType::PointerAxis, axis_type]);
    let ptrev = libinput_event_get_pointer_event(event).expect("pointer event");
    assert!(libinput_event_pointer_has_axis(ptrev, axis) != 0);

    if let Some(source) = source {
        assert_eq!(litest_event_pointer_get_axis_source(ptrev), source);
    }

    ptrev
}

/// `litest_is_high_res_axis_event`
#[track_caller]
pub fn litest_is_high_res_axis_event(event: &LibinputEvent) -> bool {
    litest_assert_event_type_is_one_of(
        event,
        &[
            LibinputEventType::PointerAxis,
            LibinputEventType::PointerScrollWheel,
            LibinputEventType::PointerScrollFinger,
            LibinputEventType::PointerScrollContinuous,
        ],
    );
    libinput_event_get_type(event) != LibinputEventType::PointerAxis
}

/// `litest_is_motion_event`
#[track_caller]
pub fn litest_is_motion_event(event: &LibinputEvent) -> LibinputEventPointer<'_> {
    litest_assert_event_type(event, LibinputEventType::PointerMotion);
    let ptrev = libinput_event_get_pointer_event(event).expect("pointer event");

    let x = libinput_event_pointer_get_dx(ptrev);
    let y = libinput_event_pointer_get_dy(ptrev);
    let ux = libinput_event_pointer_get_dx_unaccelerated(ptrev);
    let uy = libinput_event_pointer_get_dy_unaccelerated(ptrev);

    // No 0 delta motion events
    assert!(
        x != 0.0 || y != 0.0 || ux != 0.0 || uy != 0.0,
        "motion event without movement"
    );

    ptrev
}

/// `litest_is_touch_event`: `type_` `None` accepts any touch event type.
#[track_caller]
pub fn litest_is_touch_event(
    event: &LibinputEvent,
    type_: Option<LibinputEventType>,
) -> LibinputEventTouch<'_> {
    let t = type_.unwrap_or_else(|| libinput_event_get_type(event));
    assert!(matches!(
        t,
        LibinputEventType::TouchDown
            | LibinputEventType::TouchMotion
            | LibinputEventType::TouchUp
            | LibinputEventType::TouchCancel
            | LibinputEventType::TouchFrame
    ));
    litest_assert_event_type(event, t);
    libinput_event_get_touch_event(event).expect("touch event")
}

/// `litest_is_keyboard_event`
#[track_caller]
pub fn litest_is_keyboard_event(
    event: &LibinputEvent,
    key: u32,
    state: LibinputKeyState,
) -> LibinputEventKeyboard<'_> {
    litest_assert_event_type(event, LibinputEventType::KeyboardKey);
    let kevent = libinput_event_get_keyboard_event(event).expect("keyboard event");
    assert_eq!(libinput_event_keyboard_get_key(kevent), key);
    assert_eq!(libinput_event_keyboard_get_key_state(kevent), state);
    kevent
}

/// `litest_is_gesture_event`: `nfingers` -1 accepts any finger count.
#[track_caller]
pub fn litest_is_gesture_event(
    event: &LibinputEvent,
    type_: LibinputEventType,
    nfingers: i32,
) -> LibinputEventGesture<'_> {
    litest_assert_event_type(event, type_);
    let gevent = libinput_event_get_gesture_event(event).expect("gesture event");
    if nfingers != -1 {
        assert_eq!(libinput_event_gesture_get_finger_count(gevent), nfingers);
    }
    gevent
}

/// `litest_assert_gesture_event`
#[track_caller]
pub fn litest_assert_gesture_event(li: &Libinput, type_: LibinputEventType, nfingers: i32) {
    eprintln!(
        "litest: asserting gesture event {} {nfingers}fg",
        litest_event_type_str(type_)
    );
    litest_wait_for_event(li);

    let event = libinput_get_event(li).expect("event");
    litest_is_gesture_event(&event, type_, nfingers);
}

/// `litest_is_switch_event`
#[track_caller]
pub fn litest_is_switch_event(
    event: &LibinputEvent,
    sw: LibinputSwitch,
    state: LibinputSwitchState,
) -> LibinputEventSwitch<'_> {
    litest_assert_event_type(event, LibinputEventType::SwitchToggle);
    let swev = libinput_event_get_switch_event(event).expect("switch event");
    assert_eq!(libinput_event_switch_get_switch(swev), sw);
    assert_eq!(libinput_event_switch_get_switch_state(swev), state);
    swev
}

/// `litest_event_pointer_get_value`
pub fn litest_event_pointer_get_value(
    ptrev: LibinputEventPointer<'_>,
    axis: LibinputPointerAxis,
) -> f64 {
    match libinput_event_get_type(ptrev.base) {
        LibinputEventType::PointerAxis => libinput_event_pointer_get_axis_value(ptrev, axis),
        LibinputEventType::PointerScrollWheel => {
            libinput_event_pointer_get_scroll_value_v120(ptrev, axis)
        }
        LibinputEventType::PointerScrollFinger | LibinputEventType::PointerScrollContinuous => {
            libinput_event_pointer_get_scroll_value(ptrev, axis)
        }
        t => panic!("not an axis event: {t:?}"),
    }
}

/// `litest_event_pointer_get_axis_source`
pub fn litest_event_pointer_get_axis_source(
    ptrev: LibinputEventPointer<'_>,
) -> LibinputPointerAxisSource {
    match libinput_event_get_type(ptrev.base) {
        LibinputEventType::PointerAxis => {
            libinput_event_pointer_get_axis_source(ptrev).expect("axis source")
        }
        LibinputEventType::PointerScrollWheel => LibinputPointerAxisSource::Wheel,
        LibinputEventType::PointerScrollFinger => LibinputPointerAxisSource::Finger,
        LibinputEventType::PointerScrollContinuous => LibinputPointerAxisSource::Continuous,
        t => panic!("not an axis event: {t:?}"),
    }
}

fn libinput_fd(li: &Libinput) -> BorrowedFd<'_> {
    // SAFETY: the fd belongs to the context and stays open while `li` is borrowed.
    unsafe { BorrowedFd::borrow_raw(libinput_get_fd(li)) }
}

/// `litest_wait_for_event_of_type`: an empty `types` waits for any event; other events are discarded.
#[track_caller]
pub fn litest_wait_for_event_of_type(li: &Libinput, types: &[LibinputEventType]) {
    const TIMEOUT_MS: i64 = 2000;
    loop {
        let mut type_;
        loop {
            type_ = libinput_next_event_type(li);
            if type_ != LibinputEventType::None {
                break;
            }
            let fd = libinput_fd(li);
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: TIMEOUT_MS / 1000,
                tv_nsec: (TIMEOUT_MS % 1000) * 1_000_000,
            };
            let rc = poll(&mut fds, Some(&timeout)).expect("poll");
            assert!(
                rc > 0,
                "Waited >{TIMEOUT_MS}ms for events, but no events are pending"
            );
            super::litest::litest_dispatch(li);
        }

        // no event mask means wait for any event
        if types.is_empty() || types.contains(&type_) {
            return;
        }

        let event = libinput_get_event(li);
        drop(event);
    }
}

/// `litest_wait_for_event`
#[track_caller]
pub fn litest_wait_for_event(li: &Libinput) {
    litest_wait_for_event_of_type(li, &[]);
}

/// `litest_drain_events`
#[track_caller]
pub fn litest_drain_events(li: &Libinput) {
    loop {
        libinput_dispatch(li);
        let Some(event) = libinput_get_event(li) else {
            break;
        };
        drop(event);
    }
}

/// `litest_drain_events_of_type`
#[track_caller]
pub fn litest_drain_events_of_type(li: &Libinput, types: &[LibinputEventType]) {
    libinput_dispatch(li);
    let mut type_ = libinput_next_event_type(li);
    while type_ != LibinputEventType::None {
        type_ = libinput_next_event_type(li);
        if !types.contains(&type_) {
            return;
        }
        let event = libinput_get_event(li);
        drop(event);
        libinput_dispatch(li);
    }
}

/// `litest_assert_empty_queue`
#[track_caller]
pub fn litest_assert_empty_queue(li: &Libinput) {
    let mut empty = true;
    libinput_dispatch(li);
    while let Some(event) = libinput_get_event(li) {
        empty = false;
        eprintln!("Unexpected event: {:?}", libinput_event_get_type(&event));
        drop(event);
        libinput_dispatch(li);
    }
    assert!(empty, "the event queue is not empty");
}

/// `litest_assert_key_event`
#[track_caller]
pub fn litest_assert_key_event(li: &Libinput, key: u32, state: LibinputKeyState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_keyboard_event(&event, key, state);
}

/// `litest_assert_button_event`
#[track_caller]
pub fn litest_assert_button_event(li: &Libinput, button: u32, state: LibinputButtonState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_button_event(&event, button, state);
}

/// `litest_assert_switch_event`
#[track_caller]
pub fn litest_assert_switch_event(li: &Libinput, sw: LibinputSwitch, state: LibinputSwitchState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_switch_event(&event, sw, state);
}

/// `litest_assert_scroll`
#[track_caller]
pub fn litest_assert_scroll(
    li: &Libinput,
    axis_type: LibinputEventType,
    axis: LibinputPointerAxis,
    minimum_movement: i32,
) {
    assert!(matches!(
        axis_type,
        LibinputEventType::PointerScrollWheel
            | LibinputEventType::PointerScrollFinger
            | LibinputEventType::PointerScrollContinuous
    ));

    let mut last_hi_res_event_found = false;
    let mut last_low_res_event_found = false;
    let mut nevents = 0;
    let mut event = libinput_get_event(li);
    assert!(event.is_some(), "no scroll events");

    while let Some(ev) = event {
        let mut min = minimum_movement;

        let ptrev = litest_is_axis_event(&ev, axis_type, axis, None);
        nevents += 1;

        // Due to how the hysteresis works on touchpad events, the first event is reduced by the
        // hysteresis margin that can cause the first event go under the minimum we expect for all
        // other events
        if nevents == 1 {
            min = minimum_movement / 2;
        }

        let value = litest_event_pointer_get_value(ptrev, axis) as i32;
        if litest_is_high_res_axis_event(&ev) {
            assert!(!last_hi_res_event_found);

            if axis_type == LibinputEventType::PointerScrollWheel {
                min *= 120;
            }

            if value == 0 {
                last_hi_res_event_found = true;
            }
        } else {
            assert!(!last_low_res_event_found);

            if value == 0 {
                last_low_res_event_found = true;
            }
        }

        if value != 0 {
            if minimum_movement > 0 {
                assert!(value >= min, "{value} < {min}");
            } else {
                assert!(value <= min, "{value} > {min}");
            }
        }

        drop(ev);
        event = libinput_get_event(li);
    }

    assert!(last_low_res_event_found);
    assert!(last_hi_res_event_found);
}

/// `litest_assert_axis_end_sequence`
#[track_caller]
pub fn litest_assert_axis_end_sequence(
    li: &Libinput,
    axis_type: LibinputEventType,
    axis: LibinputPointerAxis,
    source: LibinputPointerAxisSource,
) {
    assert!(matches!(
        axis_type,
        LibinputEventType::PointerScrollWheel
            | LibinputEventType::PointerScrollFinger
            | LibinputEventType::PointerScrollContinuous
    ));

    let mut last_hi_res_event_found = false;
    let mut last_low_res_event_found = false;

    // both high and low scroll end events must be sent
    for _ in 0..2 {
        let event = libinput_get_event(li).expect("axis end event");
        let ptrev = litest_is_axis_event(&event, axis_type, axis, Some(source));
        let val = litest_event_pointer_get_value(ptrev, axis);
        assert!(val == 0.0);

        if litest_is_high_res_axis_event(&event) {
            assert!(!last_hi_res_event_found);
            last_hi_res_event_found = true;
        } else {
            assert!(!last_low_res_event_found);
            last_low_res_event_found = true;
        }
    }

    assert!(last_low_res_event_found);
    assert!(last_hi_res_event_found);
}

/// `litest_assert_only_typed_events`
#[track_caller]
pub fn litest_assert_only_typed_events(li: &Libinput, type_: LibinputEventType) {
    assert_ne!(type_, LibinputEventType::None);

    libinput_dispatch(li);
    let mut event = libinput_get_event(li);
    assert!(event.is_some(), "no events");

    while let Some(ev) = event {
        litest_assert_event_type(&ev, type_);
        drop(ev);
        libinput_dispatch(li);
        event = libinput_get_event(li);
    }
}

/// `litest_assert_only_axis_events`
#[track_caller]
pub fn litest_assert_only_axis_events(li: &Libinput, axis_type: LibinputEventType) {
    assert!(matches!(
        axis_type,
        LibinputEventType::PointerScrollWheel
            | LibinputEventType::PointerScrollFinger
            | LibinputEventType::PointerScrollContinuous
    ));

    libinput_dispatch(li);
    let mut event = libinput_get_event(li);
    assert!(event.is_some(), "no events");

    while let Some(ev) = event {
        litest_assert_event_type_is_one_of(&ev, &[LibinputEventType::PointerAxis, axis_type]);
        drop(ev);
        libinput_dispatch(li);
        event = libinput_get_event(li);
    }
}

/// `litest_assert_no_typed_events`
#[track_caller]
pub fn litest_assert_no_typed_events(li: &Libinput, type_: LibinputEventType) {
    assert_ne!(type_, LibinputEventType::None);

    libinput_dispatch(li);
    let mut event = libinput_get_event(li);

    while let Some(ev) = event {
        assert_ne!(libinput_event_get_type(&ev), type_);
        drop(ev);
        libinput_dispatch(li);
        event = libinput_get_event(li);
    }
}

/// `litest_assert_touch_down_frame`
#[track_caller]
pub fn litest_assert_touch_down_frame(li: &Libinput) {
    let down = libinput_get_event(li).expect("event");
    litest_is_touch_event(&down, Some(LibinputEventType::TouchDown));
    let frame = libinput_get_event(li).expect("event");
    litest_is_touch_event(&frame, Some(LibinputEventType::TouchFrame));
}

/// `litest_assert_touch_up_frame`
#[track_caller]
pub fn litest_assert_touch_up_frame(li: &Libinput) {
    let up = libinput_get_event(li).expect("event");
    litest_is_touch_event(&up, Some(LibinputEventType::TouchUp));
    let frame = libinput_get_event(li).expect("event");
    litest_is_touch_event(&frame, Some(LibinputEventType::TouchFrame));
}

/// `litest_assert_touch_cancel`
#[track_caller]
pub fn litest_assert_touch_cancel(li: &Libinput) {
    let cancel = libinput_get_event(li).expect("event");
    litest_is_touch_event(&cancel, Some(LibinputEventType::TouchCancel));
    let frame = libinput_get_event(li).expect("event");
    litest_is_touch_event(&frame, Some(LibinputEventType::TouchFrame));
}

/// `litest_assert_touch_sequence`
#[track_caller]
pub fn litest_assert_touch_sequence(li: &Libinput) {
    let event = libinput_get_event(li).expect("event");
    let tev = litest_is_touch_event(&event, Some(LibinputEventType::TouchDown));
    let slot = libinput_event_touch_get_slot(tev);
    drop(event);

    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchFrame));
    drop(event);

    let mut event = libinput_get_event(li).expect("event");
    loop {
        let tev = litest_is_touch_event(&event, Some(LibinputEventType::TouchMotion));
        assert_eq!(slot, libinput_event_touch_get_slot(tev));
        drop(event);

        let frame = libinput_get_event(li).expect("event");
        litest_is_touch_event(&frame, Some(LibinputEventType::TouchFrame));
        drop(frame);

        event = libinput_get_event(li).expect("event");
        if libinput_event_get_type(&event) == LibinputEventType::TouchUp {
            break;
        }
    }

    let tev = litest_is_touch_event(&event, Some(LibinputEventType::TouchUp));
    assert_eq!(slot, libinput_event_touch_get_slot(tev));
    drop(event);
    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchFrame));
}

/// `litest_assert_touch_motion_frame`
#[track_caller]
pub fn litest_assert_touch_motion_frame(li: &Libinput) {
    // expect at least one, but maybe more
    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchMotion));
    drop(event);

    let event = libinput_get_event(li).expect("event");
    litest_is_touch_event(&event, Some(LibinputEventType::TouchFrame));
    drop(event);

    let mut event = libinput_get_event(li);
    while let Some(ev) = event {
        litest_is_touch_event(&ev, Some(LibinputEventType::TouchMotion));
        drop(ev);

        let frame = libinput_get_event(li).expect("event");
        litest_is_touch_event(&frame, Some(LibinputEventType::TouchFrame));
        drop(frame);

        event = libinput_get_event(li);
    }
}

// ---------------------------------------------------------------------- tablets and pads

/// `litest_is_tablet_event`
#[track_caller]
pub fn litest_is_tablet_event(
    event: &LibinputEvent,
    type_: LibinputEventType,
) -> LibinputEventTabletTool<'_> {
    litest_assert_event_type(event, type_);
    libinput_event_get_tablet_tool_event(event).expect("tablet tool event")
}

/// `litest_is_proximity_event`
#[track_caller]
pub fn litest_is_proximity_event(
    event: &LibinputEvent,
    state: LibinputTabletToolProximityState,
) -> LibinputEventTabletTool<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletToolProximity);
    let tev = libinput_event_get_tablet_tool_event(event).expect("tablet tool event");
    assert_eq!(libinput_event_tablet_tool_get_proximity_state(tev), state);
    tev
}

/// `_litest_assert_tablet_button_event`
#[track_caller]
pub fn litest_assert_tablet_button_event(li: &Libinput, button: u32, state: LibinputButtonState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_assert_event_type(&event, LibinputEventType::TabletToolButton);
    let tev = libinput_event_get_tablet_tool_event(&event).expect("tablet tool event");
    assert_eq!(libinput_event_tablet_tool_get_button(tev), button);
    assert_eq!(libinput_event_tablet_tool_get_button_state(tev), state);
}

/// `_litest_assert_tablet_axis_event`
#[track_caller]
pub fn litest_assert_tablet_axis_event(li: &Libinput) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
}

/// `_litest_assert_tablet_proximity_event`
#[track_caller]
pub fn litest_assert_tablet_proximity_event(
    li: &Libinput,
    state: LibinputTabletToolProximityState,
) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_proximity_event(&event, state);
}

/// `_litest_assert_tablet_tip_event`
#[track_caller]
pub fn litest_assert_tablet_tip_event(li: &Libinput, state: LibinputTabletToolTipState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_assert_event_type(&event, LibinputEventType::TabletToolTip);
    let tev = libinput_event_get_tablet_tool_event(&event).expect("tablet tool event");
    assert_eq!(libinput_event_tablet_tool_get_tip_state(tev), state);
}

/// `litest_is_pad_button_event`
#[track_caller]
pub fn litest_is_pad_button_event(
    event: &LibinputEvent,
    button: u32,
    state: LibinputButtonState,
) -> LibinputEventTabletPad<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletPadButton);
    let p = libinput_event_get_tablet_pad_event(event).expect("tablet pad event");
    assert_eq!(libinput_event_tablet_pad_get_button_number(p), button);
    assert_eq!(libinput_event_tablet_pad_get_button_state(p), state);
    p
}

/// `litest_is_pad_dial_event`
#[track_caller]
pub fn litest_is_pad_dial_event(event: &LibinputEvent, number: u32) -> LibinputEventTabletPad<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletPadDial);
    let p = libinput_event_get_tablet_pad_event(event).expect("tablet pad event");
    assert_eq!(libinput_event_tablet_pad_get_dial_number(p), number);
    p
}

/// `litest_is_pad_ring_event`
#[track_caller]
pub fn litest_is_pad_ring_event(
    event: &LibinputEvent,
    number: u32,
    source: LibinputTabletPadRingAxisSource,
) -> LibinputEventTabletPad<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletPadRing);
    let p = libinput_event_get_tablet_pad_event(event).expect("tablet pad event");
    assert_eq!(libinput_event_tablet_pad_get_ring_number(p), number);
    assert_eq!(libinput_event_tablet_pad_get_ring_source(p), source);
    p
}

/// `litest_is_pad_strip_event`
#[track_caller]
pub fn litest_is_pad_strip_event(
    event: &LibinputEvent,
    number: u32,
    source: LibinputTabletPadStripAxisSource,
) -> LibinputEventTabletPad<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletPadStrip);
    let p = libinput_event_get_tablet_pad_event(event).expect("tablet pad event");
    assert_eq!(libinput_event_tablet_pad_get_strip_number(p), number);
    assert_eq!(libinput_event_tablet_pad_get_strip_source(p), source);
    p
}

/// `litest_is_pad_key_event`
#[track_caller]
pub fn litest_is_pad_key_event(
    event: &LibinputEvent,
    key: u32,
    state: LibinputKeyState,
) -> LibinputEventTabletPad<'_> {
    litest_assert_event_type(event, LibinputEventType::TabletPadKey);
    let p = libinput_event_get_tablet_pad_event(event).expect("tablet pad event");
    assert_eq!(libinput_event_tablet_pad_get_key(p), key);
    assert_eq!(libinput_event_tablet_pad_get_key_state(p), state);
    p
}

/// `_litest_assert_pad_button_event`
#[track_caller]
pub fn litest_assert_pad_button_event(li: &Libinput, button: u32, state: LibinputButtonState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_pad_button_event(&event, button, state);
}

/// `_litest_assert_pad_key_event`
#[track_caller]
pub fn litest_assert_pad_key_event(li: &Libinput, key: u32, state: LibinputKeyState) {
    litest_wait_for_event(li);
    let event = libinput_get_event(li).expect("event");
    litest_is_pad_key_event(&event, key, state);
}
