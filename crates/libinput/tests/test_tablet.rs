// Ported from libinput 1.31.3 (MIT):
//   test/test-tablet.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device` is `litest_with_device` and `litest_add_parametrized` is the `_params` variant with
// PORT: the `Parameters` builder; a `LITEST_NOT_APPLICABLE` return is `litest_not_applicable!()`.
// PORT: libwacom is not ported, so the bodies that upstream compiles only with `HAVE_LIBWACOM` run when they do not
// PORT: depend on libwacom's data (each says so where it applies) and are `#[ignore]`d with the reason when they do
// PORT: (tablet_smoothing and the tablet_rotation_left_handed tests that rotate a paired touchpad).

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, LibinputTabletTool};
use hypertk_libinput::libinput_private_config::{
    LibinputConfigHoldState, libinput_device_config_gesture_set_hold_enabled,
};
use hypertk_libinput::util_input_event::{absinfo_normalize_value, absinfo_range};
use hyperwm_utils::memory::Sp;
use std::cell::Cell;
use std::rc::Rc;
use support::*;

fn stylus_or_btn0(dev: &LitestDevice) -> u16 {
    if dev.desc.borrow().has_event_code(EV_KEY, BTN_STYLUS) {
        BTN_STYLUS
    } else if dev.desc.borrow().has_event_code(EV_KEY, BTN_0) {
        BTN_0
    } else {
        panic!("device has neither BTN_STYLUS nor BTN_0")
    }
}

fn axes(distance: f64, pressure: f64) -> [AxisReplacement; 2] {
    [
        AxisReplacement {
            evcode: ABS_DISTANCE,
            value: distance,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value: pressure,
        },
    ]
}

fn set(a: &mut [AxisReplacement; 2], distance: f64, pressure: f64) {
    litest_axis_set_value(a, ABS_DISTANCE, distance);
    litest_axis_set_value(a, ABS_PRESSURE, pressure);
}

fn is_tip(event: &LibinputEvent, state: LibinputTabletToolTipState) {
    let t = litest_is_tablet_event(event, LibinputEventType::TabletToolTip);
    assert_eq!(libinput_event_tablet_tool_get_tip_state(t), state);
}

fn is_button(event: &LibinputEvent, button: u16, state: LibinputButtonState) {
    let t = litest_is_tablet_event(event, LibinputEventType::TabletToolButton);
    assert_eq!(libinput_event_tablet_tool_get_button(t), u32::from(button));
    assert_eq!(libinput_event_tablet_tool_get_button_state(t), state);
}

fn next(li: &hypertk_libinput::libinput_private::Libinput) -> Box<LibinputEvent> {
    libinput_get_event(li).expect("an event is queued")
}

#[test]
fn button_down_up() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        dev.button_click(button, true);
        litest_dispatch(li);
        let event = next(li);
        is_button(&event, button, LibinputButtonState::Pressed);
        drop(event);
        litest_assert_empty_queue(li);

        dev.button_click(button, false);
        litest_dispatch(li);
        let event = next(li);
        is_button(&event, button, LibinputButtonState::Released);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn button_seat_count() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);
        let other = match button {
            BTN_STYLUS => DeviceType::WacomCintiq13hdtPen,
            BTN_0 => DeviceType::DellCanvasTotem,
            _ => unreachable!(),
        };
        let dev2 = {
            let ctx = dev.owned_ctx.borrow();
            litest_add_device(ctx.as_ref().expect("the device owns its context"), other)
        };

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev2.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        dev.button_click(button, true);
        dev2.button_click(button, true);
        litest_dispatch(li);
        for count in [1, 2] {
            let event = next(li);
            is_button(&event, button, LibinputButtonState::Pressed);
            let t = libinput_event_get_tablet_tool_event(&event).unwrap();
            assert_eq!(libinput_event_tablet_tool_get_seat_button_count(t), count);
        }
        litest_assert_empty_queue(li);

        dev2.button_click(button, false);
        dev.button_click(button, false);
        litest_dispatch(li);
        for count in [1, 0] {
            let event = next(li);
            is_button(&event, button, LibinputButtonState::Released);
            let t = libinput_event_get_tablet_tool_event(&event).unwrap();
            assert_eq!(libinput_event_tablet_tool_get_seat_button_count(t), count);
        }
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_down_up() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        drop(event);
        litest_assert_empty_queue(li);

        set(&mut a, 10.0, 0.0);
        dev.tablet_tip_up(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_down_up_eraser() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
            return;
        }
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        let t = libinput_event_get_tablet_tool_event(&event).unwrap();
        assert_eq!(
            libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
            LibinputTabletToolType::Eraser
        );
        drop(event);
        litest_assert_empty_queue(li);

        set(&mut a, 10.0, 0.0);
        dev.tablet_tip_up(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        let t = libinput_event_get_tablet_tool_event(&event).unwrap();
        assert_eq!(
            libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
            LibinputTabletToolType::Eraser
        );
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_down_prox_in() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(0.0, 30.0);

        litest_drain_events(li);
        dev.with_event_frame(|| {
            dev.tablet_proximity_in(10.0, 10.0, Some(&a));
            dev.tablet_tip_down(10.0, 10.0, Some(&a));
        });
        litest_dispatch(li);

        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        drop(event);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_up_prox_out() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(0.0, 30.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        set(&mut a, 30.0, 0.0);
        dev.with_event_frame(|| {
            dev.tablet_tip_up(10.0, 10.0, Some(&a));
            dev.tablet_proximity_out();
        });
        litest_dispatch(li);

        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        drop(event);

        litest_timeout_tablet_proxout(li);
        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_up_btn_change() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(0.0, 30.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        set(&mut a, 30.0, 0.0);
        dev.with_event_frame(|| {
            dev.tablet_tip_up(10.0, 20.0, Some(&a));
            dev.event(EV_KEY, BTN_STYLUS, 1);
        });
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        drop(event);
        let event = next(li);
        is_button(&event, BTN_STYLUS, LibinputButtonState::Pressed);
        drop(event);
        litest_assert_empty_queue(li);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        // same thing with a release at tip-up
        set(&mut a, 30.0, 0.0);
        dev.with_event_frame(|| {
            dev.tablet_tip_up(10.0, 10.0, Some(&a));
            dev.event(EV_KEY, BTN_STYLUS, 0);
        });
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        drop(event);
        let event = next(li);
        is_button(&event, BTN_STYLUS, LibinputButtonState::Released);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_down_btn_change() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        set(&mut a, 0.0, 30.0);
        dev.with_event_frame(|| {
            dev.tablet_tip_down(10.0, 20.0, Some(&a));
            dev.event(EV_KEY, BTN_STYLUS, 1);
        });
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        drop(event);
        litest_dispatch(li);
        let event = next(li);
        is_button(&event, BTN_STYLUS, LibinputButtonState::Pressed);
        drop(event);
        litest_assert_empty_queue(li);

        set(&mut a, 30.0, 0.0);
        dev.tablet_tip_up(10.0, 20.0, Some(&a));
        litest_drain_events(li);

        // same thing with a release at tip-down
        set(&mut a, 0.0, 30.0);
        dev.with_event_frame(|| {
            dev.tablet_tip_down(10.0, 20.0, Some(&a));
            dev.event(EV_KEY, BTN_STYLUS, 0);
        });
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        drop(event);
        litest_dispatch(li);
        let event = next(li);
        is_button(&event, BTN_STYLUS, LibinputButtonState::Released);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_down_motion() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let (last_x, last_y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        drop(event);

        // move x/y on tip down, make sure x/y changed
        set(&mut a, 0.0, 20.0);
        dev.tablet_tip_down(70.0, 70.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Down);
        let t = libinput_event_get_tablet_tool_event(&event).unwrap();
        assert!(libinput_event_tablet_tool_x_has_changed(t));
        assert!(libinput_event_tablet_tool_y_has_changed(t));
        assert!(last_x < libinput_event_tablet_tool_get_x(t));
        assert!(last_y < libinput_event_tablet_tool_get_y(t));
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_up_motion() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(0.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        litest_axis_set_value(&mut a, ABS_PRESSURE, 20.0);
        dev.tablet_tip_down(70.0, 70.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        let (last_x, last_y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        drop(event);

        // move x/y on tip up, make sure x/y changed
        litest_axis_set_value(&mut a, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(40.0, 40.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        let t = libinput_event_get_tablet_tool_event(&event).unwrap();
        assert!(libinput_event_tablet_tool_x_has_changed(t));
        assert!(libinput_event_tablet_tool_y_has_changed(t));
        assert!((last_x - libinput_event_tablet_tool_get_x(t)).abs() > 1e-9);
        assert!((last_y - libinput_event_tablet_tool_get_y(t)).abs() > 1e-9);
        drop(event);
        litest_assert_empty_queue(li);
    });
}

fn tip_up_motion_one_axis_for(axis: u16) {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(0.0, 0.0);
        let (mut start_x, mut start_y) = if axis == ABS_X {
            (15.0, 20.0)
        } else {
            (20.0, 15.0)
        };

        // generate enough events to fill the history and move along the current axis to avoid axis smoothing
        // interference
        dev.tablet_proximity_in(start_x, start_y, Some(&a));
        litest_axis_set_value(&mut a, ABS_PRESSURE, 20.0);
        for _ in 0..5 {
            dev.tablet_tip_down(start_x, start_y, Some(&a));
            if axis == ABS_X {
                start_x += 1.0;
            } else {
                start_y += 1.0;
            }
        }
        litest_drain_events(li);

        dev.tablet_motion(20.0, 20.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let (last_x, last_y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        drop(event);

        // move on one axis on tip up, make sure only that axis changed
        litest_axis_set_value(&mut a, ABS_PRESSURE, 0.0);
        if axis == ABS_X {
            dev.tablet_tip_up(40.0, 20.0, Some(&a));
        } else {
            dev.tablet_tip_up(20.0, 40.0, Some(&a));
        }
        litest_dispatch(li);
        let event = next(li);
        is_tip(&event, LibinputTabletToolTipState::Up);
        let t = libinput_event_get_tablet_tool_event(&event).unwrap();
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        let (xc, yc) = (
            libinput_event_tablet_tool_x_has_changed(t),
            libinput_event_tablet_tool_y_has_changed(t),
        );
        if axis == ABS_X {
            assert!(xc && !yc);
            assert!((last_x - x).abs() > 1e-9);
            assert!((last_y - y).abs() < 1e-9);
        } else {
            assert!(!xc && yc);
            assert!((last_x - x).abs() < 1e-9);
            assert!((last_y - y).abs() > 1e-9);
        }
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_up_motion_one_axis() {
    for axis in [ABS_X, ABS_Y] {
        tip_up_motion_one_axis_for(axis);
    }
}

#[test]
fn tip_state_proximity() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Up
        );
        drop(event);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        set(&mut a, 10.0, 0.0);
        dev.tablet_tip_up(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Up
        );
    });
}

#[test]
fn tip_state_axis() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);
        let tip_of = |li: &hypertk_libinput::libinput_private::Libinput| {
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            libinput_event_tablet_tool_get_tip_state(t)
        };

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        dev.tablet_motion(70.0, 70.0, Some(&a));
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Up);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(40.0, 40.0, Some(&a));
        litest_drain_events(li);
        dev.tablet_motion(30.0, 30.0, Some(&a));
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Down);

        set(&mut a, 10.0, 0.0);
        dev.tablet_tip_up(40.0, 40.0, Some(&a));
        litest_drain_events(li);
        dev.tablet_motion(40.0, 80.0, Some(&a));
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Up);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tip_state_button() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);
        let tip_of = |li: &hypertk_libinput::libinput_private::Libinput| {
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolButton);
            libinput_event_tablet_tool_get_tip_state(t)
        };

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        dev.button_click(button, true);
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Up);

        set(&mut a, 0.0, 30.0);
        dev.tablet_tip_down(40.0, 40.0, Some(&a));
        litest_drain_events(li);
        dev.button_click(button, false);
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Down);

        set(&mut a, 10.0, 0.0);
        dev.tablet_tip_up(40.0, 40.0, Some(&a));
        litest_drain_events(li);
        dev.button_click(button, true);
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Up);
        dev.button_click(button, false);
        assert_eq!(tip_of(li), LibinputTabletToolTipState::Up);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_in_out() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let mut have_tool_update = false;
        let mut have_proximity_out = false;
        let type_ = if dev.which == DeviceType::DellCanvasTotem {
            LibinputTabletToolType::Totem
        } else {
            LibinputTabletToolType::Pen
        };

        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        while let Some(event) = libinput_get_event(li) {
            if libinput_event_get_type(&event) == LibinputEventType::TabletToolProximity {
                assert!(!have_tool_update);
                have_tool_update = true;
                let t = libinput_event_get_tablet_tool_event(&event).unwrap();
                assert_eq!(
                    libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
                    type_
                );
            }
        }
        assert!(have_tool_update);

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        while let Some(event) = libinput_get_event(li) {
            if libinput_event_get_type(&event) == LibinputEventType::TabletToolProximity {
                let t = libinput_event_get_tablet_tool_event(&event).unwrap();
                if libinput_event_tablet_tool_get_proximity_state(t)
                    == LibinputTabletToolProximityState::Out
                {
                    have_proximity_out = true;
                }
            }
        }
        assert!(have_proximity_out);

        // Proximity out must not emit axis events
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_in_button_down() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);

        litest_drain_events(li);
        dev.with_event_frame(|| {
            dev.tablet_proximity_in(10.0, 10.0, Some(&a));
            dev.event(EV_KEY, button, 1);
        });
        litest_dispatch(li);

        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);
        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolTip]);
        litest_assert_tablet_button_event(li, u32::from(button), LibinputButtonState::Pressed);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_button_up() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.button_click(button, true);
        litest_drain_events(li);

        dev.with_event_frame(|| {
            dev.tablet_proximity_out();
            dev.event(EV_KEY, button, 0);
        });
        litest_timeout_tablet_proxout(li);

        litest_assert_tablet_button_event(li, u32::from(button), LibinputButtonState::Released);
        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolTip]);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_clear_buttons() {
    litest_for_each_device(LITEST_TABLET, LITEST_FORCED_PROXOUT, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let (mut x, mut y) = (50.0, 50.0);

        litest_drain_events(li);

        // proximity out events send button releases for any currently pressed stylus buttons
        for button in [BTN_STYLUS, BTN_STYLUS2, BTN_STYLUS3] {
            if !dev.desc.borrow().has_event_code(EV_KEY, button) {
                continue;
            }
            let mut button_released = false;
            let mut have_proximity = false;

            dev.tablet_proximity_in(x, y, Some(&a));
            x += 1.0;
            y += 1.0;
            litest_drain_events(li);

            dev.event(EV_KEY, button, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);

            let mut event = Some(next(li));
            while let Some(ev) = event {
                match libinput_event_get_type(&ev) {
                    LibinputEventType::TabletToolProximity => {
                        have_proximity = true;
                        break;
                    }
                    LibinputEventType::TabletToolButton => {
                        let t = libinput_event_get_tablet_tool_event(&ev).unwrap();
                        if libinput_event_tablet_tool_get_button(t) == u32::from(button)
                            && libinput_event_tablet_tool_get_button_state(t)
                                == LibinputButtonState::Released
                        {
                            button_released = true;
                        }
                    }
                    _ => {}
                }
                drop(ev);
                event = libinput_get_event(li);
            }
            assert!(button_released, "button {button} was not released");
            assert!(have_proximity);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn tip_up_on_delete() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
    let li = &ctx.li;
    let mut a = axes(10.0, 0.0);

    dev.tablet_proximity_in(10.0, 10.0, Some(&a));
    litest_drain_events(li);

    set(&mut a, 0.0, 30.0);
    dev.tablet_tip_down(10.0, 10.0, Some(&a));
    litest_drain_events(li);

    drop(dev);
    litest_dispatch(li);
    let event = next(li);
    is_tip(&event, LibinputTabletToolTipState::Up);
    drop(event);
    litest_destroy_context(ctx);
}

#[test]
fn proximity_out_on_delete() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
    let li = &ctx.li;
    let a = axes(10.0, 0.0);

    dev.tablet_proximity_in(10.0, 10.0, Some(&a));
    litest_drain_events(li);

    drop(dev);
    litest_dispatch(li);
    litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
    litest_destroy_context(ctx);
}

#[test]
fn proximity_has_axes() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_X,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_Y,
                value: 10.0,
            },
        ];

        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(t);
        assert!(libinput_event_tablet_tool_x_has_changed(t));
        assert!(libinput_event_tablet_tool_y_has_changed(t));
        assert!(libinput_event_tablet_tool_get_x(t) != 0.0);
        assert!(libinput_event_tablet_tool_get_y(t) != 0.0);
        if libinput_tablet_tool_has_distance(&tool) != 0 {
            assert!(libinput_event_tablet_tool_distance_has_changed(t));
            assert!(libinput_event_tablet_tool_get_distance(t) != 0.0);
        }
        if libinput_tablet_tool_has_tilt(&tool) != 0 {
            assert!(libinput_event_tablet_tool_tilt_x_has_changed(t));
            assert!(libinput_event_tablet_tool_tilt_y_has_changed(t));
            assert!(libinput_event_tablet_tool_get_tilt_x(t) != 0.0);
            assert!(libinput_event_tablet_tool_get_tilt_y(t) != 0.0);
        }
        drop(event);
        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolTip]);
        litest_assert_empty_queue(li);

        litest_axis_set_value(&mut a, ABS_DISTANCE, 20.0);
        litest_axis_set_value(&mut a, ABS_TILT_X, 15.0);
        litest_axis_set_value(&mut a, ABS_TILT_Y, 25.0);

        // work around axis smoothing
        dev.tablet_motion(20.0, 30.0, Some(&a));
        dev.tablet_motion(20.0, 29.0, Some(&a));
        dev.tablet_motion(20.0, 31.0, Some(&a));
        litest_drain_events(li);

        dev.tablet_motion(20.0, 30.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let (last_x, last_y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        let mut last_distance = 0.0;
        let (mut last_tx, mut last_ty) = (0.0, 0.0);
        if libinput_tablet_tool_has_distance(&tool) != 0 {
            last_distance = libinput_event_tablet_tool_get_distance(t);
        }
        if libinput_tablet_tool_has_tilt(&tool) != 0 {
            last_tx = libinput_event_tablet_tool_get_tilt_x(t);
            last_ty = libinput_event_tablet_tool_get_tilt_y(t);
        }
        drop(event);

        // Make sure that the axes are still present on proximity out
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolTip]);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(t);
        assert!(!libinput_event_tablet_tool_x_has_changed(t));
        assert!(!libinput_event_tablet_tool_y_has_changed(t));
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        assert!(x >= last_x - 1.0 && x <= last_x + 1.0);
        assert!(y >= last_y - 1.0 && y <= last_y + 1.0);
        if libinput_tablet_tool_has_distance(&tool) != 0 {
            assert!(!libinput_event_tablet_tool_distance_has_changed(t));
            assert_eq!(libinput_event_tablet_tool_get_distance(t), last_distance);
        }
        if libinput_tablet_tool_has_tilt(&tool) != 0 {
            assert!(!libinput_event_tablet_tool_tilt_x_has_changed(t));
            assert!(!libinput_event_tablet_tool_tilt_y_has_changed(t));
            assert_eq!(libinput_event_tablet_tool_get_tilt_x(t), last_tx);
            assert_eq!(libinput_event_tablet_tool_get_tilt_y(t), last_ty);
        }
        drop(event);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_slow_event() {
    litest_for_each_device(LITEST_TABLET | LITEST_DISTANCE, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = [AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 90.0,
        }];

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_motion(12.0, 12.0, Some(&a));
        litest_drain_events(li);

        litest_timeout_tablet_proxout(li);
        // The forced prox out
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_empty_queue(li);

        dev.tablet_proximity_out();
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_not_during_contact() {
    litest_for_each_device(LITEST_TABLET | LITEST_DISTANCE, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(0.0, 10.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_tip_down(10.0, 10.0, Some(&a));
        dev.tablet_motion(12.0, 12.0, Some(&a));
        litest_drain_events(li);

        litest_timeout_tablet_proxout(li);
        // No forced proxout yet
        litest_assert_empty_queue(li);

        litest_axis_set_value(&mut a, ABS_PRESSURE, 0.0);
        dev.tablet_motion(14.0, 14.0, Some(&a));
        dev.tablet_tip_up(14.0, 14.0, Some(&a));
        litest_drain_events(li);

        litest_timeout_tablet_proxout(li);
        // The forced prox out
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

        dev.tablet_proximity_out();
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_not_during_buttonpress() {
    litest_for_each_device(LITEST_TABLET | LITEST_DISTANCE, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_motion(12.0, 12.0, Some(&a));
        litest_drain_events(li);

        dev.event(EV_KEY, BTN_STYLUS, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolButton);

        litest_timeout_tablet_proxout(li);
        // No forced proxout yet
        litest_assert_empty_queue(li);

        dev.event(EV_KEY, BTN_STYLUS, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolButton);

        litest_timeout_tablet_proxout(li);
        // The forced prox out
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

        dev.tablet_proximity_out();
        litest_assert_empty_queue(li);
    });
}

#[test]
fn proximity_out_disables_forced() {
    litest_for_each_device(LITEST_TABLET, LITEST_FORCED_PROXOUT | LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        // A correct proximity out sequence from the device should disable the forced proximity out
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_proximity_out();
        litest_drain_events(li);

        // expect no timeout-based prox out
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);

        dev.tablet_proximity_out();
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_dispatch(li);
    });
}

#[test]
fn proximity_out_disables_forced_after_forced() {
    litest_for_each_device(LITEST_TABLET, LITEST_FORCED_PROXOUT | LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        // A correct proximity out sequence from the device should disable the forced proximity out, even when
        // we had a forced prox-out
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        // timeout-based forced prox out
        litest_timeout_tablet_proxout(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_empty_queue(li);

        // now send the real prox out (we're already in proximity out) and that should disable the proxout quirk
        dev.tablet_proximity_out();
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // same again, but this time we expect no timeout-based prox out
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);

        dev.tablet_proximity_out();
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_dispatch(li);
    });
}

#[test]
fn proximity_forced_in_with_eraser_swap() {
    litest_for_each_device(LITEST_TABLET, LITEST_FORCED_PROXOUT | LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        // Test doesn't work with a double-tool device
        if dev.which == DeviceType::ElanTablet
            || !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER)
        {
            return;
        }

        // https://gitlab.freedesktop.org/libinput/libinput/-/issues/1171: Device sends correct proximity for
        // pen and eraser so both prox timer and double-tool are unregistered. Then it sends a single ABS_X
        // event before an eraser proximity in - ensure that our forced proximity out is immediately removed.
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        dev.tablet_proximity_out();
        litest_drain_events(li);
        litest_timeout_tablet_proxout(li);

        // correct eraser prox out disables forced tool plugin
        dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
        dev.tablet_proximity_in(12.0, 12.0, Some(&a));
        dev.tablet_proximity_out();
        litest_drain_events(li);
        litest_timeout_tablet_proxout(li);
        litest_dispatch(li);

        // Expecting ABS_X to trigger a proximity event
        {
            let info = *dev.desc.borrow().get_abs_info(ABS_X).expect("ABS_X");
            let x = (info.maximum - info.minimum) / 3 + info.minimum;
            dev.event(EV_ABS, ABS_X, x);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            let pen_in = next(li);
            let t = litest_is_proximity_event(&pen_in, LibinputTabletToolProximityState::In);
            assert_eq!(
                libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
                LibinputTabletToolType::Pen
            );
        }

        // Expecting eraser prox in to trigger prox out for pen and prox in for eraser
        {
            dev.tablet_proximity_in(15.0, 15.0, Some(&a));
            litest_dispatch(li);
            let pen_out = next(li);
            let t = litest_is_proximity_event(&pen_out, LibinputTabletToolProximityState::Out);
            assert_eq!(
                libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
                LibinputTabletToolType::Pen
            );
            let eraser_in = next(li);
            let t = litest_is_proximity_event(&eraser_in, LibinputTabletToolProximityState::In);
            assert_eq!(
                libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
                LibinputTabletToolType::Eraser
            );
        }
        litest_assert_empty_queue(li);
    });
}

#[test]
fn motion() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        litest_drain_events(li);
        dev.tablet_proximity_in(5.0, 100.0, Some(&a));
        litest_dispatch(li);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert!(libinput_event_tablet_tool_x_has_changed(t));
        assert!(libinput_event_tablet_tool_y_has_changed(t));
        let mut last_x = libinput_event_tablet_tool_get_x(t);
        let mut last_y = libinput_event_tablet_tool_get_y(t);
        assert!(last_x < last_y);
        drop(event);

        let (mut test_x, mut test_y) = (10, 90);
        while test_x <= 100 {
            dev.tablet_motion(f64::from(test_x), f64::from(test_y), Some(&a));
            litest_dispatch(li);
            while let Some(event) = libinput_get_event(li) {
                if libinput_event_get_type(&event) == LibinputEventType::TabletToolAxis {
                    let t = libinput_event_get_tablet_tool_event(&event).unwrap();
                    assert!(libinput_event_tablet_tool_x_has_changed(t));
                    assert!(libinput_event_tablet_tool_y_has_changed(t));
                    let (x, y) = (
                        libinput_event_tablet_tool_get_x(t),
                        libinput_event_tablet_tool_get_y(t),
                    );
                    assert!(x > last_x);
                    assert!(y < last_y);
                    last_x = x;
                    last_y = y;
                }
            }
            test_x += 10;
            test_y -= 10;
        }
    });
}

fn first_proximity_tool(
    li: &hypertk_libinput::libinput_private::Libinput,
) -> Sp<LibinputTabletTool> {
    litest_dispatch(li);
    let event = next(li);
    let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
    libinput_event_tablet_tool_get_tool(t)
}

fn serial_proximity_in(dev: &LitestDevice, serial: i32) {
    dev.event(EV_KEY, BTN_TOOL_PEN, 1);
    dev.event(EV_MSC, MSC_SERIAL, serial);
    dev.event(EV_SYN, SYN_REPORT, 0);
}

#[test]
fn tool_capability() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        assert!(
            libinput_device_has_capability(
                &dev.libinput_device(),
                LibinputDeviceCapability::TabletTool
            ) != 0
        );
    });
}

#[test]
fn tool_capabilities() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    // The axis capabilities of a tool can differ depending on the type of tablet the tool is being used with
    let bamboo = litest_add_device(&ctx, DeviceType::WacomBamboo16fgPen);
    let intuos = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
    litest_drain_events(li);

    bamboo.event(EV_KEY, BTN_TOOL_PEN, 1);
    bamboo.event(EV_SYN, SYN_REPORT, 0);
    let tool = first_proximity_tool(li);
    assert!(libinput_tablet_tool_has_pressure(&tool) != 0);
    assert!(libinput_tablet_tool_has_distance(&tool) != 0);
    assert!(libinput_tablet_tool_has_tilt(&tool) == 0);
    litest_assert_empty_queue(li);

    intuos.event(EV_KEY, BTN_TOOL_PEN, 1);
    intuos.event(EV_SYN, SYN_REPORT, 0);
    let tool = first_proximity_tool(li);
    assert!(libinput_tablet_tool_has_pressure(&tool) != 0);
    assert!(libinput_tablet_tool_has_distance(&tool) != 0);
    assert!(libinput_tablet_tool_has_tilt(&tool) != 0);
    litest_assert_empty_queue(li);

    drop(bamboo);
    drop(intuos);
    litest_destroy_context(ctx);
}

#[test]
fn tool_type() {
    litest_for_each_device(LITEST_TABLET, LITEST_FORCED_PROXOUT, |dev| {
        let li = &dev.libinput;
        let a = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_X,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_Y,
                value: 0.0,
            },
        ];
        let types = [
            (BTN_TOOL_PEN, LibinputTabletToolType::Pen),
            (BTN_TOOL_RUBBER, LibinputTabletToolType::Eraser),
            (BTN_TOOL_BRUSH, LibinputTabletToolType::Brush),
            (BTN_TOOL_PENCIL, LibinputTabletToolType::Pencil),
            (BTN_TOOL_AIRBRUSH, LibinputTabletToolType::Airbrush),
            (BTN_TOOL_MOUSE, LibinputTabletToolType::Mouse),
            (BTN_TOOL_LENS, LibinputTabletToolType::Lens),
        ];
        let (mut x, mut y) = (50.0, 50.0);
        let wacom_mouse = dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_MOUSE)
            && dev.desc.borrow().get_id_vendor() == 0x56a;

        litest_drain_events(li);

        for (code, expected) in types {
            if !dev.desc.borrow().has_event_code(EV_KEY, code) {
                continue;
            }
            if (code == BTN_TOOL_MOUSE || code == BTN_TOOL_LENS) && !wacom_mouse {
                continue;
            }
            dev.tablet_set_tool_type(code);
            dev.tablet_proximity_in(x, y, Some(&a));
            litest_dispatch(li);

            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
            let mut type_ = libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t));
            drop(event);

            // Devices with doubled-up tool bits send the pen in-prox and immediately out-of-prox before the
            // real tool type. Drop those two and continue with what we expect is the real prox in event
            if expected != LibinputTabletToolType::Pen && type_ == LibinputTabletToolType::Pen {
                let event = next(li);
                litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
                drop(event);
                let event = next(li);
                let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
                type_ = libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t));
            }
            assert_eq!(type_, expected);
            litest_assert_empty_queue(li);

            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);
            x += 1.0;
            y += 1.0;
        }
    });
}

#[test]
fn tool_unique() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        serial_proximity_in(dev, 1000);
        let tool = first_proximity_tool(li);
        assert!(libinput_tablet_tool_is_unique(&tool) != 0);
    });
}

#[test]
fn tool_serial() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        serial_proximity_in(dev, 1000);
        let tool = first_proximity_tool(li);
        assert_eq!(libinput_tablet_tool_get_serial(&tool), 1000);
    });
}

#[test]
fn tool_id() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, None);
        let tool = first_proximity_tool(li);

        assert_eq!(libinput_device_get_id_vendor(&dev.libinput_device()), 0x56a);
        let tool_id = match libinput_device_get_id_product(&dev.libinput_device()) {
            0x27 => 1050626,                     // Intuos 5
            0xc6 | 0xf4 | 0x333 | 0x350 => 2083, // Cintiq 12WX, 24HD, 13HD, Pro 16
            other => panic!("unexpected product {other:#x}"),
        };
        assert_eq!(tool_id, libinput_tablet_tool_get_tool_id(&tool));
    });
}

#[test]
fn serial_changes_tool() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);

        serial_proximity_in(dev, 1000);
        dev.event(EV_KEY, BTN_TOOL_PEN, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(li);

        serial_proximity_in(dev, 2000);
        let tool = first_proximity_tool(li);
        assert_eq!(libinput_tablet_tool_get_serial(&tool), 2000);
    });
}

#[test]
fn invalid_serials() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);

        serial_proximity_in(dev, 1000);
        dev.event(EV_KEY, BTN_TOOL_PEN, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(li);

        serial_proximity_in(dev, -1);
        litest_dispatch(li);
        while let Some(event) = libinput_get_event(li) {
            if libinput_event_get_type(&event) == LibinputEventType::TabletToolProximity {
                let t = libinput_event_get_tablet_tool_event(&event).unwrap();
                assert_eq!(
                    libinput_tablet_tool_get_serial(&libinput_event_tablet_tool_get_tool(t)),
                    1000
                );
            }
        }
    });
}

#[test]
fn tool_user_data() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        serial_proximity_in(dev, 1000);
        let tool = first_proximity_tool(li);

        assert!(libinput_tablet_tool_get_user_data(&tool).is_none());
        let data: std::rc::Rc<dyn std::any::Any> = std::rc::Rc::new(7_u8);
        libinput_tablet_tool_set_user_data(&tool, Some(data));
        assert_eq!(
            libinput_tablet_tool_get_user_data(&tool).and_then(|d| d.downcast_ref::<u8>().copied()),
            Some(7)
        );
        libinput_tablet_tool_set_user_data(&tool, None);
        assert!(libinput_tablet_tool_get_user_data(&tool).is_none());
    });
}

#[test]
fn pad_buttons_ignored() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        litest_drain_events(li);

        for button in BTN_0..BTN_MOUSE {
            dev.event(EV_KEY, button, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            dev.event(EV_KEY, button, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_assert_empty_queue(li);

        // same thing while in prox
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_drain_events(li);

        for button in BTN_0..BTN_MOUSE {
            dev.event(EV_KEY, button, 1);
        }
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        for button in BTN_0..BTN_MOUSE {
            dev.event(EV_KEY, button, 0);
        }
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tools_with_serials() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    let mut devs = Vec::new();
    let mut tools = Vec::new();

    for _ in 0..2 {
        let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
        litest_drain_events(li);
        dev.with_event_frame(|| {
            dev.tablet_proximity_in(10.0, 10.0, None);
            dev.event(EV_MSC, MSC_SERIAL, 100);
        });
        tools.push(first_proximity_tool(li));
        devs.push(dev);
    }

    // We should get the same object for both devices
    assert!(tools[0].valid() && tools[1].valid());
    assert!(tools[0] == tools[1]);
    drop(devs);
    litest_destroy_context(ctx);
}

#[test]
fn tools_without_serials() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    let mut devs = Vec::new();
    let mut tools = Vec::new();

    for _ in 0..2 {
        let dev = litest_add_device(&ctx, DeviceType::WacomIsdv4E6Pen);
        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, None);
        tools.push(first_proximity_tool(li));
        devs.push(dev);
    }

    // We should get different tool objects for each device
    assert!(tools[0].valid() && tools[1].valid());
    assert!(tools[0] != tools[1]);
    drop(devs);
    litest_destroy_context(ctx);
}

#[test]
fn motion_event_state() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let button = stylus_or_btn0(dev);

        litest_drain_events(li);
        dev.tablet_proximity_in(5.0, 100.0, Some(&a));
        litest_drain_events(li);

        // couple of events that go left/bottom to right/top
        let (mut x, mut y) = (0, 100);
        while x < 100 {
            dev.tablet_motion(f64::from(x), f64::from(y), Some(&a));
            x += 10;
            y -= 10;
        }
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let mut last_x = libinput_event_tablet_tool_get_x(t);
        let mut last_y = libinput_event_tablet_tool_get_y(t);
        drop(event);

        // mark with a button event, then go back to bottom/left
        dev.button_click(button, true);
        let (mut x, mut y) = (100, 0);
        while x > 0 {
            dev.tablet_motion(f64::from(x), f64::from(y), Some(&a));
            x -= 10;
            y += 10;
        }
        litest_dispatch(li);
        assert_eq!(
            libinput_next_event_type(li),
            LibinputEventType::TabletToolAxis
        );

        // we expect all events up to the button event to go from bottom/left to top/right
        loop {
            let event = next(li);
            if libinput_event_get_type(&event) != LibinputEventType::TabletToolAxis {
                assert_eq!(
                    libinput_event_get_type(&event),
                    LibinputEventType::TabletToolButton
                );
                break;
            }
            let t = libinput_event_get_tablet_tool_event(&event).unwrap();
            let (x, y) = (
                libinput_event_tablet_tool_get_x(t),
                libinput_event_tablet_tool_get_y(t),
            );
            assert!(x > last_x);
            assert!(y < last_y);
            last_x = x;
            last_y = y;
        }
    });
}

#[test]
fn motion_outside_bounds() {
    litest_with_device(DeviceType::WacomCintiq24hdPen, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);

        dev.tablet_proximity_in(50.0, 50.0, Some(&a));
        litest_drain_events(li);

        // Work around smoothing
        for i in (1..=5).rev() {
            dev.event(EV_ABS, ABS_X, 5 * i);
            dev.event(EV_ABS, ABS_Y, 1000);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_drain_events(li);

        // On the 24HD x/y of 0 is outside the limit
        dev.event(EV_ABS, ABS_X, 0);
        dev.event(EV_ABS, ABS_Y, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        assert!(libinput_event_tablet_tool_get_x(t) < 0.0);
        assert!(libinput_event_tablet_tool_get_y(t) > 0.0);
        assert!(libinput_event_tablet_tool_get_x_transformed(t, 100) < 0.0);
        drop(event);

        // Work around smoothing
        for i in (1..=5).rev() {
            dev.event(EV_ABS, ABS_X, 1000);
            dev.event(EV_ABS, ABS_Y, 5 * i);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_drain_events(li);

        dev.event(EV_ABS, ABS_X, 1000);
        dev.event(EV_ABS, ABS_Y, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        assert!(libinput_event_tablet_tool_get_x(t) > 0.0);
        assert!(libinput_event_tablet_tool_get_y(t) < 0.0);
        assert!(libinput_event_tablet_tool_get_y_transformed(t, 100) < 0.0);
    });
}

#[test]
fn no_left_handed() {
    litest_with_device(DeviceType::WacomCintiq12wxPen, |dev| {
        // Without libwacom we default to left-handed being available
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });
}

#[test]
fn left_handed() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);

        litest_drain_events(li);
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
        let (max_x, max_y) = libinput_device_get_size(&dev.libinput_device()).expect("device size");

        // Test that left-handed mode doesn't go into effect until the tool has left proximity of the tablet.
        dev.tablet_proximity_in(0.0, 100.0, Some(&a));
        litest_dispatch(li);
        libinput_device_config_left_handed_set(&dev.libinput_device(), 1);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let last_x = libinput_event_tablet_tool_get_x(t);
        let last_y = libinput_event_tablet_tool_get_y(t);
        assert!((last_x - 0.0).abs() < 1e-6);
        assert!((last_y - max_y).abs() < 1e-6);
        drop(event);

        // work around smoothing
        for d in [9.0, 7.0, 10.0] {
            litest_axis_set_value(&mut a, ABS_DISTANCE, d);
            dev.tablet_motion(100.0, 0.0, Some(&a));
        }
        litest_drain_events(li);

        litest_axis_set_value(&mut a, ABS_DISTANCE, 5.0);
        dev.tablet_motion(100.0, 0.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        assert!((x - max_x).abs() < 1e-6);
        assert!((y - 0.0).abs() < 1e-6);
        assert!(x > last_x);
        assert!(y < last_y);
        drop(event);

        dev.tablet_proximity_out();
        litest_drain_events(li);
        litest_timeout_tablet_proxout(li);

        // the tool is out of proximity, it should have transitioned into left-handed mode, so the axes should
        // be inverted once we bring it back into proximity
        dev.tablet_proximity_in(0.0, 100.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let last_x = libinput_event_tablet_tool_get_x(t);
        let last_y = libinput_event_tablet_tool_get_y(t);
        assert!((last_x - max_x).abs() < 1e-6);
        assert!((last_y - 0.0).abs() < 1e-6);
        drop(event);

        for d in [9.0, 7.0, 10.0] {
            litest_axis_set_value(&mut a, ABS_DISTANCE, d);
            dev.tablet_motion(100.0, 0.0, Some(&a));
        }
        litest_drain_events(li);

        litest_axis_set_value(&mut a, ABS_DISTANCE, 5.0);
        dev.tablet_motion(100.0, 0.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        assert!((x - 0.0).abs() < 1e-6);
        assert!((y - max_y).abs() < 1e-6);
        assert!(x < last_x);
        assert!(y > last_y);
    });
}

#[test]
fn left_handed_tilt() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let a = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_X,
                value: 90.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_Y,
                value: 10.0,
            },
        ];

        let status = libinput_device_config_left_handed_set(&dev.libinput_device(), 1);
        assert_eq!(status, LibinputConfigStatus::Success);
        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert!(libinput_event_tablet_tool_get_tilt_x(t) < 0.0);
        assert!(libinput_event_tablet_tool_get_tilt_y(t) > 0.0);
    });
}

#[test]
fn tool_direct_switch_skip_tool_update() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
            return;
        }
        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        let pen = libinput_event_tablet_tool_get_tool(t);
        drop(event);

        // Switching directly to eraser
        dev.event(EV_KEY, BTN_TOOL_RUBBER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        // Expecting pen prox out followed by eraser prox in
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
        assert!(libinput_event_tablet_tool_get_tool(t) == pen);
        drop(event);
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        assert!(libinput_event_tablet_tool_get_tool(t) != pen);
        let eraser = libinput_event_tablet_tool_get_tool(t);
        drop(event);

        dev.tablet_motion(20.0, 30.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        assert!(libinput_event_tablet_tool_get_tool(t) == eraser);
        drop(event);

        // Switching directly to pen, expecting eraser prox out
        dev.event(EV_KEY, BTN_TOOL_RUBBER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
        assert!(libinput_event_tablet_tool_get_tool(t) == eraser);
        drop(event);

        // Prox in for eraser (pen still in prox)
        dev.with_event_frame(|| {
            dev.event(EV_KEY, BTN_TOOL_RUBBER, 1);
            dev.tablet_motion(30.0, 40.0, Some(&a));
        });
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        assert!(libinput_event_tablet_tool_get_tool(t) == eraser);
        drop(event);

        dev.tablet_motion(40.0, 30.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        assert!(libinput_event_tablet_tool_get_tool(t) == eraser);
        drop(event);

        dev.with_event_frame(|| {
            dev.event(EV_KEY, BTN_TOOL_RUBBER, 0);
            dev.tablet_proximity_out();
        });
        litest_timeout_tablet_proxout(li);
        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
        assert!(libinput_event_tablet_tool_get_tool(t) == eraser);
        drop(event);

        dev.event(EV_KEY, BTN_TOOL_RUBBER, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tool_direct_switch_with_forced_proxout() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
            return;
        }
        litest_drain_events(li);

        // This is a *very* specific event sequence to trigger a bug: pen proximity in, pen proximity forced out,
        // eraser proximity in without axis movement, eraser axis move

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

        dev.tablet_motion(20.0, 30.0, Some(&a));
        litest_dispatch(li);
        litest_assert_tablet_axis_event(li);

        // pen forced prox out
        litest_timeout_tablet_proxout(li);

        // actual prox out for tablets that don't do forced prox out
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_empty_queue(li);

        // eraser prox in without axes
        dev.event(EV_KEY, BTN_TOOL_RUBBER, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

        // eraser motion
        dev.tablet_motion(30.0, 40.0, Some(&a));
        dev.tablet_motion(40.0, 50.0, Some(&a));
        litest_dispatch(li);
        litest_assert_tablet_axis_event(li);
        litest_assert_tablet_axis_event(li);
        litest_assert_empty_queue(li);
    });
}

fn eraser_devices() -> Vec<DeviceType> {
    let mut types = Vec::new();
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM | LITEST_FORCED_PROXOUT, |dev| {
        types.push(dev.which)
    });
    types
}

/// Both `litest_tablet_proximity_in` flavours of the eraser tests: with the tip down the axes of a pen in contact.
fn prox_in_for(
    dev: &LitestDevice,
    x: f64,
    y: f64,
    with_tip_down: bool,
    tip_down_axes: &[AxisReplacement],
    axes: &[AxisReplacement],
) {
    if with_tip_down {
        dev.tablet_tip_down(x, y, Some(tip_down_axes));
        dev.tablet_proximity_in(x, y, Some(tip_down_axes));
    } else {
        dev.tablet_proximity_in(x, y, Some(axes));
    }
}

fn eraser_button_disabled(
    dev: &LitestDevice,
    with_tip_down: bool,
    configure_while_out_of_prox: bool,
    down_when_in_prox: bool,
    down_when_out_of_prox: bool,
    with_motion_events: bool,
) {
    let which = dev.which;
    {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        let tip_down_axes = axes(0.0, 30.0);

        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
            return;
        }
        // Device forces BTN_TOOL_PEN on tip
        if with_tip_down && which == DeviceType::WacomIsdv4524cPen {
            return;
        }

        // Prox in/out to disable proximity timer
        dev.tablet_proximity_in(25.0, 25.0, Some(&a));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        // Eraser prox in/out to force-disable config on broken tablets
        dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
        dev.tablet_proximity_in(25.0, 25.0, Some(&a));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // Proximity in for pen
        dev.tablet_set_tool_type(BTN_TOOL_PEN);
        dev.tablet_proximity_in(20.0, 20.0, Some(&a));
        litest_dispatch(li);
        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert_eq!(
            libinput_tablet_tool_get_type(&tool),
            LibinputTabletToolType::Pen
        );
        let pen = tool.clone();
        drop(ev);

        if libinput_tablet_tool_config_eraser_button_get_modes(&tool) == 0 {
            return;
        }

        let expected_button = if libinput_tablet_tool_has_button(&pen, u32::from(BTN_STYLUS)) == 0 {
            BTN_STYLUS
        } else if libinput_tablet_tool_has_button(&pen, u32::from(BTN_STYLUS2)) == 0 {
            BTN_STYLUS2
        } else {
            BTN_STYLUS3
        };

        let configure = |tool: &Sp<LibinputTabletTool>| -> bool {
            let status = libinput_tablet_tool_config_eraser_button_set_mode(
                tool,
                LibinputConfigEraserButtonMode::Button,
            );
            if status == LibinputConfigStatus::Unsupported {
                return false;
            }
            assert_eq!(status, LibinputConfigStatus::Success);
            true
        };

        if !configure_while_out_of_prox && !configure(&tool) {
            return;
        }

        // Prox out to apply changed settings
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        if configure_while_out_of_prox && !configure(&tool) {
            return;
        }

        if down_when_in_prox {
            // Prox in with eraser, expecting eraser button event
            dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
            dev.tablet_proximity_in(10.0, 10.0, Some(&a));
            litest_wait_for_event(li);
            let ev = next(li);
            let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
            assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
            drop(ev);
            litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
            let ev = next(li);
            let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolButton);
            assert_eq!(
                libinput_event_tablet_tool_get_button_state(tev),
                LibinputButtonState::Pressed
            );
            assert_eq!(
                libinput_event_tablet_tool_get_button(tev),
                u32::from(expected_button)
            );
            assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
        } else {
            dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        }
        litest_drain_events(li);

        let all_axis_events_of_pen = |li: &Libinput| {
            while let Some(ev) = libinput_get_event(li) {
                let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolAxis);
                assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
            }
        };

        if with_motion_events {
            for i in 0..3 {
                dev.tablet_motion(11.0 + f64::from(i), 11.0 + f64::from(i), Some(&a));
                litest_dispatch(li);
            }
            all_axis_events_of_pen(li);
        }

        if with_tip_down {
            dev.tablet_tip_down(11.0, 11.0, Some(&tip_down_axes));
            litest_dispatch(li);
            litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Down);

            if with_motion_events {
                for i in 0..3 {
                    dev.tablet_motion(
                        11.0 + f64::from(i),
                        11.0 + f64::from(i),
                        Some(&tip_down_axes),
                    );
                    litest_dispatch(li);
                }
                all_axis_events_of_pen(li);
            }
        }

        // Make sure the button still works as-is
        if libinput_tablet_tool_has_button(&pen, u32::from(BTN_STYLUS)) != 0 {
            dev.event(EV_KEY, BTN_STYLUS, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            dev.event(EV_KEY, BTN_STYLUS, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Pressed,
            );
            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Released,
            );
        }
        litest_dispatch(li);

        let expect_button = |li: &Libinput, pressed: Option<LibinputButtonState>| {
            let ev = next(li);
            let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolButton);
            if let Some(state) = pressed {
                assert_eq!(libinput_event_tablet_tool_get_button_state(tev), state);
            }
            assert_eq!(
                libinput_event_tablet_tool_get_button(tev),
                u32::from(expected_button)
            );
            assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
        };

        if !down_when_in_prox {
            // Prox out for the pen ...
            dev.with_event_frame(|| {
                dev.tablet_set_tool_type(BTN_TOOL_PEN);
                if with_tip_down {
                    dev.tablet_tip_up(11.0, 11.0, Some(&a));
                }
                dev.tablet_proximity_out();
            });
            litest_dispatch(li);

            // ...and prox in for the eraser
            dev.with_event_frame(|| {
                dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
                prox_in_for(dev, 12.0, 12.0, with_tip_down, &tip_down_axes, &a);
            });
            litest_dispatch(li);

            litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
            expect_button(li, Some(LibinputButtonState::Pressed));
        }

        if !down_when_out_of_prox {
            // Prox out for the eraser...
            dev.with_event_frame(|| {
                if with_tip_down {
                    dev.tablet_tip_up(11.0, 11.0, Some(&a));
                }
                dev.tablet_proximity_out();
            });
            litest_dispatch(li);

            // ...and prox in for the pen
            dev.with_event_frame(|| {
                dev.tablet_set_tool_type(BTN_TOOL_PEN);
                prox_in_for(dev, 12.0, 12.0, with_tip_down, &tip_down_axes, &a);
            });
            litest_dispatch(li);

            litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
            expect_button(li, None);
        }

        // Real prox out
        dev.with_event_frame(|| {
            if with_tip_down {
                dev.tablet_tip_up(12.0, 12.0, Some(&a));
            }
            dev.tablet_proximity_out();
        });
        litest_dispatch(li);
        litest_timeout_tablet_proxout(li);

        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
        if down_when_out_of_prox {
            // Expect button release
            expect_button(li, None);
        }
        if with_tip_down {
            litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Up);
        }
        // Expect final prox out for the pen
        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::Out);
        assert!(pen == libinput_event_tablet_tool_get_tool(tev));
    }
}

#[test]
fn tablet_eraser_button_disabled() {
    // PORT: every one of the 32 parameter combinations waits for the real-time proximity timeouts, so the devices run
    // PORT: in parallel threads of this one test (each with its own context); upstream's runner forks one process per
    // PORT: combination.
    let devices = litest_matching_devices(LITEST_TABLET, LITEST_TOTEM | LITEST_FORCED_PROXOUT);
    std::thread::scope(|scope| {
        let handles: Vec<_> = devices
            .iter()
            .map(|def| {
                let which = def.type_;
                scope.spawn(move || {
                    let params = Parameters::new()
                        .bool("with-tip-down")
                        .bool("configure-while-out-of-prox")
                        .bool("down-when-in-prox")
                        .bool("down-when-out-of-prox")
                        .bool("with-motion-events");
                    litest_with_device_params(which, &params, |dev, p| {
                        eraser_button_disabled(
                            dev,
                            p.get_bool("with-tip-down"),
                            p.get_bool("configure-while-out-of-prox"),
                            p.get_bool("down-when-in-prox"),
                            p.get_bool("down-when-out-of-prox"),
                            p.get_bool("with-motion-events"),
                        );
                    });
                })
            })
            .collect();
        for handle in handles {
            if let Err(e) = handle.join() {
                std::panic::resume_unwind(e);
            }
        }
    });
}

#[test]
fn tablet_eraser_button_different_buttons() {
    for which in eraser_devices() {
        for mapping in [BTN_STYLUS, BTN_STYLUS3, BTN_LEFT, BTN_BACK] {
            litest_with_device(which, |dev| {
                let li = &dev.libinput;
                let a = axes(10.0, 0.0);
                if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
                    return;
                }

                // Prox in/out to disable proximity timer
                dev.tablet_proximity_in(25.0, 25.0, Some(&a));
                dev.tablet_proximity_out();
                litest_timeout_tablet_proxout(li);
                // Eraser prox in/out to force-disable config on broken tablets
                dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
                dev.tablet_proximity_in(25.0, 25.0, Some(&a));
                dev.tablet_proximity_out();
                litest_timeout_tablet_proxout(li);
                litest_drain_events(li);

                // Proximity in for pen
                dev.tablet_set_tool_type(BTN_TOOL_PEN);
                dev.tablet_proximity_in(20.0, 20.0, Some(&a));
                litest_dispatch(li);
                let ev = next(li);
                let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
                let pen = libinput_event_tablet_tool_get_tool(tev);
                assert_eq!(
                    libinput_tablet_tool_get_type(&pen),
                    LibinputTabletToolType::Pen
                );
                drop(ev);

                if libinput_tablet_tool_config_eraser_button_get_modes(&pen) == 0 {
                    return;
                }
                let status = libinput_tablet_tool_config_eraser_button_set_mode(
                    &pen,
                    LibinputConfigEraserButtonMode::Button,
                );
                assert_eq!(status, LibinputConfigStatus::Success);
                let status =
                    libinput_tablet_tool_config_eraser_button_set_button(&pen, u32::from(mapping));
                assert_eq!(status, LibinputConfigStatus::Success);

                // Prox out to apply changed settings
                dev.tablet_proximity_out();
                litest_timeout_tablet_proxout(li);
                litest_drain_events(li);

                dev.tablet_proximity_in(10.0, 10.0, Some(&a));
                litest_drain_events(li);

                // Make sure the button still works as-is
                if libinput_tablet_tool_has_button(&pen, u32::from(mapping)) != 0 {
                    dev.event(EV_KEY, mapping, 1);
                    dev.event(EV_SYN, SYN_REPORT, 0);
                    litest_dispatch(li);
                    dev.event(EV_KEY, mapping, 0);
                    dev.event(EV_SYN, SYN_REPORT, 0);
                    litest_dispatch(li);
                    litest_assert_tablet_button_event(
                        li,
                        u32::from(mapping),
                        LibinputButtonState::Pressed,
                    );
                    litest_assert_tablet_button_event(
                        li,
                        u32::from(mapping),
                        LibinputButtonState::Released,
                    );
                }
                litest_dispatch(li);

                // Prox out for the pen ...
                dev.with_event_frame(|| {
                    dev.tablet_set_tool_type(BTN_TOOL_PEN);
                    dev.tablet_proximity_out();
                });
                litest_dispatch(li);

                // ...and prox in for the eraser
                dev.with_event_frame(|| {
                    dev.tablet_set_tool_type(BTN_TOOL_RUBBER);
                    dev.tablet_proximity_in(12.0, 12.0, Some(&a));
                });
                litest_dispatch(li);
                litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);

                let ev = next(li);
                let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolButton);
                assert_eq!(
                    libinput_event_tablet_tool_get_button_state(tev),
                    LibinputButtonState::Pressed
                );
                assert_eq!(
                    libinput_event_tablet_tool_get_button(tev),
                    u32::from(mapping)
                );
                assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
                drop(ev);

                // Prox out for the eraser...
                dev.with_event_frame(|| dev.tablet_proximity_out());
                litest_dispatch(li);

                // ...and prox in for the pen
                dev.with_event_frame(|| {
                    dev.tablet_set_tool_type(BTN_TOOL_PEN);
                    dev.tablet_proximity_in(12.0, 12.0, Some(&a));
                });
                litest_dispatch(li);
                litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);

                let ev = next(li);
                let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolButton);
                assert_eq!(
                    libinput_event_tablet_tool_get_button(tev),
                    u32::from(mapping)
                );
                assert!(libinput_event_tablet_tool_get_tool(tev) == pen);
            });
        }
    }
}

#[test]
fn tablet_eraser_button_invalid_buttons() {
    for which in eraser_devices() {
        for mapping in [BTN_TOUCH, BTN_TOOL_FINGER, KEY_A] {
            litest_with_device(which, |dev| {
                let li = &dev.libinput;
                let a = axes(10.0, 0.0);
                if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_RUBBER) {
                    return;
                }
                litest_drain_events(li);

                dev.tablet_proximity_in(20.0, 20.0, Some(&a));
                litest_dispatch(li);
                let ev = next(li);
                let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
                let tool = libinput_event_tablet_tool_get_tool(tev);
                if libinput_tablet_tool_config_eraser_button_get_modes(&tool) == 0 {
                    return;
                }
                let status =
                    libinput_tablet_tool_config_eraser_button_set_button(&tool, u32::from(mapping));
                assert_eq!(status, LibinputConfigStatus::Invalid);
            });
        }
    }
}

#[test]
fn tablet_eraser_button_config_after_device_removal() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    let tablet = litest_add_device(&ctx, DeviceType::ElanTablet);
    let a = axes(10.0, 0.0);
    litest_drain_events(li);

    tablet.tablet_set_tool_type(BTN_TOOL_RUBBER);
    tablet.tablet_proximity_in(10.0, 10.0, Some(&a));
    litest_dispatch(li);
    let tool = first_proximity_tool(li);

    drop(tablet);
    litest_drain_events(li);

    // Tool isn't associated with a device but config should take effect anyway
    let status = libinput_tablet_tool_config_eraser_button_set_mode(
        &tool,
        LibinputConfigEraserButtonMode::Button,
    );
    assert_eq!(status, LibinputConfigStatus::Success);
    let status =
        libinput_tablet_tool_config_eraser_button_set_button(&tool, u32::from(BTN_STYLUS2));
    assert_eq!(status, LibinputConfigStatus::Success);
    assert_eq!(
        libinput_tablet_tool_config_eraser_button_get_mode(&tool),
        LibinputConfigEraserButtonMode::Button
    );
    assert_eq!(
        libinput_tablet_tool_config_eraser_button_get_button(&tool),
        u32::from(BTN_STYLUS2)
    );
    litest_drain_events(li);
    litest_destroy_context(ctx);
}

// ---------------------------------------------------------------------------------------------------------------
// touch arbitration

/// `assert_touch_is_arbitrated`
fn assert_touch_is_arbitrated(dev: &LitestDevice, finger: &LitestDevice) {
    let li = &dev.libinput;
    let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);
    let axes = arbitration_axes();

    dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
    dev.tablet_motion(10.0, 10.0, Some(&axes));
    dev.tablet_motion(20.0, 40.0, Some(&axes));
    litest_drain_events(li);

    let tx = 20.0;
    let ty = 40.0;
    let x = 21.0;
    let y = 41.0;
    finger.touch_down(0, x, y);

    // We need to intersperce the touch events with tablets so we don't trigger the tablet proximity timeout.
    for i in (0..60).step_by(5) {
        let i = f64::from(i);
        finger.touch_move(0, x + i, y + i);
        dev.tablet_motion(tx + 0.1 * i, ty + 0.1 * i, Some(&axes));
    }
    litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
    dev.tablet_proximity_out();
    litest_timeout_tablet_proxout(li);
    litest_assert_only_typed_events(li, LibinputEventType::TabletToolProximity);

    litest_timeout_touch_arbitration(li);

    // finger still down
    finger.touch_move_to(0, 80.0, 80.0, 30.0, 30.0, 10);
    finger.touch_up(0);
    litest_assert_empty_queue(li);

    litest_timeout_touch_arbitration(li);

    // lift finger, expect expect events
    finger.touch_down(0, 30.0, 30.0);
    finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
    finger.touch_up(0);
    litest_dispatch(li);

    if is_touchpad {
        litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
    } else {
        litest_assert_touch_sequence(li);
    }
}

fn arbitration_axes() -> [AxisReplacement; 4] {
    [
        AxisReplacement {
            evcode: ABS_TILT_X,
            value: 80.0,
        },
        AxisReplacement {
            evcode: ABS_TILT_Y,
            value: 80.0,
        },
        AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 0.0,
        },
    ]
}

#[test]
fn touch_arbitration() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let finger = litest_add_device(&ctx, other);
        litest_drain_events(li);

        let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);
        if is_touchpad {
            litest_disable_hold_gestures(&finger.libinput_device());
        }

        assert_touch_is_arbitrated(dev, &finger);

        litest_device_destroy(finger);
    });
}

#[test]
fn touch_arbitration_outside_rect() {
    litest_for_each_device(LITEST_TABLET | LITEST_DIRECT, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = arbitration_axes();

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let finger = litest_add_device(&ctx, other);
        litest_drain_events(li);

        let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);
        if is_touchpad {
            litest_not_applicable!();
        }

        let x = 20.0;
        let y = 70.0;

        // disable prox-out timer quirk
        dev.tablet_proximity_in(x, y - 1.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        dev.tablet_proximity_in(x, y - 1.0, Some(&axes));
        litest_drain_events(li);

        // these are in percent, but the pen/finger have different resolution and the rect works in mm, so the numbers
        // below are hand-picked for the test device
        dev.tablet_motion(x, y, Some(&axes));
        litest_drain_events(li);

        // left of rect
        finger.touch_sequence(0, x - 10.0, y + 2.0, x - 10.0, y + 20.0, 3);
        litest_dispatch(li);
        litest_assert_touch_sequence(li);

        // above rect
        finger.touch_sequence(0, x + 2.0, y - 65.0, x + 20.0, y - 40.0, 3);
        litest_dispatch(li);
        litest_assert_touch_sequence(li);

        // right of rect
        finger.touch_sequence(0, x + 80.0, y + 2.0, x + 20.0, y + 10.0, 3);
        litest_dispatch(li);
        litest_assert_touch_sequence(li);

        // PORT: upstream's `#if 0` block (below the rect) is disabled there as well: the Cintiq test device is too low
        // PORT: to test anything below the tip.

        litest_device_destroy(finger);
    });
}

#[test]
fn touch_arbitration_remove_after() {
    litest_for_each_device(LITEST_TABLET | LITEST_DIRECT, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = arbitration_axes();

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let finger = litest_add_device(&ctx, other);
        litest_drain_events(li);

        let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);
        if is_touchpad {
            litest_not_applicable!();
        }

        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        litest_drain_events(li);

        finger.touch_down(0, 70.0, 70.0);
        litest_drain_events(li);
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        // Delete the device immediately after the tablet goes out of prox. This merely tests that the arbitration
        // timer gets cleaned up
        litest_device_destroy(finger);
    });
}

#[test]
fn touch_arbitration_stop_touch() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let finger = litest_add_device(&ctx, other);

        let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);

        if is_touchpad {
            litest_disable_hold_gestures(&finger.libinput_device());
        }

        // disable prox-out timer quirk
        dev.tablet_proximity_in(30.0, 30.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        finger.touch_down(0, 30.0, 30.0);
        finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        dev.tablet_motion(10.0, 10.0, Some(&axes));
        dev.tablet_motion(20.0, 40.0, Some(&axes));
        litest_drain_events(li);

        finger.touch_move_to(0, 80.0, 80.0, 30.0, 30.0, 10);
        litest_assert_empty_queue(li);

        // tablet event so we don't time out for proximity
        dev.tablet_motion(30.0, 40.0, Some(&axes));
        litest_drain_events(li);

        // start another finger to make sure that one doesn't send events either
        finger.touch_down(1, 30.0, 30.0);
        finger.touch_move_to(1, 30.0, 30.0, 80.0, 80.0, 3);
        litest_assert_empty_queue(li);

        dev.tablet_motion(10.0, 10.0, Some(&axes));
        dev.tablet_motion(20.0, 40.0, Some(&axes));
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
        dev.tablet_proximity_out();
        litest_drain_events(li);

        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // Finger needs to be lifted for events to happen
        finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 3);
        litest_assert_empty_queue(li);
        finger.touch_move_to(1, 80.0, 80.0, 30.0, 30.0, 3);
        litest_assert_empty_queue(li);
        finger.touch_up(0);
        finger.touch_move_to(1, 30.0, 30.0, 80.0, 80.0, 3);
        litest_assert_empty_queue(li);
        finger.touch_up(1);
        litest_dispatch(li);

        finger.touch_down(0, 30.0, 30.0);
        finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 3);
        finger.touch_up(0);
        litest_dispatch(li);

        if is_touchpad {
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        } else {
            litest_assert_touch_sequence(li);
        }

        litest_device_destroy(finger);
        litest_assert_only_typed_events(li, LibinputEventType::DeviceRemoved);
    });
}

#[test]
fn touch_arbitration_suspend_touch_device() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let tablet = litest_add_device(&ctx, other);

        let is_touchpad = !dev.desc.borrow().has_property(INPUT_PROP_DIRECT);

        if is_touchpad {
            litest_disable_hold_gestures(&dev.libinput_device());
        }

        // we can't force a device suspend, but we can at least make sure the device doesn't send events
        let status = libinput_device_config_send_events_set_mode(
            &dev.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
        );
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        // Disable the proximity timer
        tablet.tablet_proximity_in(12.0, 12.0, Some(&axes));
        tablet.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        tablet.tablet_proximity_in(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(20.0, 40.0, Some(&axes));
        litest_drain_events(li);

        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        // Remove tablet device to unpair, still disabled though
        litest_device_destroy(tablet);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_only_typed_events(li, LibinputEventType::DeviceRemoved);

        litest_timeout_touch_arbitration(li);

        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        // Touch device is still disabled
        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        let status = libinput_device_config_send_events_set_mode(
            &dev.libinput_device(),
            LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
        );
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_dispatch(li);

        if is_touchpad {
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        } else {
            litest_assert_touch_sequence(li);
        }
    });
}

#[test]
fn touch_arbitration_remove_touch() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        // Disable the proximity timer
        dev.tablet_proximity_in(12.0, 12.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        let finger = litest_add_device(&ctx, other);
        finger.touch_down(0, 30.0, 30.0);
        finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_drain_events(li);

        litest_device_destroy(finger);
        litest_dispatch(li);
        litest_assert_only_typed_events(li, LibinputEventType::DeviceRemoved);
        litest_assert_empty_queue(li);

        dev.tablet_motion(10.0, 10.0, Some(&axes));
        dev.tablet_motion(20.0, 40.0, Some(&axes));
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
    });
}

#[test]
fn touch_arbitration_remove_tablet() {
    litest_for_each_device(LITEST_TOUCH, LITEST_ANY, |dev| {
        let ctx = dev.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(dev) else {
            litest_not_applicable!()
        };

        let tablet = litest_add_device(&ctx, other);

        let is_touchpad = !dev.desc.borrow().has_property(INPUT_PROP_DIRECT);

        if is_touchpad {
            litest_disable_hold_gestures(&dev.libinput_device());
        }

        // Disable the proximity timer
        tablet.tablet_proximity_in(12.0, 12.0, Some(&axes));
        tablet.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        litest_dispatch(li);
        tablet.tablet_proximity_in(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(20.0, 40.0, Some(&axes));
        litest_drain_events(li);

        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        litest_assert_empty_queue(li);

        litest_device_destroy(tablet);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_only_typed_events(li, LibinputEventType::DeviceRemoved);

        litest_timeout_touch_arbitration(li);

        // Touch is still down, don't enable
        dev.touch_move_to(0, 80.0, 80.0, 30.0, 30.0, 10);
        dev.touch_up(0);
        litest_assert_empty_queue(li);

        dev.touch_down(0, 30.0, 30.0);
        dev.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        dev.touch_up(0);
        litest_dispatch(li);

        if is_touchpad {
            litest_assert_only_typed_events(li, LibinputEventType::PointerMotion);
        } else {
            litest_assert_touch_sequence(li);
        }
    });
}

#[test]
fn touch_arbitration_keep_ignoring() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |tablet| {
        let ctx = tablet.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(tablet) else {
            litest_not_applicable!()
        };

        // Disable the proximity timer
        tablet.tablet_proximity_in(12.0, 12.0, Some(&axes));
        tablet.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        let finger = litest_add_device(&ctx, other);
        tablet.tablet_proximity_in(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(20.0, 40.0, Some(&axes));

        finger.touch_down(0, 30.0, 30.0);
        litest_drain_events(li);

        tablet.tablet_proximity_out();
        litest_dispatch(li);
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // a touch during pen interaction stays a palm after the pen lifts.
        finger.touch_move_to(0, 30.0, 30.0, 80.0, 80.0, 10);
        finger.touch_up(0);
        litest_dispatch(li);

        litest_assert_empty_queue(li);

        litest_device_destroy(finger);
    });
}

#[test]
fn touch_arbitration_late_touch_lift() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |tablet| {
        let ctx = tablet.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(other) = paired_device(tablet) else {
            litest_not_applicable!()
        };

        // Disable the proximity timer
        tablet.tablet_proximity_in(12.0, 12.0, Some(&axes));
        tablet.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        let finger = litest_add_device(&ctx, other);
        let is_touchpad = !finger.desc.borrow().has_property(INPUT_PROP_DIRECT);
        if is_touchpad {
            litest_enable_tap(&finger.libinput_device());
            litest_disable_hold_gestures(&finger.libinput_device());
        }

        tablet.tablet_proximity_in(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(10.0, 10.0, Some(&axes));
        tablet.tablet_motion(20.0, 40.0, Some(&axes));
        litest_drain_events(li);

        tablet.tablet_proximity_out();
        litest_drain_events(li);

        // with kernel arbitration, a finger + stylus in prox only generates stylus events. When a user lifts the hand
        // with the stylus, the stylus usually goes out of prox while the hand is still touching the surface. This
        // causes a touch down event now that the stylus is out of proximity. A few ms later, the hand really lifts off
        // the surface, causing a touch down and thus a fake tap event.
        finger.touch_down(0, 30.0, 30.0);
        finger.touch_up(0);
        litest_timeout_tap(li);

        litest_assert_empty_queue(li);

        litest_device_destroy(finger);
    });
}

#[test]
fn touch_arbitration_swap_device() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |tablet| {
        let ctx = tablet.context();
        let li = &ctx.li;
        let axes = axes(10.0, 0.0);

        let Some(paired) = paired_device(tablet) else {
            litest_not_applicable!()
        };

        // Disable the proximity timer
        tablet.tablet_proximity_in(12.0, 12.0, Some(&axes));
        tablet.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // First, add a normal touchscreen
        let touchscreen = litest_add_device(&ctx, DeviceType::GenericMultitouchScreen);
        libinput_device_config_gesture_set_hold_enabled(
            &touchscreen.libinput_device(),
            LibinputConfigHoldState::Disabled,
        );
        litest_drain_events(li);
        assert_touch_is_arbitrated(tablet, &touchscreen);

        // Now add a better device to override the pairing
        let finger = litest_add_device(&ctx, paired);
        libinput_device_config_gesture_set_hold_enabled(
            &finger.libinput_device(),
            LibinputConfigHoldState::Disabled,
        );
        litest_drain_events(li);
        assert_touch_is_arbitrated(tablet, &finger);

        litest_device_destroy(touchscreen);
        litest_device_destroy(finger);
    });
}

fn assert_pressure(li: &Libinput, type_: LibinputEventType, expected: f64) {
    let event = next(li);
    let t = litest_is_tablet_event(&event, type_);
    let pressure = libinput_event_tablet_tool_get_pressure(t);
    litest_assert_double_eq_epsilon!(pressure, expected, 0.01);
}

#[test]
fn tablet_time_usec() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = axes(10.0, 0.0);
        litest_drain_events(li);

        dev.tablet_proximity_in(5.0, 100.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let time_usec = libinput_event_tablet_tool_get_time_usec(t);
        assert_eq!(
            libinput_event_tablet_tool_get_time(t),
            (time_usec / 1000) as u32
        );
    });
}

#[test]
fn tablet_pressure_min_max() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = axes(10.0, 0.0);
        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            return;
        }

        dev.tablet_proximity_in(5.0, 50.0, Some(&a));
        litest_drain_events(li);
        litest_dispatch(li);

        litest_axis_set_value(&mut a, ABS_DISTANCE, 0.0);
        // Default pressure threshold is 1% of range
        litest_axis_set_value(&mut a, ABS_PRESSURE, 1.1);
        dev.tablet_motion(5.0, 50.0, Some(&a));
        litest_dispatch(li);
        assert_pressure(li, LibinputEventType::TabletToolAxis, 0.0);

        // skip over pressure-based tip down
        litest_axis_set_value(&mut a, ABS_PRESSURE, 90.0);
        dev.tablet_motion(5.0, 50.0, Some(&a));
        litest_drain_events(li);

        // need to fill the motion history
        litest_axis_set_value(&mut a, ABS_PRESSURE, 100.0);
        for x in [5.0, 6.0, 7.0, 8.0] {
            dev.tablet_motion(x, 50.0, Some(&a));
        }
        litest_drain_events(li);

        dev.tablet_motion(5.0, 50.0, Some(&a));
        litest_dispatch(li);
        assert_pressure(li, LibinputEventType::TabletToolAxis, 1.0);
    });
}

#[test]
fn tablet_pressure_range() {
    for which in PRESSURE_OFFSET_DEVICES {
        litest_with_device(which, |dev| {
            let li = &dev.libinput;
            let mut a = axes(0.0, 10.0);

            dev.tablet_proximity_in(5.0, 100.0, Some(&a));
            litest_drain_events(li);
            litest_dispatch(li);

            for pressure in (10..=100).step_by(10) {
                litest_axis_set_value(&mut a, ABS_PRESSURE, f64::from(pressure));
                dev.tablet_motion(70.0, 70.0, Some(&a));
                litest_dispatch(li);
                let event = next(li);
                let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
                let p = libinput_event_tablet_tool_get_pressure(t);
                assert!((0.0..=1.0).contains(&p), "pressure {p}");
            }
        });
    }
}

#[test]
fn tablet_distance_range() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let mut a = axes(20.0, 0.0);

        dev.tablet_proximity_in(5.0, 100.0, Some(&a));
        litest_drain_events(li);
        litest_dispatch(li);

        for distance in (0..=100).step_by(10) {
            litest_axis_set_value(&mut a, ABS_DISTANCE, f64::from(distance));
            dev.tablet_motion(70.0, 70.0, Some(&a));
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let dist = libinput_event_tablet_tool_get_distance(t);
            assert!((0.0..=1.0).contains(&dist), "distance {dist}");
        }
    });
}

fn tilt_axes(tx: f64, ty: f64) -> [AxisReplacement; 4] {
    [
        AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_TILT_X,
            value: tx,
        },
        AxisReplacement {
            evcode: ABS_TILT_Y,
            value: ty,
        },
    ]
}

#[test]
fn tilt_available() {
    litest_for_each_device(LITEST_TABLET | LITEST_TILT, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let a = tilt_axes(80.0, 20.0);
        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        let tool = first_proximity_tool(li);
        assert!(libinput_tablet_tool_has_tilt(&tool) != 0);
    });
}

#[test]
fn tilt_not_available() {
    litest_for_each_device(LITEST_TABLET, LITEST_TILT, |dev| {
        let li = &dev.libinput;
        let a = tilt_axes(80.0, 20.0);
        litest_drain_events(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        let tool = first_proximity_tool(li);
        assert!(libinput_tablet_tool_has_tilt(&tool) == 0);
    });
}

#[test]
fn tilt_x() {
    litest_for_each_device(LITEST_TABLET | LITEST_TILT, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = tilt_axes(10.0, 0.0);
        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        // 90% of the actual axis but mapped into a [-64, 64] tilt range, so we expect 51 degrees +- rounding errors
        let tx = libinput_event_tablet_tool_get_tilt_x(t);
        assert!((-52.0..=-50.0).contains(&tx), "tilt x {tx}");
        let ty = libinput_event_tablet_tool_get_tilt_y(t);
        assert!((-65.0..-63.0).contains(&ty), "tilt y {ty}");
        drop(event);

        let mut expected_tx = -64.0;
        litest_axis_set_value(&mut a, ABS_DISTANCE, 0.0);
        litest_axis_set_value(&mut a, ABS_PRESSURE, 1.0);
        let mut tx = 0.0;
        for tilt in (0..=100).step_by(5) {
            litest_axis_set_value(&mut a, ABS_TILT_X, f64::from(tilt));
            // work around smoothing
            dev.tablet_motion(10.0, 10.0, Some(&a));
            dev.tablet_motion(10.0, 11.0, Some(&a));
            dev.tablet_motion(10.0, 10.0, Some(&a));
            litest_drain_events(li);

            dev.tablet_motion(10.0, 11.0, Some(&a));
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            tx = libinput_event_tablet_tool_get_tilt_x(t);
            assert!(
                tx >= expected_tx - 2.0 && tx <= expected_tx + 2.0,
                "tilt x {tx}, expected {expected_tx}"
            );
            let ty = libinput_event_tablet_tool_get_tilt_y(t);
            assert!((-65.0..-63.0).contains(&ty), "tilt y {ty}");
            expected_tx = tx + 6.04;
        }
        // the last event must reach the max
        assert!((63.0..=64.0).contains(&tx), "tilt x {tx}");
    });
}

#[test]
fn tilt_y() {
    litest_for_each_device(LITEST_TABLET | LITEST_TILT, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut a = tilt_axes(0.0, 10.0);
        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&a));
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        // 90% of the actual axis but mapped into a [-64, 64] tilt range, so we expect 50 degrees +- rounding errors
        let ty = libinput_event_tablet_tool_get_tilt_y(t);
        assert!((-52.0..=-50.0).contains(&ty), "tilt y {ty}");
        let tx = libinput_event_tablet_tool_get_tilt_x(t);
        assert!((-65.0..-63.0).contains(&tx), "tilt x {tx}");
        drop(event);

        let mut expected_ty = -64.0;
        litest_axis_set_value(&mut a, ABS_DISTANCE, 0.0);
        litest_axis_set_value(&mut a, ABS_PRESSURE, 1.0);
        let mut ty = 0.0;
        for tilt in (0..=100).step_by(5) {
            litest_axis_set_value(&mut a, ABS_TILT_Y, f64::from(tilt));
            // work around smoothing
            dev.tablet_motion(10.0, 11.0, Some(&a));
            dev.tablet_motion(10.0, 10.0, Some(&a));
            dev.tablet_motion(10.0, 11.0, Some(&a));
            litest_drain_events(li);

            dev.tablet_motion(10.0, 10.0, Some(&a));
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            ty = libinput_event_tablet_tool_get_tilt_y(t);
            assert!(
                ty >= expected_ty - 2.0 && ty <= expected_ty + 2.0,
                "tilt y {ty}, expected {expected_ty}"
            );
            let tx = libinput_event_tablet_tool_get_tilt_x(t);
            assert!((-65.0..-63.0).contains(&tx), "tilt x {tx}");
            expected_ty = ty + 6.0;
        }
        // the last event must reach the max
        assert!(ty >= 63.0, "tilt y {ty}");
    });
}

#[test]
fn tilt_fixed_points() {
    const TILT_MINIMUM: i32 = 0;
    const TILT_CENTER: i32 = 1;
    const TILT_MAXIMUM: i32 = 2;
    let params = Parameters::new().named_i32(
        "tilt",
        &[
            litest_named_i32!(TILT_MINIMUM, "minimum"),
            litest_named_i32!(TILT_CENTER, "center"),
            litest_named_i32!(TILT_MAXIMUM, "maximum"),
        ],
    );
    litest_for_each_device_params(
        LITEST_TABLET | LITEST_TILT,
        LITEST_ANY,
        &params,
        |dev, p| {
            let li = &dev.libinput;
            let a = axes(10.0, 0.0);

            // On devices with a range of [-N, M], make sure we calculate the hw zero position as zero and that the
            // respective min/max resolve to our (hardcoded) min/max degree values
            let abs = *dev
                .desc
                .borrow()
                .get_abs_info(ABS_TILT_X)
                .expect("ABS_TILT_X");
            if abs.minimum >= 0 {
                litest_not_applicable!();
            }

            // If the tablet reports physical resolutions we don't need to test them
            if abs.resolution != 0 {
                litest_not_applicable!();
            }

            // see tablet_fix_tilt()
            let is_adjusted = (absinfo_range(&abs) as i32) % 2 == 0;

            let (axis_value, expected) = match p.get_i32("tilt") {
                TILT_MINIMUM => (abs.minimum, -64.0),
                TILT_CENTER => (0, 0.0),
                TILT_MAXIMUM => (abs.maximum, 64.0),
                other => litest_abort_msg!("Invalid tilt testcase '{}'", other),
            };

            litest_drain_events(li);

            dev.with_event_frame(|| {
                dev.tablet_proximity_in(10.0, 10.0, Some(&a));
                dev.event(EV_ABS, ABS_TILT_X, axis_value);
                dev.event(EV_ABS, ABS_TILT_Y, axis_value);
            });

            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);

            let tx = libinput_event_tablet_tool_get_tilt_x(tev);
            let ty = libinput_event_tablet_tool_get_tilt_y(tev);
            litest_assert_double_eq!(tx, expected);
            if is_adjusted {
                assert!(ty >= expected - 1.0);
                assert!(ty < expected);
            } else {
                litest_assert_double_eq!(ty, expected);
            }
        },
    );
}

// ---------------------------------------------------------------------------------------------------------------
// button_up_on_delete, proximity range, bad distance events, tool name, ref, delayed serial, stylus buttons

#[test]
fn button_up_on_delete() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
    let mut evdev = Evdev::new();

    dev.tablet_proximity_in(10.0, 10.0, None);
    litest_drain_events(li);

    for code in BTN_LEFT..=BTN_TASK {
        if !dev.desc.borrow().has_event_code(EV_KEY, code) {
            continue;
        }

        evdev.enable_event_code(EV_KEY, code, None).unwrap();
        dev.event(EV_KEY, code, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
    }

    litest_drain_events(li);
    litest_device_destroy(dev);
    litest_dispatch(li);

    for code in BTN_LEFT..=BTN_TASK {
        if !evdev.has_event_code(EV_KEY, code) {
            continue;
        }

        litest_assert_tablet_button_event(li, u32::from(code), LibinputButtonState::Released);
    }

    litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
    litest_destroy_context(ctx);
}

/// The proximity-in of the `proximity_range_*` tests: the device sends BTN_TOOL_MOUSE instead of BTN_TOOL_PEN.
fn proximity_range_in(dev: &LitestDevice, axes: &[AxisReplacement]) {
    dev.with_event_frame(|| {
        dev.filter_event(EV_KEY, BTN_TOOL_PEN);
        dev.tablet_proximity_in(10.0, 10.0, Some(axes));
        dev.event(EV_KEY, BTN_TOOL_MOUSE, 1);
        dev.unfilter_event(EV_KEY, BTN_TOOL_PEN);
    });
}

/// The proximity-out of the `proximity_range_*` tests.
fn proximity_range_out(dev: &LitestDevice) {
    dev.with_event_frame(|| {
        dev.filter_event(EV_KEY, BTN_TOOL_PEN);
        dev.tablet_proximity_out();
        dev.event(EV_KEY, BTN_TOOL_MOUSE, 0);
        dev.unfilter_event(EV_KEY, BTN_TOOL_PEN);
    });
}

#[test]
fn proximity_range_enter() {
    litest_for_each_device(
        LITEST_TABLET | LITEST_DISTANCE | LITEST_TOOL_MOUSE,
        LITEST_ANY,
        |dev| {
            let li = &dev.libinput;
            let mut axes = [AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 90.0,
            }];

            litest_drain_events(li);

            proximity_range_in(dev, &axes);
            litest_assert_empty_queue(li);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 20.0);
            dev.tablet_motion(10.0, 10.0, Some(&axes));
            litest_dispatch(li);

            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 90.0);
            dev.tablet_motion(10.0, 10.0, Some(&axes));
            litest_dispatch(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

            proximity_range_out(dev);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn proximity_range_in_out() {
    litest_for_each_device(
        LITEST_TABLET | LITEST_DISTANCE | LITEST_TOOL_MOUSE,
        LITEST_ANY,
        |dev| {
            let li = &dev.libinput;
            let mut axes = [AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 20.0,
            }];

            litest_drain_events(li);

            proximity_range_in(dev, &axes);
            litest_dispatch(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 90.0);
            dev.tablet_motion(10.0, 10.0, Some(&axes));
            litest_dispatch(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

            dev.tablet_motion(30.0, 30.0, Some(&axes));
            litest_assert_empty_queue(li);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 20.0);
            dev.tablet_motion(10.0, 10.0, Some(&axes));
            litest_dispatch(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

            proximity_range_out(dev);
            litest_timeout_tablet_proxout(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn proximity_range_button_click() {
    litest_for_each_device(
        LITEST_TABLET | LITEST_DISTANCE | LITEST_TOOL_MOUSE,
        LITEST_ANY,
        |dev| {
            let li = &dev.libinput;
            let axes = [AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 90.0,
            }];

            litest_drain_events(li);

            proximity_range_in(dev, &axes);
            litest_drain_events(li);

            dev.event(EV_KEY, BTN_STYLUS, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            dev.event(EV_KEY, BTN_STYLUS, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            proximity_range_out(dev);
            litest_timeout_tablet_proxout(li);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn proximity_range_button_press() {
    litest_for_each_device(
        LITEST_TABLET | LITEST_DISTANCE | LITEST_TOOL_MOUSE,
        LITEST_ANY,
        |dev| {
            let li = &dev.libinput;
            let mut axes = [AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 20.0,
            }];

            proximity_range_in(dev, &axes);
            litest_drain_events(li);

            dev.event(EV_KEY, BTN_STYLUS, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Pressed,
            );

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 90.0);
            dev.tablet_motion(15.0, 15.0, Some(&axes));
            litest_dispatch(li);

            // expect fake button release
            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Released,
            );
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

            dev.event(EV_KEY, BTN_STYLUS, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            proximity_range_out(dev);
            litest_timeout_tablet_proxout(li);
            litest_assert_empty_queue(li);
        },
    );
}

#[test]
fn proximity_range_button_release() {
    litest_for_each_device(
        LITEST_TABLET | LITEST_DISTANCE | LITEST_TOOL_MOUSE,
        LITEST_ANY,
        |dev| {
            let li = &dev.libinput;
            let mut axes = [AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 90.0,
            }];

            proximity_range_in(dev, &axes);
            litest_drain_events(li);

            dev.event(EV_KEY, BTN_STYLUS, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_assert_empty_queue(li);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 20.0);
            dev.tablet_motion(15.0, 15.0, Some(&axes));
            litest_dispatch(li);

            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);
            // expect fake button press
            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Pressed,
            );
            litest_assert_empty_queue(li);

            dev.event(EV_KEY, BTN_STYLUS, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            litest_assert_tablet_button_event(
                li,
                u32::from(BTN_STYLUS),
                LibinputButtonState::Released,
            );

            proximity_range_out(dev);
            litest_timeout_tablet_proxout(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        },
    );
}

#[test]
fn bad_distance_events() {
    litest_for_each_device(LITEST_TABLET | LITEST_DISTANCE, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        dev.tablet_proximity_in(10.0, 10.0, Some(&[]));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        let (min, max) = {
            let desc = dev.desc.borrow();
            let absinfo = desc.get_abs_info(ABS_DISTANCE).expect("ABS_DISTANCE");
            (absinfo.minimum, absinfo.maximum)
        };

        dev.event(EV_ABS, ABS_DISTANCE, max);
        dev.event(EV_SYN, SYN_REPORT, 0);
        dev.event(EV_ABS, ABS_DISTANCE, min);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_assert_empty_queue(li);
    });
}

#[test]
fn tool_name() {
    let params = Parameters::new().named_i32(
        "tool_id",
        &[
            litest_named_i32!(0x823, "GripPen"),
            litest_named_i32!(0x4802, "ClassicPen"),
            litest_named_i32!(0x100902, "AirbrushPen"),
        ],
    );
    litest_with_device_params(DeviceType::WacomCintiqPro16Pen, &params, |dev, p| {
        let li = &dev.libinput;
        let tool_id = p.get_i32("tool_id");
        let axes = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_MISC,
                value: f64::from(tool_id),
            },
        ];

        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);

        let name = libinput_tablet_tool_get_name(&tool);

        // PORT: libwacom is not ported, so this is upstream's `#else` branch: no tool has a name.
        assert!(name.is_none());
    });
}

#[test]
fn tool_no_name() {
    litest_with_device(DeviceType::HuionTablet, |dev| {
        let li = &dev.libinput;
        let axes = axes(10.0, 0.0);

        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);

        let name = libinput_tablet_tool_get_name(&tool);
        assert!(name.is_none());
    });
}

#[test]
fn tool_ref() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_SERIAL, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);

        assert!(tool.valid());
        let tool2 = libinput_tablet_tool_ref(&tool);
        assert!(tool == tool2);
        drop(tool2);
        libinput_tablet_tool_unref(tool);
    });
}

#[test]
fn tool_delayed_serial() {
    litest_with_device(DeviceType::WacomHid4800Pen, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.event(EV_ABS, ABS_X, 4500);
        dev.event(EV_ABS, ABS_Y, 2000);
        dev.event(EV_MSC, MSC_SERIAL, 0);
        dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert_eq!(libinput_tablet_tool_get_serial(&tool), 0);
        drop(event);

        for x in (4500..8000).step_by(1000) {
            dev.event(EV_ABS, ABS_X, x);
            dev.event(EV_ABS, ABS_Y, 2000);
            dev.event(EV_MSC, MSC_SERIAL, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_drain_events(li);

        // Now send the serial
        dev.event(EV_ABS, ABS_X, 4500);
        dev.event(EV_ABS, ABS_Y, 2000);
        dev.event(EV_MSC, MSC_SERIAL, 1_234_566);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert_eq!(libinput_tablet_tool_get_serial(&tool), 0);
        drop(event);

        for x in (4500..8000).step_by(500) {
            dev.event(EV_ABS, ABS_X, x);
            dev.event(EV_ABS, ABS_Y, 2000);
            dev.event(EV_MSC, MSC_SERIAL, 1_234_566);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }

        while let Some(event) = libinput_get_event(li) {
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let tool = libinput_event_tablet_tool_get_tool(tev);
            assert_eq!(libinput_tablet_tool_get_serial(&tool), 0);
        }

        // Quirk: tool out event is a serial of 0
        dev.event(EV_ABS, ABS_X, 4500);
        dev.event(EV_ABS, ABS_Y, 2000);
        dev.event(EV_MSC, MSC_SERIAL, 0);
        dev.event(EV_KEY, BTN_TOOL_PEN, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert_eq!(libinput_tablet_tool_get_serial(&tool), 0);
    });
}

#[test]
fn tool_in_prox_before_start() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let axes = [
            AxisReplacement {
                evcode: ABS_DISTANCE,
                value: 10.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_X,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_TILT_Y,
                value: 0.0,
            },
        ];

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));

        // for simplicity, we create a new litest context
        let ctx = litest_create_context_sharing(&dev.context());
        let li = &ctx.li;
        litest_path_add_devnode(&ctx, dev.devnode());

        litest_drain_events_of_type(li, &[LibinputEventType::DeviceAdded]);

        litest_assert_empty_queue(li);

        dev.tablet_motion(10.0, 20.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        let serial = libinput_tablet_tool_get_serial(&tool);
        drop(event);

        litest_drain_events_of_type(li, &[LibinputEventType::TabletToolTip]);

        dev.tablet_motion(30.0, 40.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert_eq!(serial, libinput_tablet_tool_get_serial(&tool));
        drop(event);

        litest_assert_empty_queue(li);
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolButton);
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        let event = next(li);
        litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        drop(event);
        drop(tool);
        litest_destroy_context(ctx);
    });
}

#[test]
fn stylus_buttons() {
    litest_with_device(DeviceType::WacomCintiqPro16Pen, |dev| {
        let li = &dev.libinput;
        let stylus_buttons = [BTN_STYLUS, BTN_STYLUS2, BTN_STYLUS3];

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        dev.event(EV_ABS, ABS_MISC, 0x200); // 3-button stylus tool_id
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert!(tool.valid());
        let tool = libinput_tablet_tool_ref(&tool);
        drop(event);

        for code in stylus_buttons {
            dev.event(EV_KEY, code, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            dev.event(EV_KEY, code, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            litest_assert_tablet_button_event(li, u32::from(code), LibinputButtonState::Pressed);
            litest_assert_tablet_button_event(li, u32::from(code), LibinputButtonState::Released);
        }

        libinput_tablet_tool_unref(tool);
    });
}

// ---------------------------------------------------------------------------------------------------------------
// mouse, airbrush and art pen tools, rotation

/// `rotate_event`: sends a tilt that makes the mouse tool point to `angle_degrees` and returns the rotation.
fn rotate_event(dev: &LitestDevice, angle_degrees: i32) -> f64 {
    let li = &dev.libinput;
    let a = (f64::from(angle_degrees) - 90.0 - 175.0) / 180.0 * std::f64::consts::PI;

    let (tilt_center_x, tilt_center_y) = {
        let desc = dev.desc.borrow();
        let abs = desc.get_abs_info(ABS_TILT_X).expect("ABS_TILT_X");
        let cx = (absinfo_range(abs) / 2.0) as i32;
        let abs = desc.get_abs_info(ABS_TILT_Y).expect("ABS_TILT_Y");
        (cx, (absinfo_range(abs) / 2.0) as i32)
    };

    let x = (a.cos() * 20.0) as i32 + tilt_center_x;
    let y = (a.sin() * 20.0) as i32 + tilt_center_y;

    dev.event(EV_ABS, ABS_TILT_X, x);
    dev.event(EV_ABS, ABS_TILT_Y, y);
    dev.event(EV_SYN, SYN_REPORT, 0);
    litest_dispatch(li);

    let event = next(li);
    let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
    assert!(libinput_event_tablet_tool_rotation_has_changed(tev));
    let val = libinput_event_tablet_tool_get_rotation(tev);

    drop(event);
    litest_assert_empty_queue(li);

    val
}

fn mouse_tilt_axes() -> [AxisReplacement; 4] {
    [
        AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_TILT_X,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_TILT_Y,
            value: 0.0,
        },
    ]
}

#[test]
fn left_handed_mouse_rotation() {
    // PORT: upstream's body is `#ifdef HAVE_LIBWACOM`. Without libwacom every tablet can be left-handed, so the body
    // PORT: runs against the same behavior.
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let axes = mouse_tilt_axes();
        let mut old_val = 0.0;

        let status = libinput_device_config_left_handed_set(&dev.libinput_device(), 1);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        proximity_range_in(dev, &axes);

        litest_drain_events(li);

        // cos/sin are 90 degrees offset from the north-is-zero that libinput uses. 175 is the CCW offset in the mouse
        // HW
        for angle in (185..540).step_by(5) {
            let expected_angle = angle - 180;

            let val = rotate_event(dev, angle % 360);

            // rounding error galore, we can't test for anything more precise than these
            assert!(val < 360.0);
            assert!(val > old_val);
            assert!(val < f64::from(expected_angle + 5));

            old_val = val;
        }
    });
}

#[test]
fn left_handed_artpen_rotation() {
    // PORT: upstream's body is `#ifdef HAVE_LIBWACOM`; see left_handed_mouse_rotation.
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_Z) {
            litest_not_applicable!();
        }

        let status = libinput_device_config_left_handed_set(&dev.libinput_device(), 1);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        let abs = *dev.desc.borrow().get_abs_info(ABS_Z).expect("ABS_Z");
        let scale = absinfo_range(&abs) / 360.0;

        dev.event(EV_KEY, BTN_TOOL_BRUSH, 1);
        dev.event(EV_ABS, ABS_MISC, 0x804); // Art Pen
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);

        dev.event(EV_ABS, ABS_Z, abs.minimum);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_drain_events(li);

        for angle in (188..540).step_by(8) {
            let a = (f64::from(angle) * scale + f64::from(abs.minimum)) as i32;
            let expected_angle = angle - 180;

            dev.event(EV_ABS, ABS_Z, a);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(libinput_event_tablet_tool_rotation_has_changed(tev));
            let val = libinput_event_tablet_tool_get_rotation(tev);

            // artpen has a 90 deg offset cw
            assert_eq!(val.round() as i32, (expected_angle + 90) % 360);

            drop(event);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn mouse_tool() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_MOUSE, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_MOUSE, 1);
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert!(tool.valid());
        assert_eq!(
            libinput_tablet_tool_get_type(&tool),
            LibinputTabletToolType::Mouse
        );
    });
}

#[test]
fn mouse_buttons() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_MOUSE, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_MOUSE, 1);
        dev.event(EV_ABS, ABS_MISC, 0x806); // 5-button mouse tool_id
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert!(tool.valid());
        let tool = libinput_tablet_tool_ref(&tool);

        drop(event);

        for code in BTN_LEFT..=BTN_TASK {
            let has_button = dev.desc.borrow().has_event_code(EV_KEY, code);
            assert_eq!(
                has_button,
                libinput_tablet_tool_has_button(&tool, u32::from(code)) != 0
            );

            if !has_button {
                continue;
            }

            dev.event(EV_KEY, code, 1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            dev.event(EV_KEY, code, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            litest_assert_tablet_button_event(li, u32::from(code), LibinputButtonState::Pressed);
            litest_assert_tablet_button_event(li, u32::from(code), LibinputButtonState::Released);
        }

        libinput_tablet_tool_unref(tool);
    });
}

#[test]
fn mouse_rotation() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_MOUSE, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = mouse_tilt_axes();
        let mut old_val = 0.0;

        litest_drain_events(li);

        proximity_range_in(dev, &axes);

        litest_drain_events(li);

        // cos/sin are 90 degrees offset from the north-is-zero that libinput uses. 175 is the CCW offset in the mouse
        // HW
        for angle in (5..360).step_by(5) {
            let val = rotate_event(dev, angle);

            // rounding error galore, we can't test for anything more precise than these
            assert!(val < 360.0);
            assert!(val > old_val);
            assert!(val < f64::from(angle + 5));

            old_val = val;
        }
    });
}

#[test]
fn mouse_wheel() {
    litest_for_each_device(LITEST_TABLET | LITEST_TOOL_MOUSE, LITEST_WHEEL, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_REL, REL_WHEEL) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_MOUSE, 1);
        dev.event(EV_ABS, ABS_MISC, 0x806); // 5-button mouse tool_id
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert!(tool.valid());
        let tool = libinput_tablet_tool_ref(&tool);

        drop(event);

        assert!(libinput_tablet_tool_has_wheel(&tool) != 0);

        for _ in 0..3 {
            dev.event(EV_REL, REL_WHEEL, -1);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(libinput_event_tablet_tool_wheel_has_changed(tev));

            let val = libinput_event_tablet_tool_get_wheel_delta(tev);
            assert_eq!(val as i32, 15);

            let val = libinput_event_tablet_tool_get_wheel_delta_discrete(tev);
            assert_eq!(val as i32, 1);

            drop(event);

            litest_assert_empty_queue(li);
        }

        for i in 2..5 {
            // send  x/y events to make sure we reset the wheel
            let (range_x, range_y) = {
                let desc = dev.desc.borrow();
                (
                    absinfo_range(desc.get_abs_info(ABS_X).expect("ABS_X")),
                    absinfo_range(desc.get_abs_info(ABS_Y).expect("ABS_Y")),
                )
            };
            dev.event(EV_ABS, ABS_X, (range_x / f64::from(i)) as i32);
            dev.event(EV_ABS, ABS_Y, (range_y / f64::from(i)) as i32);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);

            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(!libinput_event_tablet_tool_wheel_has_changed(tev));

            let val = libinput_event_tablet_tool_get_wheel_delta(tev);
            assert_eq!(val as i32, 0);

            let val = libinput_event_tablet_tool_get_wheel_delta_discrete(tev);
            assert_eq!(val as i32, 0);

            drop(event);

            litest_assert_empty_queue(li);
        }

        libinput_tablet_tool_unref(tool);
    });
}

#[test]
fn airbrush_tool() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_AIRBRUSH) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_AIRBRUSH, 1);
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);

        assert!(tool.valid());
        assert_eq!(
            libinput_tablet_tool_get_type(&tool),
            LibinputTabletToolType::Airbrush
        );

        assert!(libinput_tablet_tool_has_slider(&tool) != 0);
    });
}

#[test]
fn airbrush_slider() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_KEY, BTN_TOOL_AIRBRUSH) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        let abs = *dev
            .desc
            .borrow()
            .get_abs_info(ABS_WHEEL)
            .expect("ABS_WHEEL");

        dev.event(EV_KEY, BTN_TOOL_AIRBRUSH, 1);
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);

        // start with non-zero
        dev.event(EV_ABS, ABS_WHEEL, 10);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_drain_events(li);

        for v in (abs.minimum..abs.maximum).step_by(8) {
            let expected = absinfo_normalize_value(&abs, v) * 2.0 - 1.0;
            dev.event(EV_ABS, ABS_WHEEL, v);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(libinput_event_tablet_tool_slider_has_changed(tev));
            let val = libinput_event_tablet_tool_get_slider_position(tev);

            litest_assert_double_eq!(val, expected);
            assert!(val >= -1.0);
            assert!(val <= 1.0);
            drop(event);
            litest_assert_empty_queue(li);
        }
    });
}

#[test]
fn artpen_tool() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_Z) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        dev.event(EV_ABS, ABS_MISC, 0x804); // Art Pen
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        assert!(tool.valid());
        assert_eq!(
            libinput_tablet_tool_get_type(&tool),
            LibinputTabletToolType::Pen
        );
        assert!(libinput_tablet_tool_has_rotation(&tool) != 0);
    });
}

#[test]
fn artpen_rotation() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_Z) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        let abs = *dev.desc.borrow().get_abs_info(ABS_Z).expect("ABS_Z");
        let scale = absinfo_range(&abs) / 360.0;

        dev.event(EV_KEY, BTN_TOOL_BRUSH, 1);
        dev.event(EV_ABS, ABS_MISC, 0x804); // Art Pen
        dev.event(EV_MSC, MSC_SERIAL, 1000);
        dev.event(EV_SYN, SYN_REPORT, 0);

        dev.event(EV_ABS, ABS_Z, abs.minimum);
        dev.event(EV_SYN, SYN_REPORT, 0);

        litest_drain_events(li);

        for angle in (8..360).step_by(8) {
            let a = (f64::from(angle) * scale + f64::from(abs.minimum)) as i32;

            dev.event(EV_ABS, ABS_Z, a);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(libinput_event_tablet_tool_rotation_has_changed(tev));
            let val = libinput_event_tablet_tool_get_rotation(tev);

            // artpen has a 90 deg offset cw
            assert_eq!(val.round() as i32, (angle + 90) % 360);

            drop(event);
            litest_assert_empty_queue(li);
        }
    });
}

// ---------------------------------------------------------------------------------------------------------------
// pressure/distance, calibration and area

#[test]
fn tablet_pressure_distance_exclusive() {
    litest_for_each_device(LITEST_TABLET | LITEST_DISTANCE, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(10.0, 0.0);

        dev.tablet_proximity_in(5.0, 50.0, Some(&axes));
        litest_drain_events(li);

        // We have 0.1% pressure above minimum threshold but we're still below the tip threshold
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 1.1);
        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);

        let pressure = libinput_event_tablet_tool_get_pressure(tev);
        let distance = libinput_event_tablet_tool_get_distance(tev);

        litest_assert_double_eq!(pressure, 0.001);
        litest_assert_double_eq!(distance, 0.0);
        drop(event);

        // We have pressure and we're above the tip threshold now
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 5.5);
        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);

        let pressure = libinput_event_tablet_tool_get_pressure(tev);
        let distance = libinput_event_tablet_tool_get_distance(tev);

        assert!(pressure > 0.0);
        litest_assert_double_eq!(distance, 0.0);
    });
}

fn device_has_calibration(dev: &LitestDevice) -> bool {
    let desc = dev.desc.borrow();
    if desc.has_property(INPUT_PROP_DIRECT) {
        return true;
    }

    // PORT: the `#ifdef HAVE_LIBWACOM` block that asks libwacom for the integration flags is not ported.
    desc.has_event_code(EV_KEY, BTN_TOOL_PEN) || desc.has_event_code(EV_KEY, BTN_STYLUS)
}

#[test]
fn tablet_calibration_has_matrix() {
    // The totem doesn't need calibration
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM | LITEST_PRECALIBRATED, |dev| {
        let d = &dev.libinput_device();
        let mut calibration: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

        let has_calibration = device_has_calibration(dev);

        let rc = libinput_device_config_calibration_has_matrix(d);
        assert_eq!(rc, i32::from(has_calibration));
        let rc = libinput_device_config_calibration_get_matrix(d, &mut calibration);
        assert_eq!(rc, 0);
        let rc = libinput_device_config_calibration_get_default_matrix(d, &mut calibration);
        assert_eq!(rc, 0);

        let status = libinput_device_config_calibration_set_matrix(d, &calibration);
        if has_calibration {
            assert_eq!(status, LibinputConfigStatus::Success);
        } else {
            assert_eq!(status, LibinputConfigStatus::Unsupported);
        }
    });
}

#[test]
fn tablet_calibration_set_matrix_delta() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM | LITEST_PRECALIBRATED, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let calibration: [f32; 6] = [0.5, 0.0, 0.0, 0.0, 0.5, 0.0];
        let axes = axes(0.0, 10.0);

        if !device_has_calibration(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        dev.tablet_proximity_in(100.0, 100.0, Some(&axes));
        dev.tablet_tip_down(100.0, 100.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let x = libinput_event_tablet_tool_get_x(tablet_event);
        let y = libinput_event_tablet_tool_get_y(tablet_event);
        drop(event);

        let event = next(li);
        litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        drop(event);

        dev.tablet_motion(80.0, 80.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);

        let dx = libinput_event_tablet_tool_get_x(tablet_event) - x;
        let dy = libinput_event_tablet_tool_get_y(tablet_event) - y;
        drop(event);
        dev.tablet_tip_up(80.0, 80.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_wait_for_event_of_type(li, &[LibinputEventType::TabletToolProximity]);
        litest_drain_events(li);

        let status = libinput_device_config_calibration_set_matrix(d, &calibration);
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.tablet_proximity_in(100.0, 100.0, Some(&axes));
        dev.tablet_tip_down(100.0, 100.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let x = libinput_event_tablet_tool_get_x(tablet_event);
        let y = libinput_event_tablet_tool_get_y(tablet_event);
        drop(event);

        let event = next(li);
        litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        drop(event);

        dev.tablet_motion(80.0, 80.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);

        let mdx = libinput_event_tablet_tool_get_x(tablet_event) - x;
        let mdy = libinput_event_tablet_tool_get_y(tablet_event) - y;
        drop(event);
        litest_drain_events(li);

        assert!(dx > mdx * 2.0 - 1.0);
        assert!(dx < mdx * 2.0 + 1.0);
        assert!(dy > mdy * 2.0 - 1.0);
        assert!(dy < mdy * 2.0 + 1.0);
    });
}

#[test]
fn tablet_calibration_set_matrix() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM | LITEST_PRECALIBRATED, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let mut calibration: [f32; 6] = [0.5, 0.0, 0.0, 0.0, 1.0, 0.0];
        let axes = axes(10.0, 0.0);

        if !device_has_calibration(dev) {
            litest_not_applicable!();
        }

        litest_drain_events(li);

        let status = libinput_device_config_calibration_set_matrix(d, &calibration);
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.tablet_proximity_in(100.0, 100.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let x = libinput_event_tablet_tool_get_x_transformed(tablet_event, 100);
        let y = libinput_event_tablet_tool_get_y_transformed(tablet_event, 100);
        drop(event);

        assert!(x > 49.0);
        assert!(x < 51.0);
        assert!(y > 99.0);
        assert!(y < 100.0);

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_wait_for_event_of_type(li, &[LibinputEventType::TabletToolProximity]);
        litest_wait_for_event_of_type(li, &[LibinputEventType::TabletToolProximity]);
        litest_drain_events(li);

        calibration[0] = 1.0;
        calibration[4] = 0.5;
        let status = libinput_device_config_calibration_set_matrix(d, &calibration);
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.tablet_proximity_in(100.0, 100.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tablet_event = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let x = libinput_event_tablet_tool_get_x_transformed(tablet_event, 100);
        let y = libinput_event_tablet_tool_get_y_transformed(tablet_event, 100);
        drop(event);

        assert!(x > 99.0);
        assert!(x < 100.0);
        assert!(y > 49.0);
        assert!(y < 51.0);

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
    });
}

#[test]
fn tablet_area_has_rectangle() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();

        let has_area = !dev.desc.borrow().has_property(INPUT_PROP_DIRECT);

        let rc = libinput_device_config_area_has_rectangle(d);
        assert_eq!(rc, i32::from(has_area));
        let rect = libinput_device_config_area_get_rectangle(d);
        litest_assert_double_eq!(rect.x1, 0.0);
        litest_assert_double_eq!(rect.y1, 0.0);
        litest_assert_double_eq!(rect.x2, 1.0);
        litest_assert_double_eq!(rect.y2, 1.0);

        let rect = libinput_device_config_area_get_default_rectangle(d);
        litest_assert_double_eq!(rect.x1, 0.0);
        litest_assert_double_eq!(rect.y1, 0.0);
        litest_assert_double_eq!(rect.x2, 1.0);
        litest_assert_double_eq!(rect.y2, 1.0);

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        if has_area {
            assert_eq!(status, LibinputConfigStatus::Success);
        } else {
            assert_eq!(status, LibinputConfigStatus::Unsupported);
        }
    });
}

#[test]
fn tablet_area_set_rectangle_invalid() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let d = &dev.libinput_device();

        let has_area = !dev.desc.borrow().has_property(INPUT_PROP_DIRECT);
        if !has_area {
            litest_not_applicable!();
        }

        let rects = [
            (1.0, 0.9, 0.0, 1.0),
            (0.9, 1.0, 1.0, 0.9),
            (0.9, 0.9, 0.9, 1.0),
            (0.9, 1.0, 0.9, 0.9),
            (0.9, 1.5, 0.0, 1.0),
            (0.0, 1.0, 0.9, 1.4),
        ];
        for (x1, x2, y1, y2) in rects {
            let rect = LibinputConfigAreaRectangle { x1, y1, x2, y2 };
            let rc = libinput_device_config_area_set_rectangle(d, &rect);
            assert_eq!(rc, LibinputConfigStatus::Invalid);
        }
    });
}

/// `get_tool_xy`
fn get_tool_xy(li: &Libinput) -> (f64, f64) {
    let event = libinput_get_event(li).expect("an event is queued");

    let tev = match libinput_event_get_type(&event) {
        LibinputEventType::TabletToolAxis => {
            litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis)
        }
        LibinputEventType::TabletToolProximity => {
            litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity)
        }
        _ => panic!("unexpected event type"),
    };

    (
        libinput_event_tablet_tool_get_x_transformed(tev, 100),
        libinput_event_tablet_tool_get_y_transformed(tev, 100),
    )
}

#[test]
fn tablet_area_set_rectangle() {
    let params = Parameters::new()
        .string("axis", &["vertical", "horizontal"])
        .string("direction", &["down", "up"]);
    litest_for_each_device_params(LITEST_TABLET, LITEST_ANY, &params, |dev, p| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let mut axes = axes(10.0, 0.0);

        let use_vertical = p.get_string("axis") == "vertical";
        let direction: i32 = if p.get_string("direction") == "down" {
            1
        } else {
            -1
        };

        if dev.desc.borrow().has_property(INPUT_PROP_DIRECT) {
            litest_not_applicable!();
        }

        let rect = if use_vertical {
            LibinputConfigAreaRectangle {
                x1: 0.25,
                y1: 0.0,
                x2: 0.75,
                y2: 1.0,
            }
        } else {
            LibinputConfigAreaRectangle {
                x1: 0.0,
                y1: 0.25,
                x2: 1.0,
                y2: 0.75,
            }
        };
        // (scaled, unscaled): picks the axis of the pair that the area shrinks
        let pick = |x: f64, y: f64| if use_vertical { (x, y) } else { (y, x) };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        // move from the center out
        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        litest_dispatch(li);
        let (x, y) = get_tool_xy(li);
        let (scaled, unscaled) = pick(x, y);
        litest_assert_double_eq_epsilon!(scaled, 50.0, 2);
        litest_assert_double_eq_epsilon!(unscaled, 50.0, 2);

        let mut i: i32 = 50;
        while i > 0 && i <= 100 {
            let fi = f64::from(i);
            // Negate any smoothing
            dev.tablet_motion(fi, fi, Some(&axes));
            dev.tablet_motion(fi - 1.0, fi, Some(&axes));
            dev.tablet_motion(fi, fi - 1.0, Some(&axes));
            litest_drain_events(li);

            dev.tablet_motion(fi, fi, Some(&axes));
            litest_dispatch(li);
            let (x, y) = get_tool_xy(li);
            let (scaled, unscaled) = pick(x, y);
            if i <= 25 {
                litest_assert_double_eq!(scaled, 0.0);
            } else if i > 75 {
                litest_assert_double_eq_epsilon!(scaled, 100.0, 1);
            } else {
                litest_assert_double_eq_epsilon!(scaled, f64::from((i - 25) * 2), 1);
            }
            litest_assert_double_eq_epsilon!(unscaled, fi, 2);
            i += 5 * direction;
        }

        let final_stop = f64::from(i).clamp(0.0, 100.0);
        // Push through any smoothing
        dev.tablet_motion(final_stop, final_stop, Some(&axes));
        dev.tablet_motion(final_stop, final_stop, Some(&axes));
        litest_dispatch(li);
        litest_drain_events(li);

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        let (x, y) = get_tool_xy(li);
        litest_assert_double_eq_epsilon!(x, final_stop, 1);
        litest_assert_double_eq_epsilon!(y, final_stop, 1);
        let _ = &mut axes;
    });
}

#[test]
fn tablet_area_set_rectangle_move_outside() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let mut axes = axes(10.0, 0.0);

        if dev.desc.borrow().has_property(INPUT_PROP_DIRECT) {
            litest_not_applicable!();
        }

        let rect = LibinputConfigAreaRectangle {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        // move in/out of prox outside the area
        dev.tablet_proximity_in(5.0, 5.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);

        let mut x = 5.0;
        let mut y = 5.0;
        // Move around the area - since we stay outside the area expect no events
        dev.tablet_proximity_in(x, y, Some(&axes));
        litest_dispatch(li);
        while x < 90.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            x += 5.0;
        }
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
        dev.tablet_tip_down(x, y, Some(&axes));
        while y < 90.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            y += 5.0;
        }
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(x, y, Some(&axes));
        while x > 5.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            x -= 5.0;
        }
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
        dev.tablet_tip_down(x, y, Some(&axes));
        while y > 5.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            y -= 5.0;
        }
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(x, y, Some(&axes));

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tablet_area_set_rectangle_move_outside_to_inside() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let mut axes = axes(10.0, 0.0);

        if dev.desc.borrow().has_property(INPUT_PROP_DIRECT) {
            litest_not_applicable!();
        }

        let rect = LibinputConfigAreaRectangle {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        let mut x = 5.0;
        let mut y = 50.0;
        // Move into the center of the area - since we started outside the area expect no events
        dev.tablet_proximity_in(x, y, Some(&axes));
        litest_dispatch(li);
        while x < 50.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            x += 5.0;
        }
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
        dev.tablet_tip_down(x, y, Some(&axes));
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(x, y, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);

        y = 5.0;
        x = 50.0;
        dev.tablet_proximity_in(x, y, Some(&axes));
        while y < 50.0 {
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            litest_assert_empty_queue(li);
            y += 5.0;
        }
        dev.button_click(BTN_STYLUS, true);
        dev.button_click(BTN_STYLUS, false);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
        dev.tablet_tip_down(x, y, Some(&axes));
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(x, y, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);
    });
}

#[test]
fn tablet_area_set_rectangle_move_in_margin() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let axes = axes(10.0, 0.0);

        if dev.desc.borrow().has_property(INPUT_PROP_DIRECT) {
            litest_not_applicable!();
        }

        let rect = LibinputConfigAreaRectangle {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        // move in/out of prox outside the area but within the margin
        dev.tablet_proximity_in(24.0, 24.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
        let x = libinput_event_tablet_tool_get_x(tev);
        let y = libinput_event_tablet_tool_get_y(tev);
        litest_assert_double_eq!(x, 0.0);
        litest_assert_double_eq!(y, 0.0);
        drop(ev);
        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::Out);
        let x = libinput_event_tablet_tool_get_x(tev);
        let y = libinput_event_tablet_tool_get_y(tev);
        litest_assert_double_eq!(x, 0.0);
        litest_assert_double_eq!(y, 0.0);
    });
}

#[test]
fn tablet_area_set_rectangle_while_outside() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let d = &dev.libinput_device();
        let axes = axes(10.0, 0.0);

        if dev.desc.borrow().has_property(INPUT_PROP_DIRECT) {
            litest_not_applicable!();
        }

        litest_checkpoint!("Set tablet area");
        let rect = LibinputConfigAreaRectangle {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_drain_events(li);

        litest_checkpoint!("Proximity in + out outside tablet area");
        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_assert_empty_queue(li);
        litest_dispatch(li);

        litest_checkpoint!("Update tablet area");
        let rect = LibinputConfigAreaRectangle {
            x1: 0.05,
            y1: 0.05,
            x2: 0.95,
            y2: 0.95,
        };

        let status = libinput_device_config_area_set_rectangle(d, &rect);
        assert_eq!(status, LibinputConfigStatus::Success);

        litest_checkpoint!("Proximity in + out inside tablet area");
        dev.tablet_proximity_in(11.0, 11.0, Some(&axes));
        dev.tablet_motion(12.0, 12.0, Some(&axes));
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::In);
        let x = libinput_event_tablet_tool_get_x_transformed(tev, 100);
        let y = libinput_event_tablet_tool_get_y_transformed(tev, 100);
        assert!(x > 6.0); // somewhere around 6%, precise number doesn't matter
        assert!(y > 6.0);
        drop(ev);

        let ev = next(li);
        let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolAxis);
        let x = libinput_event_tablet_tool_get_x_transformed(tev, 100);
        let y = libinput_event_tablet_tool_get_y_transformed(tev, 100);
        assert!(x > 6.0);
        assert!(y > 6.0);
        drop(ev);

        let ev = next(li);
        let tev = litest_is_proximity_event(&ev, LibinputTabletToolProximityState::Out);
        let x = libinput_event_tablet_tool_get_x_transformed(tev, 100);
        let y = libinput_event_tablet_tool_get_y_transformed(tev, 100);
        assert!(x > 6.0);
        assert!(y > 6.0);
    });
}

// ---------------------------------------------------------------------------------------------------------------
// pressure offset and pressure configuration

/// The devices of the `litest_add_for_device(tablet_pressure_*, ...)` registrations that test the offset detection with
/// distance (the Intuos5) and without (the HID4800).
const PRESSURE_OFFSET_DEVICES: [DeviceType; 2] =
    [DeviceType::WacomIntuos5Pen, DeviceType::WacomHid4800Pen];

#[test]
fn tablet_pressure_offset_set() {
    for which in PRESSURE_OFFSET_DEVICES {
        litest_with_device(which, |dev| {
            let li = &dev.libinput;
            let mut axes = axes(70.0, 20.0);

            litest_drain_events(li);

            if !dev.desc.borrow().has_event_code(EV_ABS, ABS_DISTANCE) {
                // First two prox ins won't do anything, coming with 10% should give us ~10% pressure
                for _ in 0..2 {
                    dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
                    litest_dispatch(li);

                    assert_pressure(li, LibinputEventType::TabletToolProximity, 0.20);
                    assert_pressure(li, LibinputEventType::TabletToolTip, 0.20);
                    dev.tablet_proximity_out();
                    litest_timeout_tablet_proxout(li);
                    litest_drain_events(li);
                }
            }

            // This activates the pressure offset
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            litest_drain_events(li);

            // Put the pen down, with a pressure high enough to meet the new offset
            litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 26.0);

            // Tablet motion above threshold should trigger axis + tip down. Use the litest motion helper here to
            // avoid false positives caused by BTN_TOUCH
            dev.tablet_motion(70.0, 70.0, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
            drop(event);

            // Reduce pressure to just a tick over the offset, otherwise we get the tip up event again
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 20.1);
            dev.tablet_motion(70.0, 70.0, Some(&axes));
            litest_dispatch(li);

            // we can't actually get a real 0.0 because that would trigger a tip up. but it's close enough to zero.
            assert_pressure(li, LibinputEventType::TabletToolAxis, 0.01);
            litest_drain_events(li);

            litest_axis_set_value(&mut axes, ABS_PRESSURE, 21.0);
            dev.tablet_motion(70.0, 70.0, Some(&axes));

            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolAxis, 0.015);

            // Make sure we can reach the upper range too
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 100.0);
            dev.tablet_motion(70.0, 70.0, Some(&axes));

            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolAxis, 1.0);

            // Tablet motion at offset should trigger tip up. Use the litest motion helper here to avoid false
            // positives caused by BTN_TOUCH
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 20.0);
            dev.tablet_motion(71.0, 71.0, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        });
    }
}

#[test]
fn tablet_pressure_offset_decrease() {
    for which in PRESSURE_OFFSET_DEVICES {
        litest_with_device(which, |dev| {
            let li = &dev.libinput;
            let mut axes = axes(70.0, 20.0);

            // offset 20 on prox in
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            // offset 15 on prox in - this one is so we trigger on the next prox in for the no-distance tablets
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 15.0);
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            // a reduced pressure value must reduce the offset
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 10.0);
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolProximity, 0.0);
            litest_drain_events(li);

            // trigger the pressure threshold
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 15.0);
            dev.tablet_tip_down(70.0, 70.0, Some(&axes));
            litest_dispatch(li);

            // offset 10 + lower threshold of ~1% of original range, value 15 is 5% over original range but with the
            // above taken into account it's closer to 5% into the remaining effective 89% range
            assert_pressure(li, LibinputEventType::TabletToolTip, 0.05);

            // a reduced pressure value during motion events must reduce the offset - here back down to 5%.
            // FIXME: this causes a tip up event which is a bug but working around this is more effort than it's worth
            // for what should be quite a niche case.
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 5.0);
            dev.tablet_motion(75.0, 75.0, Some(&axes));
            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolTip, 0.0);
            litest_drain_events(li);

            // back to 10% should now give us 5% pressure because we reduced the offset
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 10.0);
            dev.tablet_motion(75.0, 75.0, Some(&axes));
            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolTip, 0.05);
            litest_drain_events(li);
        });
    }
}

#[test]
fn tablet_pressure_offset_increase() {
    for which in PRESSURE_OFFSET_DEVICES {
        litest_with_device(which, |dev| {
            let li = &dev.libinput;
            let mut axes = axes(70.0, 20.0);

            // offset 20 on first prox in
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_proximity_out();
            litest_dispatch(li);
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            // offset 25 on second prox in - must not change the offset
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 25.0);
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            // offset 30 on third prox in - must not change the offset
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            litest_drain_events(li);

            litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 31.0);
            dev.tablet_tip_down(70.0, 70.0, Some(&axes));
            litest_dispatch(li);
            litest_drain_events(li);

            litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
            dev.tablet_motion(70.0, 70.0, Some(&axes));
            litest_dispatch(li);

            // offset 20 + lower threshold of 1% of original range, value 30 is 5% over original range but with the
            // above taken into account it's closer to 12% into the remaining effective 79% range
            assert_pressure(li, LibinputEventType::TabletToolAxis, 0.12);

            litest_drain_events(li);

            litest_axis_set_value(&mut axes, ABS_PRESSURE, 20.0);
            dev.tablet_motion(70.0, 70.0, Some(&axes));
            litest_dispatch(li);

            assert_pressure(li, LibinputEventType::TabletToolTip, 0.0);
        });
    }
}

#[test]
fn tablet_pressure_offset_exceed_threshold() {
    for which in PRESSURE_OFFSET_DEVICES {
        litest_with_device(which, |dev| {
            let li = &dev.libinput;
            let axes = axes(70.0, 60.0);

            // Tablet without distance: offset takes effect on third prox-in
            if !dev.desc.borrow().has_event_code(EV_ABS, ABS_DISTANCE) {
                for _ in 0..2 {
                    dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
                    dev.tablet_proximity_out();
                    litest_timeout_tablet_proxout(li);
                }
            }

            litest_drain_events(li);

            let warning_triggered = Rc::new(Cell::new(0));
            let counter = warning_triggered.clone();
            libinput_log_set_handler(
                li,
                Some(Rc::new(
                    move |_li: &Libinput, priority: LibinputLogPriority, msg: &str| {
                        if priority == LibinputLogPriority::Error
                            && msg.contains("pressure offset greater")
                        {
                            counter.set(counter.get() + 1);
                        }
                    },
                )),
            );
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            litest_dispatch(li);
            assert_pressure(li, LibinputEventType::TabletToolProximity, 0.60);

            assert_eq!(warning_triggered.get(), 1);
            litest_restore_log_handler(li);
        });
    }
}

#[test]
fn tablet_pressure_offset_none_for_zero_distance() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let axes = axes(0.0, 20.0);

        litest_drain_events(li);

        // we're going straight to touch on proximity, make sure we don't offset the pressure here
        dev.with_event_frame(|| {
            dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
            dev.tablet_tip_down(5.0, 100.0, Some(&axes));
        });
        litest_dispatch(li);

        assert_pressure(li, LibinputEventType::TabletToolProximity, 0.20);
    });
}

#[test]
fn tablet_pressure_offset_none_for_small_distance() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(20.0, 20.0);

        // stylus too close to the tablet on the proximity in, ignore any pressure offset
        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 21.0);
        dev.tablet_tip_down(70.0, 70.0, Some(&axes));
        litest_drain_events(li);

        litest_axis_set_value(&mut axes, ABS_PRESSURE, 20.0);
        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        assert_pressure(li, LibinputEventType::TabletToolAxis, 0.20);
    });
}

#[test]
fn tablet_pressure_config() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let axes = axes(0.0, 10.0);
        let has_pressure = dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE);

        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);

        assert_eq!(
            i32::from(has_pressure),
            libinput_tablet_tool_config_pressure_range_is_available(&tool)
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_minimum(&tool),
            0.0
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_maximum(&tool),
            1.0
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_default_minimum(&tool),
            0.0
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_default_maximum(&tool),
            1.0
        );

        if !has_pressure {
            assert_eq!(
                libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 1.0),
                LibinputConfigStatus::Unsupported
            );
            return;
        }

        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 1.0),
            LibinputConfigStatus::Success
        );
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.2, 0.5),
            LibinputConfigStatus::Success
        );
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, -0.1, 1.0),
            LibinputConfigStatus::Invalid
        );
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 0.0),
            LibinputConfigStatus::Invalid
        );
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 1.0, 1.0),
            LibinputConfigStatus::Invalid
        );
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 1.1),
            LibinputConfigStatus::Invalid
        );

        // The last successful one
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_minimum(&tool),
            0.2
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_maximum(&tool),
            0.5
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_default_minimum(&tool),
            0.0
        );
        litest_assert_double_eq!(
            libinput_tablet_tool_config_pressure_range_get_default_maximum(&tool),
            1.0
        );
    });
}

#[test]
fn tablet_pressure_config_set_minimum() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(0.0, 10.0);

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            litest_not_applicable!();
        }

        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        let p = libinput_event_tablet_tool_get_pressure(tev);
        assert!(p > 0.0);
        let old_pressure = p;

        assert!(libinput_tablet_tool_config_pressure_range_is_available(&tool) != 0);
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.4, 1.0),
            LibinputConfigStatus::Success
        );
        drop(event);

        // config doesn't take effect until we're out of prox
        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            litest_assert_double_eq!(p, old_pressure);
        }

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // 10% hw value is below our thresholds, so logical zero
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 10.0);
        dev.tablet_proximity_in(70.0, 70.0, Some(&axes));
        litest_drain_events(li);

        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            litest_assert_double_eq!(p, 0.00);
        }

        // 50% hw value mapped into a reduced range of 60% from hw range, plus the 1% minimum offset, so our output
        // pressure is actually ~15%
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 50.0);
        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        let p = libinput_event_tablet_tool_get_pressure(tev);
        assert!(p > 0.15);
        assert!(p <= 0.16);
        drop(event);

        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            assert!(p >= 0.15);
            assert!(p <= 0.16);
        }
    });
}

#[test]
fn tablet_pressure_config_set_maximum() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(0.0, 10.0);

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            litest_not_applicable!();
        }

        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        let p = libinput_event_tablet_tool_get_pressure(tev);
        assert!(p > 0.0);
        let old_pressure = p;

        assert!(libinput_tablet_tool_config_pressure_range_is_available(&tool) != 0);
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 0.6),
            LibinputConfigStatus::Success
        );
        drop(event);

        // config doesn't take effect until we're out of prox
        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            litest_assert_double_eq!(p, old_pressure);
        }

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);

        litest_axis_set_value(&mut axes, ABS_PRESSURE, 10.0);
        dev.tablet_proximity_in(70.0, 70.0, Some(&axes));
        litest_drain_events(li);

        // 10% hw value mapped into a reduced range of 60% from hw range, plus the 1% minimum offset so our output
        // pressure is actually ~15%
        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            assert!(p >= 0.15);
            assert!(p <= 0.16);
            assert!(p > old_pressure);
        }

        // 50% hw value mapped into a reduced range of 60% from hw range, plus the 1% minimum offset, so our output
        // pressure is actually ~83%
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 50.0);

        for pos in 71..80 {
            dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            assert!(p >= 0.82);
            assert!(p <= 0.84);
        }

        for hwp in (60..100).step_by(10) {
            litest_axis_set_value(&mut axes, ABS_PRESSURE, f64::from(hwp));

            for pos in 71..80 {
                dev.tablet_motion(f64::from(pos), f64::from(pos), Some(&axes));
                litest_dispatch(li);
                let event = next(li);
                let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
                let p = libinput_event_tablet_tool_get_pressure(tev);
                litest_assert_double_eq!(p, 1.0);
            }
        }
    });
}

#[test]
fn tablet_pressure_config_set_range() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(0.0, 10.0);

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            litest_not_applicable!();
        }

        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let tool = libinput_event_tablet_tool_get_tool(tev);
        let p = libinput_event_tablet_tool_get_pressure(tev);
        assert!(p > 0.0);
        let old_pressure = p;

        assert!(libinput_tablet_tool_config_pressure_range_is_available(&tool) != 0);
        assert_eq!(
            libinput_tablet_tool_config_pressure_range_set(&tool, 0.4, 0.6),
            LibinputConfigStatus::Success
        );
        drop(event);

        // config doesn't take effect until we're out of prox
        for i in 71..80 {
            dev.tablet_motion(f64::from(i), f64::from(i), Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            litest_assert_double_eq!(p, old_pressure);
        }

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        dev.tablet_proximity_in(70.0, 70.0, Some(&axes));
        litest_drain_events(li);

        let mut pressure = 0.0;
        let mut i = 71.0;
        while pressure <= 100.0 {
            litest_axis_set_value(&mut axes, ABS_PRESSURE, pressure);
            dev.tablet_motion(i, i, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = if libinput_event_get_type(&event) == LibinputEventType::TabletToolAxis {
                litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis)
            } else {
                litest_is_tablet_event(&event, LibinputEventType::TabletToolTip)
            };
            let p = libinput_event_tablet_tool_get_pressure(tev);
            if pressure <= 40.0 {
                litest_assert_double_eq!(p, 0.0);
            } else if pressure >= 60.0 {
                litest_assert_double_eq!(p, 1.0);
            } else {
                assert!(p >= (pressure - 1.0 - 40.0) / 20.0);
                assert!(p <= (pressure - 40.0) / 20.0);
            }
            pressure += 5.0;
            i += 0.2;
        }
    });
}

#[test]
fn tablet_pressure_config_resets_offset() {
    litest_for_each_device(LITEST_TABLET, LITEST_TOTEM, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(70.0, 70.0); // high pressure offset

        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            litest_not_applicable!();
        }

        dev.tablet_proximity_in(5.0, 100.0, Some(&axes));
        litest_drain_events(li);
        litest_dispatch(li);

        dev.tablet_motion(70.0, 70.0, Some(&axes));
        litest_dispatch(li);

        {
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let tool = libinput_event_tablet_tool_get_tool(tev);

            assert!(libinput_tablet_tool_config_pressure_range_is_available(&tool) != 0);
            assert_eq!(
                libinput_tablet_tool_config_pressure_range_set(&tool, 0.01, 0.99),
                LibinputConfigStatus::Success
            );
        }

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // Config should be applied on prox in
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 71.0);
        dev.tablet_proximity_in(72.0, 72.0, Some(&axes));
        litest_drain_events(li);
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // Two prox in/out cycles to get past the heuristics on devices without ABS_DISTANCE
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 72.0);
        dev.tablet_proximity_in(75.0, 75.0, Some(&axes));
        litest_drain_events(li);
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        let mut pressure = 10.0;
        let mut i = 71.0;
        while pressure <= 25.0 {
            litest_log_group!(format!("Prox in/out with pressure {pressure:.0}") => {
                litest_axis_set_value(&mut axes, ABS_PRESSURE, pressure);
                dev.tablet_proximity_in(i, i, Some(&axes));
                litest_dispatch(li);

                let event = next(li);
                let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
                let p = libinput_event_tablet_tool_get_pressure(tev);
                // checking if >5% is good enough here, it'd be zero if the 70% threshold were locked in
                assert!(p > 0.05);

                dev.tablet_proximity_out();
                litest_timeout_tablet_proxout(li);
                litest_drain_events(li);
            });
            pressure += 5.0;
            i += 0.2;
        }
    });
}

#[test]
fn tablet_pressure_config_01_does_not_reset_offset() {
    litest_with_device(DeviceType::WacomHid4800Pen, |dev| {
        let li = &dev.libinput;
        let mut axes = [AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 20.0,
        }]; // high pressure offset

        // test is only run for specific devices because some of our test devices write ABS_PRESSURE 0 events on prox
        // out and that changes the test outcomes.
        if !dev.desc.borrow().has_event_code(EV_ABS, ABS_PRESSURE) {
            litest_not_applicable!();
        }

        if dev.desc.borrow().has_event_code(EV_ABS, ABS_DISTANCE) {
            litest_not_applicable!();
        }

        litest_drain_events(li); // Drain potential tip event

        dev.tablet_proximity_in(68.0, 68.0, Some(&axes));
        litest_dispatch(li);
        {
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
            let tool = libinput_event_tablet_tool_get_tool(tev);

            assert!(libinput_tablet_tool_config_pressure_range_is_available(&tool) != 0);
            assert_eq!(
                libinput_tablet_tool_config_pressure_range_set(&tool, 0.0, 1.0),
                LibinputConfigStatus::Success
            );
        }

        // Drain potential tip event.
        litest_drain_events(li);

        // No motion events here, that might change the offset!

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        litest_checkpoint!("second prox in");
        // Config should be applied on prox in
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 31.0);
        dev.tablet_proximity_in(72.0, 72.0, Some(&axes));
        litest_drain_events(li);
        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        litest_drain_events(li);

        // Two prox in/out cycles to finalize heuristics
        litest_with_logcapture(li, |capture| {
            libinput_log_set_priority(li, LibinputLogPriority::Info);
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 32.0);
            dev.tablet_proximity_in(75.0, 75.0, Some(&axes));
            litest_drain_events(li);
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            // Full message is "Pressure offset detected of n% detected on tool pen"
            litest_assert_strv_substring(&capture.infos(), "detected on tool pen");
        });

        litest_log_group!("Expecting pressure with offset factored in" => {
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 25.0);
            dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
            litest_dispatch(li);

            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            // Pressure 25%, base offset of 20% so we should get 5% plus the 1% we use anyway
            assert!(p >= 0.05);
            assert!(p <= 0.07);

            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);
        });

        litest_log_group!("Expecting low pressure to reduce offset" => {
            // Because we didn't configure the range, we expect lower pressure to reduce the offset
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 5.0);
            dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
            litest_dispatch(li);

            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
            let p = libinput_event_tablet_tool_get_pressure(tev);
            litest_assert_double_eq!(p, 0.00);

            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);
        });
    });
}

#[test]
fn tablet_pressure_across_multiple_tablets() {
    let params = Parameters::new()
        .bool("8k-to-1k")
        .bool("with-range")
        .bool("with-second-range");
    litest_with_device_params(DeviceType::WacomCintiq12wxPen, &params, |cintiq12wx, p| {
        let li = &cintiq12wx.libinput;

        let mobilestudio =
            litest_add_device(&cintiq12wx.context(), DeviceType::WacomCintiqPro16Pen);

        let direction = p.get_bool("8k-to-1k");
        let (first, second) = if direction {
            (&mobilestudio, cintiq12wx)
        } else {
            (cintiq12wx, &mobilestudio)
        };

        let with_range = p.get_bool("with-range");
        let with_second_range = p.get_bool("with-second-range");

        let mut axes = axes(20.0, 0.0);

        let mut have_cintiq12wx = false;
        let mut have_mobilestudio = false;

        litest_dispatch(li);

        while !have_cintiq12wx || !have_mobilestudio {
            litest_wait_for_event_of_type(li, &[LibinputEventType::DeviceAdded]);
            let ev = next(li);
            litest_assert_event_type(&ev, LibinputEventType::DeviceAdded);
            if libinput_event_get_device(&ev) == cintiq12wx.libinput_device() {
                have_cintiq12wx = true;
            }
            if libinput_event_get_device(&ev) == mobilestudio.libinput_device() {
                have_mobilestudio = true;
            }
            litest_checkpoint!(
                "Have Cintiq 12WX: {},  MobileStudio: {}",
                have_cintiq12wx,
                have_mobilestudio
            );
            litest_dispatch(li);
        }

        litest_drain_events(li);

        litest_mark_test_start!();

        let mut tool: Sp<LibinputTabletTool> = Sp::null();
        if with_range {
            litest_log_group!(format!("Prox in/out on {} to apply pressure range to tool", libinput_device_get_name(&first.libinput_device())) => {
                first.tablet_proximity_in(50.0, 50.0, Some(&axes));
                litest_dispatch(li);

                let ev = next(li);
                let tev = litest_is_tablet_event(&ev, LibinputEventType::TabletToolProximity);
                tool = libinput_tablet_tool_ref(&libinput_event_tablet_tool_get_tool(tev));
                libinput_tablet_tool_config_pressure_range_set(&tool, 0.2, 0.7);
                first.tablet_proximity_out();
                litest_timeout_tablet_proxout(li);
                litest_drain_events(li);
            });
        }

        // Proximity in followed by pressure up to 70%, on the first device, then on the second one. They have
        // different pressure ranges but we expect the normalized range to be the same proportionate range
        let mut dev = first;
        for _ in 0..2 {
            litest_checkpoint!(
                "Putting pen into proximity on {}",
                libinput_device_get_name(&dev.libinput_device())
            );
            litest_axis_set_value(&mut axes, ABS_DISTANCE, 10.0);
            litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
            dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
            litest_dispatch(li);

            // FIXME: this tests a bug in the code. The pressure range is updated on proximity out only, so if we
            // update the range while the tool is in prox only the tablet the tool *leaves* from gets updated. If we
            // move into a new tablet the pressure range there isn't updated until we leave proximity of that tablet.
            //
            // Since pressure ranges don't change often and the vast majority of users don't have more than one tablet
            // anyway, this isn't worth fixing.
            //
            // For this test, if we have a second range and we're on the second device we add an extra prox out/in to
            // get the pressure range applied correctly.
            let on_second = std::ptr::eq(dev, second);
            if with_second_range && on_second {
                litest_log_group!("Updating pressure range" => {
                    libinput_tablet_tool_config_pressure_range_set(&tool, 0.5, 0.9);
                    dev.tablet_proximity_out();
                    litest_timeout_tablet_proxout(li);
                    litest_drain_events(li);
                    dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
                    litest_dispatch(li);
                });
            }
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

            for pressure in (10..=70).step_by(10) {
                litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
                litest_axis_set_value(&mut axes, ABS_PRESSURE, f64::from(pressure));
                dev.tablet_motion(50.0, 50.0, Some(&axes));
                litest_dispatch(li);

                let ev = next(li);
                litest_assert_event_type_is_one_of(
                    &ev,
                    &[
                        LibinputEventType::TabletToolAxis,
                        LibinputEventType::TabletToolTip,
                    ],
                );
                let tev = libinput_event_get_tablet_tool_event(&ev).unwrap();

                let tool_pressure = libinput_event_tablet_tool_get_pressure(tev);
                if with_second_range && on_second {
                    if pressure < 50 {
                        litest_assert_double_eq!(tool_pressure, 0.0);
                    } else if pressure == 60 {
                        litest_assert_event_type(&ev, LibinputEventType::TabletToolTip);
                        assert!(tool_pressure >= 0.0);
                    } else {
                        assert!(tool_pressure < 0.7);
                    }
                } else if with_range {
                    // with our range 30% device pressure should be around 10% actual pressure and trigger the tip
                    // down
                    if pressure < 30 {
                        litest_assert_double_eq!(tool_pressure, 0.0);
                    } else if pressure == 30 {
                        litest_assert_event_type(&ev, LibinputEventType::TabletToolTip);
                        assert!(tool_pressure >= 0.0);
                    } else if pressure < 70 {
                        assert!(tool_pressure >= 0.1);
                        assert!(tool_pressure < 1.0);
                    } else {
                        litest_assert_double_eq!(tool_pressure, 1.0);
                    }
                } else {
                    if pressure == 10 {
                        litest_assert_event_type(&ev, LibinputEventType::TabletToolTip);
                    }
                    // We start at device range 10% but we always have a small threshold
                    litest_assert_double_gt_epsilon!(pressure, 0.09, 0);
                    assert!(tool_pressure <= 0.7);
                }

                if !tool.valid() {
                    tool = libinput_tablet_tool_ref(&libinput_event_tablet_tool_get_tool(tev));
                }
            }

            litest_checkpoint!(
                "Leaving proximity on {}",
                libinput_device_get_name(&dev.libinput_device())
            );
            dev.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);

            litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
            litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Up);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

            dev = second;
        }

        libinput_tablet_tool_unref(tool);
        litest_device_destroy(mobilestudio);
    });
}

#[test]
fn tablet_pressure_after_unplug() {
    let ctx = litest_create_context();
    let li = &ctx.li;
    let mut dev = litest_add_device(&ctx, DeviceType::WacomCintiqPro16Pen);

    let mut axes = axes(20.0, 0.0);

    litest_drain_events(li);
    litest_mark_test_start!();

    // Unplug 10 times because that's more than however many tablets we keep track of internally
    for _ in 0..10 {
        litest_checkpoint!("Putting pen into proximity");
        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        dev.tablet_motion(51.0, 51.0, Some(&axes));
        litest_dispatch(li);

        dev.tablet_proximity_out();

        litest_checkpoint!("Unplugging/replugging device");
        litest_device_destroy(dev);
        litest_dispatch(li);
        litest_drain_events(li);
        dev = litest_add_device(&ctx, DeviceType::WacomCintiqPro16Pen);
        litest_dispatch(li);
        litest_drain_events(li);
    }

    litest_checkpoint!("Putting pen into proximity");

    dev.tablet_proximity_in(49.0, 49.0, Some(&axes));
    litest_dispatch(li);
    litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

    for i in 1..5 {
        dev.tablet_motion(f64::from(50 + i), f64::from(50 + i), Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
    }

    litest_checkpoint!("Putting pen tip down");
    litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
    litest_axis_set_value(&mut axes, ABS_PRESSURE, 10.0);
    dev.tablet_tip_down(50.0, 50.0, Some(&axes));
    litest_dispatch(li);
    litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Down);
    let old_pressure = 0.0;
    for i in 1..5 {
        litest_axis_set_value(&mut axes, ABS_PRESSURE, f64::from(10 + i));
        dev.tablet_motion(f64::from(50 + i), f64::from(50 + i), Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let pressure = libinput_event_tablet_tool_get_pressure(tev);
        assert!(pressure > old_pressure);
    }

    litest_checkpoint!("Putting pen tip up");
    litest_axis_set_value(&mut axes, ABS_DISTANCE, 20.0);
    litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
    dev.tablet_tip_up(50.0, 50.0, Some(&axes));
    litest_dispatch(li);
    litest_drain_events_of_type(li, &[LibinputEventType::TabletToolAxis]);
    litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Up);

    litest_checkpoint!("Putting out of proximity");
    dev.tablet_proximity_out();
    litest_timeout_tablet_proxout(li);
    litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);

    litest_device_destroy(dev);
    litest_destroy_context(ctx);
}

// ---------------------------------------------------------------------------------------------------------------
// relative motion

#[test]
fn relative_no_profile() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let device = &dev.libinput_device();

        assert!(libinput_device_config_accel_is_available(device) != 0);

        let profile = libinput_device_config_accel_get_default_profile(device);
        assert_eq!(profile, LibinputConfigAccelProfile::None);

        let profile = libinput_device_config_accel_get_profile(device);
        assert_eq!(profile, LibinputConfigAccelProfile::None);

        let profiles = libinput_device_config_accel_get_profiles(device);
        assert_eq!(profiles & LibinputConfigAccelProfile::Adaptive as u32, 0);
        assert_eq!(profiles & LibinputConfigAccelProfile::Flat as u32, 0);

        let status =
            libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Flat);
        assert_eq!(status, LibinputConfigStatus::Unsupported);
        let profile = libinput_device_config_accel_get_profile(device);
        assert_eq!(profile, LibinputConfigAccelProfile::None);

        let status =
            libinput_device_config_accel_set_profile(device, LibinputConfigAccelProfile::Adaptive);
        assert_eq!(status, LibinputConfigStatus::Unsupported);
        let profile = libinput_device_config_accel_get_profile(device);
        assert_eq!(profile, LibinputConfigAccelProfile::None);
    });
}

#[test]
fn relative_no_delta_prox_in() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = axes(10.0, 0.0);

        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy == 0.0);
    });
}

#[test]
fn relative_delta() {
    litest_for_each_device(LITEST_TABLET, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let axes = axes(10.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_drain_events(li);

        // flush the motion history
        for i in 0..5 {
            dev.tablet_motion(f64::from(10 + i), 10.0, Some(&axes));
        }
        litest_drain_events(li);

        dev.tablet_motion(20.0, 10.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx > 0.0);
        assert!(dy == 0.0);
        drop(event);

        // flush the motion history
        for i in 0..5 {
            dev.tablet_motion(f64::from(20 - i), 10.0, Some(&axes));
        }
        litest_drain_events(li);

        dev.tablet_motion(5.0, 10.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx < 0.0);
        assert!(dy == 0.0);
        drop(event);

        // flush the motion history
        for i in 0..5 {
            dev.tablet_motion(5.0, f64::from(10 + i), Some(&axes));
        }
        litest_drain_events(li);

        dev.tablet_motion(5.0, 20.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy > 0.0);
        drop(event);

        // flush the motion history
        for i in 0..5 {
            dev.tablet_motion(5.0, f64::from(20 - i), Some(&axes));
        }
        litest_drain_events(li);

        dev.tablet_motion(5.0, 10.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy < 0.0);
    });
}

#[test]
fn relative_no_delta_on_tip() {
    litest_for_each_device(LITEST_TABLET | LITEST_HOVER, LITEST_ANY, |dev| {
        let li = &dev.libinput;
        let mut axes = axes(10.0, 0.0);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_drain_events(li);

        dev.tablet_motion(20.0, 10.0, Some(&axes));
        litest_drain_events(li);

        // tip down
        litest_axis_set_value(&mut axes, ABS_DISTANCE, 0.0);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 30.0);
        dev.tablet_tip_down(30.0, 20.0, Some(&axes));

        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert!(libinput_event_tablet_tool_x_has_changed(tev));
        assert!(libinput_event_tablet_tool_y_has_changed(tev));
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy == 0.0);
        drop(event);

        // normal motion
        dev.tablet_motion(40.0, 30.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx > 0.0);
        assert!(dy > 0.0);
        drop(event);

        // tip up
        litest_axis_set_value(&mut axes, ABS_DISTANCE, 10.0);
        litest_axis_set_value(&mut axes, ABS_PRESSURE, 0.0);
        dev.tablet_tip_up(50.0, 40.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert!(libinput_event_tablet_tool_x_has_changed(tev));
        assert!(libinput_event_tablet_tool_y_has_changed(tev));
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy == 0.0);
    });
}

#[test]
fn relative_calibration() {
    litest_for_each_device(LITEST_TABLET, LITEST_PRECALIBRATED, |dev| {
        let li = &dev.libinput;
        let axes = axes(10.0, 0.0);
        let calibration: [f32; 6] = [-1.0, 0.0, 1.0, 0.0, -1.0, 1.0];

        if libinput_device_config_calibration_has_matrix(&dev.libinput_device()) == 0 {
            litest_not_applicable!();
        }

        let status =
            libinput_device_config_calibration_set_matrix(&dev.libinput_device(), &calibration);
        assert_eq!(status, LibinputConfigStatus::Success);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_drain_events(li);

        dev.tablet_motion(20.0, 10.0, Some(&axes));
        litest_dispatch(li);

        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx < 0.0);
        assert!(dy == 0.0);
        drop(event);

        // work around axis smoothing
        dev.tablet_motion(19.0, 10.0, Some(&axes));
        dev.tablet_motion(18.0, 10.0, Some(&axes));
        dev.tablet_motion(17.0, 10.0, Some(&axes));
        litest_drain_events(li);

        dev.tablet_motion(5.0, 10.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx > 0.0);
        assert!(dy == 0.0);
        drop(event);

        // work around axis smoothing
        dev.tablet_motion(5.0, 11.0, Some(&axes));
        dev.tablet_motion(5.0, 12.0, Some(&axes));
        dev.tablet_motion(5.0, 13.0, Some(&axes));
        litest_drain_events(li);

        dev.tablet_motion(5.0, 20.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy < 0.0);
        drop(event);

        // work around axis smoothing
        dev.tablet_motion(5.0, 19.0, Some(&axes));
        dev.tablet_motion(5.0, 18.0, Some(&axes));
        dev.tablet_motion(5.0, 17.0, Some(&axes));
        litest_drain_events(li);

        dev.tablet_motion(5.0, 5.0, Some(&axes));
        litest_dispatch(li);
        let event = next(li);
        let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
        let dx = libinput_event_tablet_tool_get_dx(tev);
        let dy = libinput_event_tablet_tool_get_dy(tev);
        assert!(dx == 0.0);
        assert!(dy > 0.0);
    });
}

// ---------------------------------------------------------------------------------------------------------------
// tablet and touch rotation when left-handed, Huion static BTN_TOOL_PEN, smoothing
//
// PORT: the tests of this section are `#ifdef HAVE_LIBWACOM` upstream. libwacom is not ported, but libinput without
// PORT: libwacom treats every device as reversible, so the bodies run against that.

/// `paired_device`: the finger device that belongs to a pen, or the pen that belongs to a finger device.
fn paired_device(dev: &LitestDevice) -> Option<DeviceType> {
    match dev.which {
        DeviceType::WacomIntuos5Pen => Some(DeviceType::WacomIntuos5Finger),
        DeviceType::WacomIntuos5Finger => Some(DeviceType::WacomIntuos5Pen),
        DeviceType::WacomCintiq13hdtPen => Some(DeviceType::WacomCintiq13hdtFinger),
        DeviceType::WacomCintiq13hdtFinger => Some(DeviceType::WacomCintiq13hdtPen),
        _ => None,
    }
}

/// `verify_left_handed_tablet_motion`
fn verify_left_handed_tablet_motion(
    tablet: &LitestDevice,
    li: &Libinput,
    x: f64,
    y: f64,
    left_handed: bool,
) {
    // proximity in/out must be handled by caller

    for i in (5..25).step_by(5) {
        tablet.tablet_motion(x + f64::from(i), y - f64::from(i), None);
        litest_dispatch(li);
    }

    let event = next(li);
    let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
    let mut x = libinput_event_tablet_tool_get_x(t);
    let mut y = libinput_event_tablet_tool_get_y(t);
    drop(event);

    let mut event = libinput_get_event(li);
    assert!(event.is_some());

    while let Some(ev) = event {
        let (last_x, last_y) = (x, y);

        let t = litest_is_tablet_event(&ev, LibinputEventType::TabletToolAxis);
        x = libinput_event_tablet_tool_get_x(t);
        y = libinput_event_tablet_tool_get_y(t);

        if left_handed {
            assert!(x < last_x);
            assert!(y > last_y);
        } else {
            assert!(x > last_x);
            assert!(y < last_y);
        }

        drop(ev);
        event = libinput_get_event(li);
    }
}

/// `verify_left_handed_tablet_sequence`
fn verify_left_handed_tablet_sequence(tablet: &LitestDevice, li: &Libinput, left_handed: bool) {
    // verifies a whole sequence, including prox in/out and timeouts
    let x = 60.0;
    let y = 60.0;
    tablet.tablet_proximity_in(x, y, None);
    litest_dispatch(li);
    litest_drain_events(li);
    verify_left_handed_tablet_motion(tablet, li, x, y, left_handed);
    tablet.tablet_proximity_out();
    litest_timeout_tablet_proxout(li);
    litest_drain_events(li);
}

/// `verify_left_handed_touch_motion`
fn verify_left_handed_touch_motion(
    finger: &LitestDevice,
    li: &Libinput,
    x: f64,
    y: f64,
    left_handed: bool,
) {
    // touch down/up must be handled by caller

    finger.touch_move_to(0, x + 1.0, y - 1.0, x + 20.0, y - 20.0, 10);
    litest_dispatch(li);

    let mut event = libinput_get_event(li);
    assert!(event.is_some());

    while let Some(ev) = event {
        let p = litest_is_motion_event(&ev);
        let x = libinput_event_pointer_get_dx(p);
        let y = libinput_event_pointer_get_dy(p);

        if left_handed {
            assert!(x < 0.0);
            assert!(y > 0.0);
        } else {
            assert!(x > 0.0);
            assert!(y < 0.0);
        }

        drop(ev);
        event = libinput_get_event(li);
    }
}

/// `verify_left_handed_touch_sequence`
fn verify_left_handed_touch_sequence(finger: &LitestDevice, li: &Libinput, left_handed: bool) {
    // verifies a whole sequence, including prox in/out and timeouts
    let x = 10.0;
    let y = 30.0;
    finger.touch_down(0, x, y);
    litest_drain_events(li);
    verify_left_handed_touch_motion(finger, li, x, y, left_handed);
    finger.touch_up(0);
    litest_dispatch(li);
}

/// The 16 permutations of the left-handed rotation tests.
fn left_handed_rotation_params() -> Parameters {
    Parameters::new()
        .bool("tablet_from")
        .bool("touch_from")
        .bool("tablet_to")
        .bool("touch_to")
}

#[test]
#[ignore = "libwacom only: the touchpad paired with a tablet rotates for left-handed use only when libwacom reports the pair as reversible (tp_requires_rotation takes the no-libwacom branch, which never rotates)"]
fn tablet_rotation_left_handed() {
    litest_for_each_device_params(
        LITEST_TABLET,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |tablet, p| {
            let ctx = tablet.context();
            let li = &ctx.li;

            let Some(other) = paired_device(tablet) else {
                litest_not_applicable!()
            };

            let finger = litest_add_device(&ctx, other);
            litest_drain_events(li);

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                return;
            }

            let tablet_from = p.get_bool("tablet_from");
            let touch_from = p.get_bool("touch_from");
            let tablet_to = p.get_bool("tablet_to");
            let touch_to = p.get_bool("touch_to");

            let enabled_from = tablet_from || touch_from;
            let enabled_to = tablet_to || touch_to;

            litest_disable_hold_gestures(&finger.libinput_device());
            libinput_device_config_left_handed_set(
                &tablet.libinput_device(),
                i32::from(tablet_from),
            );
            libinput_device_config_left_handed_set(
                &finger.libinput_device(),
                i32::from(touch_from),
            );
            verify_left_handed_tablet_sequence(tablet, li, enabled_from);
            verify_left_handed_touch_sequence(&finger, li, enabled_from);

            libinput_device_config_left_handed_set(&tablet.libinput_device(), i32::from(tablet_to));
            libinput_device_config_left_handed_set(&finger.libinput_device(), i32::from(touch_to));
            verify_left_handed_tablet_sequence(tablet, li, enabled_to);
            verify_left_handed_touch_sequence(&finger, li, enabled_to);
        },
    );
}

#[test]
fn tablet_rotation_left_handed_configuration() {
    litest_for_each_device_params(
        LITEST_TABLET,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |tablet, p| {
            let ctx = tablet.context();
            let li = &ctx.li;

            let Some(other) = paired_device(tablet) else {
                litest_not_applicable!()
            };

            let finger = litest_add_device(&ctx, other);
            litest_drain_events(li);

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                return;
            }

            let tablet_from = p.get_bool("tablet_from");
            let touch_from = p.get_bool("touch_from");
            let tablet_to = p.get_bool("tablet_to");
            let touch_to = p.get_bool("touch_to");

            let tablet_dev = &tablet.libinput_device();
            let touch_dev = &finger.libinput_device();

            // Make sure that toggling one device doesn't toggle the other one

            libinput_device_config_left_handed_set(tablet_dev, i32::from(tablet_from));
            libinput_device_config_left_handed_set(touch_dev, i32::from(touch_from));
            litest_dispatch(li);
            let tablet_enabled = libinput_device_config_left_handed_get(tablet_dev);
            let touch_enabled = libinput_device_config_left_handed_get(touch_dev);
            assert_eq!(tablet_enabled, i32::from(tablet_from));
            assert_eq!(touch_enabled, i32::from(touch_from));

            libinput_device_config_left_handed_set(tablet_dev, i32::from(tablet_to));
            libinput_device_config_left_handed_set(touch_dev, i32::from(touch_to));
            litest_dispatch(li);
            let tablet_enabled = libinput_device_config_left_handed_get(tablet_dev);
            let touch_enabled = libinput_device_config_left_handed_get(touch_dev);
            assert_eq!(tablet_enabled, i32::from(tablet_to));
            assert_eq!(touch_enabled, i32::from(touch_to));
        },
    );
}

#[test]
#[ignore = "libwacom only: the touchpad paired with a tablet rotates for left-handed use only when libwacom reports the pair as reversible (tp_requires_rotation takes the no-libwacom branch, which never rotates)"]
fn tablet_rotation_left_handed_while_in_prox() {
    litest_for_each_device_params(
        LITEST_TABLET,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |tablet, p| {
            let ctx = tablet.context();
            let li = &ctx.li;

            let Some(other) = paired_device(tablet) else {
                litest_not_applicable!()
            };

            let finger = litest_add_device(&ctx, other);
            litest_drain_events(li);

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                return;
            }

            let tablet_from = p.get_bool("tablet_from");
            let touch_from = p.get_bool("touch_from");
            let tablet_to = p.get_bool("tablet_to");
            let touch_to = p.get_bool("touch_to");

            let enabled_from = tablet_from || touch_from;
            let enabled_to = tablet_to || touch_to;

            litest_disable_hold_gestures(&finger.libinput_device());
            libinput_device_config_left_handed_set(
                &finger.libinput_device(),
                i32::from(touch_from),
            );
            libinput_device_config_left_handed_set(
                &tablet.libinput_device(),
                i32::from(tablet_from),
            );

            litest_checkpoint!("Moving into proximity");
            let tx = 60.0;
            let ty = 60.0;
            tablet.tablet_proximity_in(tx, ty, None);
            litest_dispatch(li);
            litest_drain_events(li);

            litest_checkpoint!("Changing tablet to left-handed: {}", tablet_to);
            libinput_device_config_left_handed_set(&tablet.libinput_device(), i32::from(tablet_to));
            litest_checkpoint!("Changing touch to left-handed: {}", touch_to);
            libinput_device_config_left_handed_set(&finger.libinput_device(), i32::from(touch_to));

            // not yet neutral, so still whatever the original was
            litest_checkpoint!("Expecting tablet motion with left-handed: {}", enabled_from);
            verify_left_handed_tablet_motion(tablet, li, tx, ty, enabled_from);
            litest_drain_events(li);

            // test pointer, should be left-handed already
            // PORT: upstream keeps the `#if 0` branch (verify_left_handed_touch_sequence) disabled: touch arbitration
            // PORT: discards the events, so the `#else` branch runs.
            let x = 10.0;
            let y = 30.0;
            finger.touch_down(0, x, y);

            // We need to intersperse the touch events with tablets so we don't trigger the tablet proximity timeout.
            for i in 0..10 {
                let i = f64::from(i);
                finger.touch_move(0, x + i, y - i);
                tablet.tablet_motion(tx + 0.1 * i, ty + 0.1 * i, None);
            }

            finger.touch_up(0);
            litest_dispatch(li);
            // this will fail once we have location-based touch arbitration on touchpads
            litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
            litest_checkpoint!("Moving out of proximity");
            tablet.tablet_proximity_out();
            litest_timeout_tablet_proxout(li);
            litest_drain_events(li);

            litest_assert_empty_queue(li);

            // now both should've switched
            litest_checkpoint!("Expecting tablet motion with left-handed: {}", enabled_to);
            verify_left_handed_tablet_sequence(tablet, li, enabled_to);
            litest_checkpoint!("Expecting touch motion with left-handed: {}", enabled_to);
            verify_left_handed_touch_sequence(&finger, li, enabled_to);
        },
    );
}

#[test]
#[ignore = "libwacom only: the touchpad paired with a tablet rotates for left-handed use only when libwacom reports the pair as reversible (tp_requires_rotation takes the no-libwacom branch, which never rotates)"]
fn tablet_rotation_left_handed_while_touch_down() {
    litest_for_each_device_params(
        LITEST_TABLET,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |tablet, p| {
            let ctx = tablet.context();
            let li = &ctx.li;

            let Some(other) = paired_device(tablet) else {
                litest_not_applicable!()
            };

            let finger = litest_add_device(&ctx, other);
            litest_drain_events(li);

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                return;
            }

            let tablet_from = p.get_bool("tablet_from");
            let touch_from = p.get_bool("touch_from");
            let tablet_to = p.get_bool("tablet_to");
            let touch_to = p.get_bool("touch_to");

            let enabled_from = tablet_from || touch_from;
            let enabled_to = tablet_to || touch_to;

            litest_disable_hold_gestures(&finger.libinput_device());
            libinput_device_config_left_handed_set(
                &finger.libinput_device(),
                i32::from(touch_from),
            );
            libinput_device_config_left_handed_set(
                &tablet.libinput_device(),
                i32::from(tablet_from),
            );

            // Touch down when setting to left-handed
            let x = 10.0;
            let y = 30.0;
            finger.touch_down(0, x, y);
            litest_dispatch(li);
            litest_drain_events(li);

            libinput_device_config_left_handed_set(&tablet.libinput_device(), i32::from(tablet_to));
            libinput_device_config_left_handed_set(&finger.libinput_device(), i32::from(touch_to));

            // not yet neutral, so still whatever the original was
            verify_left_handed_touch_motion(&finger, li, x, y, enabled_from);
            litest_assert_empty_queue(li);

            // test tablet, should be left-handed already
            verify_left_handed_tablet_sequence(tablet, li, enabled_to);

            finger.touch_up(0);
            litest_drain_events(li);

            // now both should've switched
            verify_left_handed_tablet_sequence(tablet, li, enabled_to);
            verify_left_handed_touch_sequence(&finger, li, enabled_to);
        },
    );
}

#[test]
#[ignore = "libwacom only: the touchpad paired with a tablet rotates for left-handed use only when libwacom reports the pair as reversible (tp_requires_rotation takes the no-libwacom branch, which never rotates)"]
fn tablet_rotation_left_handed_add_touchpad() {
    litest_for_each_device_params(
        LITEST_TABLET,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |tablet, p| {
            let ctx = tablet.context();
            let li = &ctx.li;

            let Some(other) = paired_device(tablet) else {
                litest_not_applicable!()
            };

            let tablet_from = p.get_bool("tablet_from");
            let touch_from = p.get_bool("touch_from");
            let tablet_to = p.get_bool("tablet_to");
            let touch_to = p.get_bool("touch_to");

            let enabled_from = tablet_from || touch_from;
            let enabled_to = tablet_to || touch_to;

            // change left-handed before touchpad appears

            libinput_device_config_left_handed_set(
                &tablet.libinput_device(),
                i32::from(tablet_from),
            );

            let finger = litest_add_device(&ctx, other);
            litest_drain_events(li);

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                return;
            }

            libinput_device_config_left_handed_set(
                &finger.libinput_device(),
                i32::from(touch_from),
            );
            litest_disable_hold_gestures(&finger.libinput_device());

            verify_left_handed_touch_sequence(&finger, li, enabled_from);
            verify_left_handed_tablet_sequence(tablet, li, enabled_from);

            libinput_device_config_left_handed_set(&tablet.libinput_device(), i32::from(tablet_to));
            libinput_device_config_left_handed_set(&finger.libinput_device(), i32::from(touch_to));

            verify_left_handed_touch_sequence(&finger, li, enabled_to);
            verify_left_handed_tablet_sequence(tablet, li, enabled_to);
        },
    );
}

#[test]
fn tablet_rotation_left_handed_add_tablet() {
    // PORT: upstream registers this test as parametrized but reads the transition from `_i`, the range value, which
    // PORT: is 0 for a parametrized test. The four parameters therefore never reach the body: every permutation runs
    // PORT: the transition 0 (all four false). The port keeps that.
    litest_for_each_device_params(
        LITEST_TOUCHPAD,
        LITEST_ANY,
        &left_handed_rotation_params(),
        |finger, _p| {
            let ctx = finger.context();
            let li = &ctx.li;
            let transition: u32 = 0; // `_i`

            if finger.desc.borrow().has_property(INPUT_PROP_DIRECT) {
                litest_not_applicable!();
            }

            let Some(other) = paired_device(finger) else {
                litest_not_applicable!()
            };

            let tablet_from = transition & (1 << 0) != 0;
            let touch_from = transition & (1 << 1) != 0;
            let tablet_to = transition & (1 << 2) != 0;
            let touch_to = transition & (1 << 3) != 0;

            let enabled_from = tablet_from || touch_from;
            let enabled_to = tablet_to || touch_to;

            // change left-handed before tablet appears
            libinput_device_config_left_handed_set(
                &finger.libinput_device(),
                i32::from(touch_from),
            );
            litest_disable_hold_gestures(&finger.libinput_device());

            let tablet = litest_add_device(&ctx, other);
            litest_drain_events(li);

            libinput_device_config_left_handed_set(
                &tablet.libinput_device(),
                i32::from(tablet_from),
            );

            verify_left_handed_touch_sequence(finger, li, enabled_from);
            verify_left_handed_tablet_sequence(&tablet, li, enabled_from);

            libinput_device_config_left_handed_set(&tablet.libinput_device(), i32::from(tablet_to));
            libinput_device_config_left_handed_set(&finger.libinput_device(), i32::from(touch_to));

            verify_left_handed_touch_sequence(finger, li, enabled_to);
            verify_left_handed_tablet_sequence(&tablet, li, enabled_to);

            litest_device_destroy(tablet);
        },
    );
}

#[test]
fn huion_static_btn_tool_pen() {
    let params = Parameters::new().bool("send-btn-tool");
    litest_with_device_params(DeviceType::HuionTablet, &params, |dev, p| {
        let li = &dev.libinput;
        let send_btn_tool = p.get_bool("send-btn-tool");

        litest_drain_events(li);

        dev.event(EV_ABS, ABS_X, 20000);
        dev.event(EV_ABS, ABS_Y, 20000);
        dev.event(EV_ABS, ABS_PRESSURE, 100);
        if send_btn_tool {
            dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        }
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(li);

        for i in 0..10 {
            dev.event(EV_ABS, ABS_X, 20000 + 10 * i);
            dev.event(EV_ABS, ABS_Y, 20000 - 10 * i);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);

        // Wait past the timeout to expect a proximity out
        litest_timeout_tablet_proxout(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_dispatch(li);

        // New events should fake a proximity in again
        dev.event(EV_ABS, ABS_X, 20000);
        dev.event(EV_ABS, ABS_Y, 20000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);
        litest_dispatch(li);

        for i in 0..10 {
            dev.event(EV_ABS, ABS_X, 20000 + 10 * i);
            dev.event(EV_ABS, ABS_Y, 20000 - 10 * i);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
        litest_timeout_tablet_proxout(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_dispatch(li);

        // New events, just to ensure cleanup paths are correct
        dev.event(EV_ABS, ABS_X, 20000);
        dev.event(EV_ABS, ABS_Y, 20000);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);
    });
}

#[test]
fn huion_static_btn_tool_pen_no_timeout_during_usage() {
    let params = Parameters::new().bool("send-btn-tool");
    litest_with_device_params(DeviceType::HuionTablet, &params, |dev, p| {
        let li = &dev.libinput;
        let send_btn_tool = p.get_bool("send-btn-tool");

        litest_drain_events(li);

        dev.event(EV_ABS, ABS_X, 20000);
        dev.event(EV_ABS, ABS_Y, 20000);
        dev.event(EV_ABS, ABS_PRESSURE, 100);
        if send_btn_tool {
            dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        }
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(li);

        // take longer than the no-activity timeout
        for i in 0..50 {
            dev.event(EV_ABS, ABS_X, 20000 + 10 * i);
            dev.event(EV_ABS, ABS_Y, 20000 - 10 * i);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
            msleep(5);
        }
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);
        litest_timeout_tablet_proxout(li);
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_dispatch(li);
    });
}

#[test]
fn huion_static_btn_tool_pen_disable_quirk_on_prox_out() {
    let params = Parameters::new().bool("btn_tool_pen_timeout");
    litest_with_device_params(DeviceType::HuionTablet, &params, |dev, p| {
        let li = &dev.libinput;

        // test is run twice, once where the real BTN_TOOL_PEN is triggered during proximity out, one where the real
        // BTN_TOOL_PEN is triggered after we already triggered the quirk timeout
        let with_timeout = p.get_bool("btn_tool_pen_timeout");

        litest_drain_events(li);

        dev.event(EV_ABS, ABS_X, 20000);
        dev.event(EV_ABS, ABS_Y, 20000);
        dev.event(EV_ABS, ABS_PRESSURE, 100);
        dev.event(EV_KEY, BTN_TOOL_PEN, 1);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_drain_events(li);

        for i in 0..3 {
            dev.event(EV_ABS, ABS_X, 20000 + 10 * i);
            dev.event(EV_ABS, ABS_Y, 20000 - 10 * i);
            dev.event(EV_SYN, SYN_REPORT, 0);
            litest_dispatch(li);
        }
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);

        // Wait past the timeout to expect a proximity out
        if with_timeout {
            litest_timeout_tablet_proxout(li);
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        }

        litest_checkpoint!("Sending BTN_TOOL_PEN 0 ");
        // Send a real prox out, expect quirk to be disabled
        dev.event(EV_KEY, BTN_TOOL_PEN, 0);
        dev.event(EV_SYN, SYN_REPORT, 0);
        litest_dispatch(li);

        if with_timeout {
            // we got the proximity event above already
            litest_assert_empty_queue(li);
        } else {
            litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        }

        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);

        for i in 0..3 {
            dev.tablet_motion(f64::from(50 + i), f64::from(50 + i), None);
            litest_dispatch(li);
        }

        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);

        // Expect the timeout quirk to be disabled
        litest_timeout_tablet_proxout(li);

        litest_assert_empty_queue(li);

        dev.with_event_frame(|| {
            dev.tablet_proximity_out();
            dev.event(EV_KEY, BTN_TOOL_PEN, 0);
            dev.event(EV_SYN, SYN_REPORT, 0);
        });
        litest_dispatch(li);

        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
        litest_assert_empty_queue(li);
    });
}

#[test]
#[ignore = "libwacom only: libwacom marks the HID4800 as an AES tablet, which turns axis smoothing off; without libwacom the tablet is smoothed and the straight and wobbly lines cannot give the same points"]
fn tablet_smoothing() {
    // PORT: upstream's body is `#ifdef HAVE_LIBWACOM`.
    litest_with_device(DeviceType::WacomHid4800Pen, |dev| {
        let li = &dev.libinput;
        let axes = axes(10.0, 0.0);
        let mut coordinates: Vec<(f64, f64)> = Vec::with_capacity(100);

        litest_drain_events(li);

        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_dispatch(li);
        litest_drain_events(li);

        // Move in a straight line, collect the resulting points
        let (mut x, mut y) = (11.0, 11.0);
        while x < 50.0 {
            assert!(coordinates.len() < 100);

            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);

            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            coordinates.push((
                libinput_event_tablet_tool_get_x(tev),
                libinput_event_tablet_tool_get_y(tev),
            ));

            x += 1.0;
            y += 1.0;
        }
        let npoints = coordinates.len();

        dev.tablet_proximity_out();
        litest_timeout_tablet_proxout(li);
        dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
        litest_dispatch(li);
        litest_drain_events(li);

        // Move in a wobbly line, collect every second point
        let (mut x, mut y) = (11.0, 11.0);
        let mut idx = 0;
        while x < 50.0 {
            let p = coordinates[idx];
            idx += 1;
            assert!(idx <= npoints);

            // point off position
            dev.tablet_motion(x - 2.0, y + 1.0, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            drop(event);

            // same position as before
            dev.tablet_motion(x, y, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            let ex = libinput_event_tablet_tool_get_x(tev);
            let ey = libinput_event_tablet_tool_get_y(tev);

            litest_assert_double_eq!(ex, p.0);
            litest_assert_double_eq!(ey, p.1);

            x += 1.0;
            y += 1.0;
        }
    });
}
