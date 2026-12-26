// Ported from libinput 1.31.3 (MIT):
//   test/test-totem.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: a second context for `libinput_path_add_device` is `litest_create_context_sharing`.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use support::*;

fn next(li: &Libinput) -> Box<LibinputEvent> {
    libinput_get_event(li).expect("an event is queued")
}

fn totem_test(f: impl FnMut(&LitestDevice)) {
    litest_for_each_device(LITEST_TOTEM, LITEST_ANY, f);
}

#[test]
fn totem_type() {
    totem_test(|dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert_eq!(
            libinput_tablet_tool_get_type(&libinput_event_tablet_tool_get_tool(t)),
            LibinputTabletToolType::Totem
        );
    });
}

#[test]
fn totem_axes() {
    totem_test(|dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        let tool = libinput_event_tablet_tool_get_tool(t);
        assert!(libinput_tablet_tool_has_rotation(&tool) != 0);
        assert!(libinput_tablet_tool_has_size(&tool) != 0);
        assert!(libinput_tablet_tool_has_button(&tool, u32::from(BTN_0)) != 0);
    });
}

#[test]
fn totem_proximity_in_out() {
    totem_test(|dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);

        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        drop(event);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Down
        );
        drop(event);
        litest_assert_empty_queue(li);

        dev.tablet_proximity_out();
        litest_dispatch(li);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Up
        );
        drop(event);
        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
    });
}

#[test]
fn totem_proximity_in_on_init() {
    totem_test(|dev| {
        let (w, h) = {
            let desc = dev.desc.borrow();
            let x = desc.get_abs_info(ABS_MT_POSITION_X).unwrap();
            let y = desc.get_abs_info(ABS_MT_POSITION_Y).unwrap();
            (
                f64::from(x.maximum - x.minimum + 1) / f64::from(x.resolution),
                f64::from(y.maximum - y.minimum + 1) / f64::from(y.resolution),
            )
        };

        dev.tablet_proximity_in(50.0, 50.0, None);

        // for simplicity, we create a new litest context
        let ctx = {
            let owned = dev.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, dev);
        litest_dispatch(li);

        litest_wait_for_event_of_type(li, &[LibinputEventType::DeviceAdded]);
        drop(next(li));

        let event = next(li);
        let t = litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        assert!(x > w / 2.0 - 1.0 && x < w / 2.0 + 1.0, "x {x} w {w}");
        assert!(y > h / 2.0 - 1.0 && y < h / 2.0 + 1.0, "y {y} h {h}");
        drop(event);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Down
        );
        let (x, y) = (
            libinput_event_tablet_tool_get_x(t),
            libinput_event_tablet_tool_get_y(t),
        );
        assert!(x > w / 2.0 - 1.0 && x < w / 2.0 + 1.0);
        assert!(y > h / 2.0 - 1.0 && y < h / 2.0 + 1.0);
        drop(event);

        litest_assert_empty_queue(li);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_proximity_out_on_suspend() {
    totem_test(|dev| {
        // for simplicity, we create a new litest context
        let ctx = {
            let owned = dev.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, dev);
        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_drain_events(li);

        libinput_suspend(li);
        litest_dispatch(li);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Up
        );
        drop(event);
        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::Out);
        drop(event);
        litest_assert_only_typed_events(li, LibinputEventType::DeviceRemoved);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_motion() {
    totem_test(|dev| {
        let li = &dev.libinput;
        let (mut x, mut y) = (50.0, 50.0);
        let (mut old_x, mut old_y) = (0.0, 0.0);

        dev.tablet_proximity_in(x, y, None);
        litest_drain_events(li);

        for i in 0..30 {
            dev.tablet_motion(x + 1.0, y + 1.0, None);
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(libinput_event_tablet_tool_x_has_changed(t));
            assert!(libinput_event_tablet_tool_y_has_changed(t));
            let current_x = libinput_event_tablet_tool_get_x(t);
            let current_y = libinput_event_tablet_tool_get_y(t);
            if i != 0 {
                assert!(current_x > old_x);
                assert!(current_y < old_y);
            }
            old_x = current_x;
            old_y = current_y;
            x += 1.0;
            y -= 1.0;
        }
    });
}

#[test]
fn totem_rotation() {
    totem_test(|dev| {
        let li = &dev.libinput;
        // mid-point is 0
        let mut axes = [AxisReplacement {
            evcode: ABS_MT_ORIENTATION,
            value: 50.0,
        }];

        dev.tablet_proximity_in(50.0, 50.0, Some(&axes));
        litest_drain_events(li);

        let mut old_r = 360.0;
        for i in 1..30 {
            litest_axis_set_value(&mut axes, ABS_MT_ORIENTATION, 50.0 + f64::from(i));
            dev.tablet_motion(50.0, 50.0, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(!libinput_event_tablet_tool_x_has_changed(t));
            assert!(!libinput_event_tablet_tool_y_has_changed(t));
            assert!(libinput_event_tablet_tool_rotation_has_changed(t));
            let r = libinput_event_tablet_tool_get_rotation(t);
            assert!(r < old_r);
            old_r = r;
        }

        let mut old_r = 0.0;
        for i in 1..30 {
            litest_axis_set_value(&mut axes, ABS_MT_ORIENTATION, 50.0 - f64::from(i));
            dev.tablet_motion(50.0, 50.0, Some(&axes));
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolAxis);
            assert!(!libinput_event_tablet_tool_x_has_changed(t));
            assert!(!libinput_event_tablet_tool_y_has_changed(t));
            assert!(libinput_event_tablet_tool_rotation_has_changed(t));
            let r = libinput_event_tablet_tool_get_rotation(t);
            assert!(r > old_r);
            old_r = r;
        }
    });
}

#[test]
fn totem_size() {
    totem_test(|dev| {
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);

        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
        assert!(libinput_event_tablet_tool_size_major_has_changed(t));
        assert!(libinput_event_tablet_tool_size_minor_has_changed(t));
        let smaj = libinput_event_tablet_tool_get_size_major(t);
        let smin = libinput_event_tablet_tool_get_size_minor(t);
        assert!((smaj - 71.8).abs() < 1e-9, "{smaj}");
        assert!((smin - 71.8).abs() < 1e-9, "{smin}");
        drop(event);
        litest_drain_events(li);
    });
}

#[test]
fn totem_button() {
    totem_test(|dev| {
        let li = &dev.libinput;
        dev.tablet_proximity_in(30.0, 40.0, None);
        litest_drain_events(li);

        for (pressed, state) in [
            (true, LibinputButtonState::Pressed),
            (false, LibinputButtonState::Released),
        ] {
            dev.button_click(BTN_0, pressed);
            litest_dispatch(li);
            let event = next(li);
            let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolButton);
            assert_eq!(libinput_event_tablet_tool_get_button(t), u32::from(BTN_0));
            assert_eq!(libinput_event_tablet_tool_get_button_state(t), state);
            assert_eq!(
                libinput_event_tablet_tool_get_tip_state(t),
                LibinputTabletToolTipState::Down
            );
        }
    });
}

#[test]
fn totem_button_down_on_init() {
    totem_test(|dev| {
        dev.tablet_proximity_in(50.0, 50.0, None);
        dev.button_click(BTN_0, true);

        // for simplicity, we create a new litest context
        let ctx = {
            let owned = dev.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, dev);
        litest_dispatch(li);

        litest_wait_for_event_of_type(li, &[LibinputEventType::DeviceAdded]);
        drop(next(li));

        let event = next(li);
        litest_is_proximity_event(&event, LibinputTabletToolProximityState::In);
        drop(event);
        let event = next(li);
        let t = litest_is_tablet_event(&event, LibinputEventType::TabletToolTip);
        assert_eq!(
            libinput_event_tablet_tool_get_tip_state(t),
            LibinputTabletToolTipState::Down
        );
        drop(event);

        // The button is down on init but we don't expect an event
        litest_assert_empty_queue(li);
        dev.button_click(BTN_0, false);
        litest_dispatch(li);
        litest_assert_empty_queue(li);

        // but buttons after this should be sent
        dev.button_click(BTN_0, true);
        litest_dispatch(li);
        litest_assert_tablet_button_event(li, u32::from(BTN_0), LibinputButtonState::Pressed);
        dev.button_click(BTN_0, false);
        litest_dispatch(li);
        litest_assert_tablet_button_event(li, u32::from(BTN_0), LibinputButtonState::Released);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_button_up_on_delete() {
    let ctx = litest_create_context();
    let dev = litest_add_device(&ctx, DeviceType::DellCanvasTotem);
    let li = &ctx.li;

    dev.tablet_proximity_in(10.0, 10.0, None);
    litest_drain_events(li);
    dev.button_click(BTN_0, true);
    litest_drain_events(li);

    drop(dev);
    litest_dispatch(li);

    litest_assert_tablet_button_event(li, u32::from(BTN_0), LibinputButtonState::Released);
    litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Up);
    litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::Out);
    litest_destroy_context(ctx);
}

#[test]
fn totem_arbitration_below() {
    totem_test(|totem| {
        let ctx = {
            let owned = totem.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, totem);
        let touch = litest_add_device(&ctx, DeviceType::DellCanvasTotemTouch);
        litest_drain_events(li);

        // touches below the totem, cancelled once the totem is down
        touch.touch_down(0, 50.0, 50.0);
        litest_dispatch(li);
        litest_assert_touch_down_frame(li);

        touch.touch_move_to(0, 50.0, 50.0, 50.0, 70.0, 10);
        litest_dispatch(li);
        while libinput_next_event_type(li) != LibinputEventType::None {
            litest_assert_touch_motion_frame(li);
        }

        totem.tablet_proximity_in(50.0, 70.0, None);
        litest_dispatch(li);
        litest_assert_tablet_proximity_event(li, LibinputTabletToolProximityState::In);
        litest_assert_tablet_tip_event(li, LibinputTabletToolTipState::Down);
        litest_assert_touch_cancel(li);

        touch.touch_move_to(0, 50.0, 70.0, 20.0, 50.0, 10);
        litest_assert_empty_queue(li);

        totem.tablet_motion(20.0, 50.0, None);
        litest_assert_only_typed_events(li, LibinputEventType::TabletToolAxis);

        touch.touch_up(0);
        litest_assert_empty_queue(li);
        drop(touch);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_arbitration_during() {
    totem_test(|totem| {
        let ctx = {
            let owned = totem.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, totem);
        let touch = litest_add_device(&ctx, DeviceType::DellCanvasTotemTouch);
        litest_drain_events(li);

        totem.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);
        litest_drain_events(li);

        for _ in 0..3 {
            touch.touch_down(0, 51.0, 51.0);
            touch.touch_move_to(0, 51.0, 50.0, 90.0, 80.0, 10);
            touch.touch_up(0);
            litest_assert_empty_queue(li);
        }
        drop(touch);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_arbitration_outside_rect() {
    totem_test(|totem| {
        let ctx = {
            let owned = totem.owned_ctx.borrow();
            litest_create_context_sharing(owned.as_ref().expect("the device owns its context"))
        };
        let li = &ctx.li;
        litest_path_add_device(&ctx, totem);
        let touch = litest_add_device(&ctx, DeviceType::DellCanvasTotemTouch);
        litest_drain_events(li);

        totem.tablet_proximity_in(50.0, 50.0, None);
        litest_dispatch(li);
        litest_drain_events(li);

        for _ in 0..3 {
            touch.touch_down(0, 81.0, 51.0);
            touch.touch_move_to(0, 81.0, 50.0, 90.0, 80.0, 10);
            touch.touch_up(0);
            litest_dispatch(li);
            litest_assert_touch_sequence(li);
        }

        // moving onto the totem is fine
        touch.touch_down(0, 81.0, 51.0);
        touch.touch_move_to(0, 81.0, 50.0, 50.0, 50.0, 10);
        touch.touch_up(0);
        litest_dispatch(li);
        litest_assert_touch_sequence(li);
        drop(touch);
        litest_destroy_context(ctx);
    });
}

#[test]
fn totem_touch_size_missing_resolution() {
    // Match the Dell Canvas Totem quirk: vendor=0x2575, product=0x0204, name matching "*System Multi Axis", bus=USB
    let id = InputId {
        bustype: 0x3,
        vendor: 0x2575,
        product: 0x0204,
        version: 0,
    };
    let absinfo = [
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
            maximum: 32767,
            fuzz: 0,
            flat: 0,
            resolution: 10,
        },
        AbsDef {
            code: ABS_MT_TOUCH_MINOR,
            minimum: 0,
            maximum: 32767,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        }, // resolution missing
        AbsDef {
            code: ABS_MT_ORIENTATION,
            minimum: -89,
            maximum: 89,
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
            resolution: 55,
        },
        AbsDef {
            code: ABS_MT_POSITION_Y,
            minimum: 0,
            maximum: 32767,
            fuzz: 0,
            flat: 0,
            resolution: 98,
        },
        AbsDef {
            code: ABS_MT_TOOL_TYPE,
            minimum: 9,
            maximum: 10,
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
    ];
    let events = [(EV_KEY, BTN_0), (INPUT_PROP_MAX, INPUT_PROP_DIRECT)];

    let env = litest_env_new();
    let uinput = litest_create_uinput_device_from_description(
        &env,
        "CoolTouch System Multi Axis",
        Some(id),
        &absinfo,
        &events,
    );
    let ctx = litest_create_context_in(&env);
    let li = &ctx.li;
    litest_disable_log_handler(li);
    let device = litest_path_add_devnode(&ctx, uinput.devnode());
    litest_restore_log_handler(li);

    // The device matches the Dell Canvas Totem quirk but has ABS_MT_TOUCH_MINOR resolution missing. The totem
    // dispatch should reject it, so it must not be recognized as a tablet tool device.
    if device.valid() {
        assert!(libinput_device_has_capability(&device, LibinputDeviceCapability::TabletTool) == 0);
    }
    drop(device);
    litest_destroy_context(ctx);
}
