// Ported from libinput 1.31.3 (MIT):
//   src/util-libinput.c, src/util-libinput.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `libinput_event_to_str` returns a `String` where upstream returns a malloc'ed `char *`. The C `static`
// PORT: variables (the device of the last printed event, the next device group id) are thread-locals.
// PORT: `snprintf` format strings are `format!` strings with the same widths and precisions; `%+6.3f` and the like
// PORT: map to `{:+6.3}`.

//! The one-line text form of a libinput event, as the debug tools and the internal event tracing print it.

use crate::evdev::EvdevDevice;
use crate::libinput::*;
use hypertk_evdev::{
    BTN_0, BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE, BTN_STYLUS, BTN_STYLUS2,
    BTN_TOUCH, KEY_ESC, KEY_ZENKAKUHANKAKU,
};
use hypertk_evdev::{EV_KEY, event_code_get_name};
use std::cell::Cell;
use std::rc::Rc;

/// `struct libinput_print_options`
#[derive(Clone, Copy, Debug, Default)]
pub struct LibinputPrintOptions {
    pub screen_width: u32,
    pub screen_height: u32,
    pub start_time: u32,
    pub show_keycodes: bool,
}

thread_local! {
    /// `static void *last_device` of `print_event_header`: used for the pointer value only.
    static LAST_DEVICE: Cell<usize> = const { Cell::new(0) };
    /// `static int next_group_id` of `print_device_notify`.
    static NEXT_GROUP_ID: Cell<isize> = const { Cell::new(0) };
}

fn event_type_to_str(evtype: LibinputEventType) -> &'static str {
    use LibinputEventType as T;
    match evtype {
        T::None => panic!("abort"),
        T::DeviceAdded => "DEVICE_ADDED",
        T::DeviceRemoved => "DEVICE_REMOVED",
        T::KeyboardKey => "KEYBOARD_KEY",
        T::PointerMotion => "POINTER_MOTION",
        T::PointerMotionAbsolute => "POINTER_MOTION_ABSOLUTE",
        T::PointerButton => "POINTER_BUTTON",
        T::PointerAxis => "POINTER_AXIS",
        T::PointerScrollWheel => "POINTER_SCROLL_WHEEL",
        T::PointerScrollFinger => "POINTER_SCROLL_FINGER",
        T::PointerScrollContinuous => "POINTER_SCROLL_CONTINUOUS",
        T::TouchDown => "TOUCH_DOWN",
        T::TouchMotion => "TOUCH_MOTION",
        T::TouchUp => "TOUCH_UP",
        T::TouchCancel => "TOUCH_CANCEL",
        T::TouchFrame => "TOUCH_FRAME",
        T::GestureSwipeBegin => "GESTURE_SWIPE_BEGIN",
        T::GestureSwipeUpdate => "GESTURE_SWIPE_UPDATE",
        T::GestureSwipeEnd => "GESTURE_SWIPE_END",
        T::GesturePinchBegin => "GESTURE_PINCH_BEGIN",
        T::GesturePinchUpdate => "GESTURE_PINCH_UPDATE",
        T::GesturePinchEnd => "GESTURE_PINCH_END",
        T::GestureHoldBegin => "GESTURE_HOLD_BEGIN",
        T::GestureHoldEnd => "GESTURE_HOLD_END",
        T::TabletToolAxis => "TABLET_TOOL_AXIS",
        T::TabletToolProximity => "TABLET_TOOL_PROXIMITY",
        T::TabletToolTip => "TABLET_TOOL_TIP",
        T::TabletToolButton => "TABLET_TOOL_BUTTON",
        T::TabletPadButton => "TABLET_PAD_BUTTON",
        T::TabletPadRing => "TABLET_PAD_RING",
        T::TabletPadStrip => "TABLET_PAD_STRIP",
        T::TabletPadKey => "TABLET_PAD_KEY",
        T::TabletPadDial => "TABLET_PAD_DIAL",
        T::SwitchToggle => "SWITCH_TOGGLE",
    }
}

fn print_event_header(ev: &LibinputEvent, event_count: usize) -> String {
    let dev = libinput_event_get_device(ev);
    let type_ = event_type_to_str(libinput_event_get_type(ev));
    let count = if event_count > 1 {
        format!("{event_count:3} ")
    } else {
        "    ".to_owned()
    };

    // PORT: the pointer value of the device, as the C code keeps it, is the address of the shared object.
    let device_addr = dev.addr();
    let prefix = if LAST_DEVICE.with(|d| d.get()) != device_addr {
        '-'
    } else {
        ' '
    };
    LAST_DEVICE.with(|d| d.set(device_addr));

    format!(
        "{prefix}{:<7}  {type_:<23} {count}",
        libinput_device_get_sysname(&dev)
    )
}

fn print_event_time(start_time: u32, time: u32) -> String {
    let value = if start_time != 0 {
        f64::from(time.wrapping_sub(start_time)) / 1000.0
    } else {
        0.0
    };
    format!("{value:+6.3}s")
}

fn onoff(v: bool) -> &'static str {
    if v { "on" } else { "off" }
}

fn print_device_options(dev: &EvdevDevice) -> String {
    let mut tap = String::new();
    let mut scroll = String::new();
    let mut clickm = String::new();
    let mut dwt = String::new();
    let mut dwtp = String::new();
    let mut pad = String::new();

    if libinput_device_config_tap_get_finger_count(dev) != 0 {
        tap = format!(
            " tap (dl {})",
            onoff(
                libinput_device_config_tap_get_drag_lock_enabled(dev)
                    != LibinputConfigDragLockState::Disabled
            )
        );
    }

    let scroll_methods = libinput_device_config_scroll_get_methods(dev);
    if scroll_methods != LibinputConfigScrollMethod::NoScroll as u32 {
        scroll = format!(
            " scroll{}{}{}",
            if scroll_methods & LibinputConfigScrollMethod::TwoFg as u32 != 0 {
                "-2fg"
            } else {
                ""
            },
            if scroll_methods & LibinputConfigScrollMethod::Edge as u32 != 0 {
                "-edge"
            } else {
                ""
            },
            if scroll_methods & LibinputConfigScrollMethod::OnButtonDown as u32 != 0 {
                "-button"
            } else {
                ""
            },
        );
    }

    let click_methods = libinput_device_config_click_get_methods(dev);
    if click_methods != LibinputConfigClickMethod::None as u32 {
        clickm = format!(
            " click{}{}",
            if click_methods & LibinputConfigClickMethod::ButtonAreas as u32 != 0 {
                "-buttonareas"
            } else {
                ""
            },
            if click_methods & LibinputConfigClickMethod::Clickfinger as u32 != 0 {
                "-clickfinger"
            } else {
                ""
            },
        );
    }

    if libinput_device_config_dwt_is_available(dev) != 0 {
        dwt = format!(
            " dwt-{}",
            onoff(libinput_device_config_dwt_get_enabled(dev) == LibinputConfigDwtState::Enabled)
        );
    }

    if libinput_device_config_dwtp_is_available(dev) != 0 {
        dwtp = format!(
            " dwtp-{}",
            onoff(libinput_device_config_dwtp_get_enabled(dev) == LibinputConfigDwtpState::Enabled)
        );
    }

    if libinput_device_has_capability(dev, LibinputDeviceCapability::TabletPad) != 0 {
        pad = format!(
            " buttons:{} strips:{} rings:{} mode groups:{}",
            libinput_device_tablet_pad_get_num_buttons(dev),
            libinput_device_tablet_pad_get_num_strips(dev),
            libinput_device_tablet_pad_get_num_rings(dev),
            libinput_device_tablet_pad_get_num_mode_groups(dev),
        );
    }

    format!(
        "{}{}{}{}{}{}{}{}{}",
        tap,
        if libinput_device_config_left_handed_is_available(dev) != 0 {
            " left"
        } else {
            ""
        },
        if libinput_device_config_scroll_has_natural_scroll(dev) != 0 {
            " scroll-nat"
        } else {
            ""
        },
        if libinput_device_config_calibration_has_matrix(dev) != 0 {
            " calib"
        } else {
            ""
        },
        scroll,
        clickm,
        dwt,
        dwtp,
        pad,
    )
}

fn print_device_notify(ev: &LibinputEvent) -> String {
    let dev = libinput_event_get_device(ev);
    let seat = libinput_device_get_seat(&dev);

    let group = libinput_device_get_device_group(&dev);
    // PORT: the group id is stored as the user data of the group; `intptr_t` is an `isize` in an `Rc`.
    let mut group_id: isize = libinput_device_group_get_user_data(&group)
        .and_then(|d| d.downcast::<isize>().ok())
        .map_or(0, |id| *id);
    if group_id == 0 {
        group_id = NEXT_GROUP_ID.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        libinput_device_group_set_user_data(&group, Some(Rc::new(group_id)));
    }

    let size = match libinput_device_get_size(&dev) {
        Some((w, h)) => format!("  size {w:.0}x{h:.0}mm"),
        None => String::new(),
    };

    let ntouches = if libinput_device_has_capability(&dev, LibinputDeviceCapability::Touch) != 0 {
        format!(" ntouches {}", libinput_device_touch_get_touch_count(&dev))
    } else {
        String::new()
    };

    let options = if libinput_event_get_type(ev) == LibinputEventType::DeviceAdded {
        print_device_options(&dev)
    } else {
        String::new()
    };

    let cap = |c: LibinputDeviceCapability, s: &'static str| {
        if libinput_device_has_capability(&dev, c) != 0 {
            s
        } else {
            ""
        }
    };
    format!(
        "{:<33} {:>5} {:>7} group{:<2} cap:{}{}{}{}{}{}{}{}{}{}",
        libinput_device_get_name(&dev),
        libinput_seat_get_physical_name(&seat),
        libinput_seat_get_logical_name(&seat),
        group_id as i32,
        cap(LibinputDeviceCapability::Keyboard, "k"),
        cap(LibinputDeviceCapability::Pointer, "p"),
        cap(LibinputDeviceCapability::Touch, "t"),
        cap(LibinputDeviceCapability::Gesture, "g"),
        cap(LibinputDeviceCapability::TabletTool, "T"),
        cap(LibinputDeviceCapability::TabletPad, "P"),
        cap(LibinputDeviceCapability::Switch, "S"),
        size,
        ntouches,
        options,
    )
}

/// The key name and number of a key event, with the keys of the main block hidden unless `show_keycodes`.
fn key_name(opts: &LibinputPrintOptions, key: u32) -> (String, i64) {
    if !opts.show_keycodes && (key >= u32::from(KEY_ESC) && key < u32::from(KEY_ZENKAKUHANKAKU)) {
        // PORT: `key = -1` of an `uint32_t` printed with %d
        ("***".to_owned(), -1)
    } else {
        let name = u16::try_from(key)
            .ok()
            .and_then(|code| event_code_get_name(EV_KEY, code))
            .unwrap_or("???");
        (name.to_owned(), i64::from(key as i32))
    }
}

fn state_str(pressed: bool) -> &'static str {
    if pressed { "pressed" } else { "released" }
}

fn print_key_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let k = libinput_event_get_keyboard_event(ev).expect("keyboard event");
    let time = print_event_time(opts.start_time, libinput_event_keyboard_get_time(k));
    let state = libinput_event_keyboard_get_key_state(k);
    let (keyname, key) = key_name(opts, libinput_event_keyboard_get_key(k));
    format!(
        "{time}\t{keyname} ({key}) {}",
        state_str(state == LibinputKeyState::Pressed)
    )
}

fn print_motion_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_pointer_event(ev).expect("pointer event");
    let x = libinput_event_pointer_get_dx(p);
    let y = libinput_event_pointer_get_dy(p);
    let ux = libinput_event_pointer_get_dx_unaccelerated(p);
    let uy = libinput_event_pointer_get_dy_unaccelerated(p);

    let time = print_event_time(opts.start_time, libinput_event_pointer_get_time(p));

    format!("{time}\t{x:6.2}/{y:6.2} ({ux:+6.2}/{uy:+6.2})")
}

fn print_absmotion_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_pointer_event(ev).expect("pointer event");
    let x = libinput_event_pointer_get_absolute_x_transformed(p, opts.screen_width);
    let y = libinput_event_pointer_get_absolute_y_transformed(p, opts.screen_height);

    let time = print_event_time(opts.start_time, libinput_event_pointer_get_time(p));
    format!("{time}\t{x:6.2}/{y:6.2}")
}

fn print_pointer_button_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_pointer_event(ev).expect("pointer event");

    let time = print_event_time(opts.start_time, libinput_event_pointer_get_time(p));

    let button = libinput_event_pointer_get_button(p);
    let buttonname = u16::try_from(button)
        .ok()
        .and_then(|code| event_code_get_name(EV_KEY, code));

    let state = libinput_event_pointer_get_button_state(p);
    format!(
        "{time}\t{} ({}) {}, seat count: {}",
        buttonname.unwrap_or("???"),
        button as i32,
        state_str(state == LibinputButtonState::Pressed),
        libinput_event_pointer_get_seat_button_count(p)
    )
}

fn print_tablet_axes(t: LibinputEventTabletTool<'_>) -> String {
    let tool = libinput_event_tablet_tool_get_tool(t);
    let mut tilt = String::new();
    let mut distance = String::new();
    let mut rot = String::new();
    let mut whl = String::new();
    let mut sld = String::new();
    let mut size = String::new();

    macro_rules! changed_sym {
        ($ev:expr, $f:ident) => {
            if $f($ev) { "*" } else { " " }
        };
    }

    if libinput_tablet_tool_has_tilt(&tool) != 0 {
        let x = libinput_event_tablet_tool_get_tilt_x(t);
        let y = libinput_event_tablet_tool_get_tilt_y(t);
        tilt = format!(
            "\ttilt: {x:.2}{}/{y:.2}{}",
            changed_sym!(t, libinput_event_tablet_tool_tilt_x_has_changed),
            changed_sym!(t, libinput_event_tablet_tool_tilt_y_has_changed)
        );
    }

    if libinput_tablet_tool_has_distance(&tool) != 0
        || libinput_tablet_tool_has_pressure(&tool) != 0
    {
        let dist = libinput_event_tablet_tool_get_distance(t);
        let pressure = libinput_event_tablet_tool_get_pressure(t);
        if dist != 0.0 {
            distance = format!(
                "\tdistance: {dist:.2}{}",
                changed_sym!(t, libinput_event_tablet_tool_distance_has_changed)
            );
        } else {
            distance = format!(
                "\tpressure: {pressure:.2}{}",
                changed_sym!(t, libinput_event_tablet_tool_pressure_has_changed)
            );
        }
    }

    if libinput_tablet_tool_has_rotation(&tool) != 0 {
        let rotation = libinput_event_tablet_tool_get_rotation(t);
        rot = format!(
            "\trotation: {rotation:6.2}{}",
            changed_sym!(t, libinput_event_tablet_tool_rotation_has_changed)
        );
    }

    if libinput_tablet_tool_has_slider(&tool) != 0 {
        let slider = libinput_event_tablet_tool_get_slider_position(t);
        sld = format!(
            "\tslider: {slider:.2}{}",
            changed_sym!(t, libinput_event_tablet_tool_slider_has_changed)
        );
    }

    if libinput_tablet_tool_has_wheel(&tool) != 0 {
        let wheel = libinput_event_tablet_tool_get_wheel_delta(t);
        let delta = libinput_event_tablet_tool_get_wheel_delta_discrete(t);
        whl = format!(
            "\twheel: {wheel:.2}{} ({delta})",
            changed_sym!(t, libinput_event_tablet_tool_wheel_has_changed)
        );
    }

    if libinput_tablet_tool_has_size(&tool) != 0 {
        let major = libinput_event_tablet_tool_get_size_major(t);
        let minor = libinput_event_tablet_tool_get_size_minor(t);
        size = format!(
            "\tsize: {major:.2}{}/{minor:.2}{}",
            changed_sym!(t, libinput_event_tablet_tool_size_major_has_changed),
            changed_sym!(t, libinput_event_tablet_tool_size_minor_has_changed)
        );
    }

    let x = libinput_event_tablet_tool_get_x(t);
    let y = libinput_event_tablet_tool_get_y(t);
    format!(
        "\t{x:.2}{}/{y:.2}{}{tilt}{distance}{rot}{whl}{sld}{size}",
        changed_sym!(t, libinput_event_tablet_tool_x_has_changed),
        changed_sym!(t, libinput_event_tablet_tool_y_has_changed)
    )
}

fn print_tablet_tip_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_tablet_tool_event(ev).expect("tablet tool event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_tool_get_time(t));

    let axes = print_tablet_axes(t);

    let state = libinput_event_tablet_tool_get_tip_state(t);
    format!(
        "{time}\t{axes} {}",
        if state == LibinputTabletToolTipState::Down {
            "down"
        } else {
            "up"
        }
    )
}

fn print_tablet_button_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_tool_event(ev).expect("tablet tool event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_tool_get_time(p));

    let button = libinput_event_tablet_tool_get_button(p);
    let buttonname = u16::try_from(button)
        .ok()
        .and_then(|code| event_code_get_name(EV_KEY, code));

    let state = libinput_event_tablet_tool_get_button_state(p);
    format!(
        "{time}\ts{:3} ({}) {}, seat count: {}",
        button as i32,
        buttonname.unwrap_or("???"),
        state_str(state == LibinputButtonState::Pressed),
        libinput_event_tablet_tool_get_seat_button_count(p)
    )
}

fn print_legacy_pointer_axis_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_pointer_event(ev).expect("pointer event");
    let (mut v, mut h) = (0.0, 0.0);
    let (mut v_discrete, mut h_discrete) = (0, 0);
    let (mut have_vert, mut have_horiz) = ("", "");

    let source = match libinput_event_pointer_get_axis_source(p) {
        Some(LibinputPointerAxisSource::Wheel) => "wheel",
        Some(LibinputPointerAxisSource::Finger) => "finger",
        Some(LibinputPointerAxisSource::Continuous) => "continuous",
        // No device uses wheel tilt
        Some(LibinputPointerAxisSource::WheelTilt) => panic!("abort"),
        None => panic!("abort"),
    };

    let axis = LibinputPointerAxis::ScrollVertical;
    if libinput_event_pointer_has_axis(p, axis) != 0 {
        v = libinput_event_pointer_get_axis_value(p, axis);
        v_discrete = libinput_event_pointer_get_axis_value_discrete(p, axis) as i32;
        have_vert = "*";
    }
    let axis = LibinputPointerAxis::ScrollHorizontal;
    if libinput_event_pointer_has_axis(p, axis) != 0 {
        h = libinput_event_pointer_get_axis_value(p, axis);
        h_discrete = libinput_event_pointer_get_axis_value_discrete(p, axis) as i32;
        have_horiz = "*";
    }

    let time = print_event_time(opts.start_time, libinput_event_pointer_get_time(p));
    format!(
        "{time}\tvert {v:.2}/{v_discrete}{have_vert} horiz {h:.2}/{h_discrete}{have_horiz} ({source})"
    )
}

fn print_pointer_axis_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_pointer_event(ev).expect("pointer event");
    let (mut v, mut h, mut v120, mut h120) = (0.0, 0.0, 0.0, 0.0);
    let (mut have_vert, mut have_horiz) = ("", "");

    let type_ = libinput_event_get_type(ev);

    let source = match type_ {
        LibinputEventType::PointerScrollWheel => "wheel",
        LibinputEventType::PointerScrollFinger => "finger",
        LibinputEventType::PointerScrollContinuous => "continuous",
        _ => panic!("abort"),
    };

    let axis = LibinputPointerAxis::ScrollVertical;
    if libinput_event_pointer_has_axis(p, axis) != 0 {
        v = libinput_event_pointer_get_scroll_value(p, axis);
        if type_ == LibinputEventType::PointerScrollWheel {
            v120 = libinput_event_pointer_get_scroll_value_v120(p, axis);
        }
        have_vert = "*";
    }
    let axis = LibinputPointerAxis::ScrollHorizontal;
    if libinput_event_pointer_has_axis(p, axis) != 0 {
        h = libinput_event_pointer_get_scroll_value(p, axis);
        if type_ == LibinputEventType::PointerScrollWheel {
            h120 = libinput_event_pointer_get_scroll_value_v120(p, axis);
        }
        have_horiz = "*";
    }

    let time = print_event_time(opts.start_time, libinput_event_pointer_get_time(p));
    format!(
        "{time}\tvert {v:.2}/{v120:.1}{have_vert} horiz {h:.2}/{h120:.1}{have_horiz} ({source})"
    )
}

fn print_tablet_axis_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_tablet_tool_event(ev).expect("tablet tool event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_tool_get_time(t));
    let axes = print_tablet_axes(t);

    format!("{time}\t{axes}")
}

fn print_proximity_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_tablet_tool_event(ev).expect("tablet tool event");
    let tool = libinput_event_tablet_tool_get_tool(t);

    let tool_name = libinput_tablet_tool_get_name(&tool).unwrap_or_else(|| "<unnamed>".to_owned());

    let tool_str = match libinput_tablet_tool_get_type(&tool) {
        LibinputTabletToolType::Pen => "pen",
        LibinputTabletToolType::Eraser => "eraser",
        LibinputTabletToolType::Brush => "brush",
        LibinputTabletToolType::Pencil => "pencil",
        LibinputTabletToolType::Airbrush => "airbrush",
        LibinputTabletToolType::Mouse => "mouse",
        LibinputTabletToolType::Lens => "lens",
        LibinputTabletToolType::Totem => "totem",
    };

    let state = libinput_event_tablet_tool_get_proximity_state(t);

    let time = print_event_time(opts.start_time, libinput_event_tablet_tool_get_time(t));

    let (axes, state_str) = if state == LibinputTabletToolProximityState::In {
        (print_tablet_axes(t), "proximity-in")
    } else {
        (print_tablet_axes(t), "proximity-out")
    };

    let mut proxin = String::new();
    if state == LibinputTabletToolProximityState::In {
        let has = |b: u16, s: &'static str| {
            if libinput_tablet_tool_has_button(&tool, u32::from(b)) != 0 {
                s
            } else {
                ""
            }
        };
        let flag = |v: i32, s: &'static str| if v != 0 { s } else { "" };
        proxin = format!(
            "\taxes:{}{}{}{}{}{}{}\tbtn:{}{}{}{}{}{}{}{}{}",
            flag(libinput_tablet_tool_has_distance(&tool), "d"),
            flag(libinput_tablet_tool_has_pressure(&tool), "p"),
            flag(libinput_tablet_tool_has_tilt(&tool), "t"),
            flag(libinput_tablet_tool_has_rotation(&tool), "r"),
            flag(libinput_tablet_tool_has_slider(&tool), "s"),
            flag(libinput_tablet_tool_has_wheel(&tool), "w"),
            flag(libinput_tablet_tool_has_size(&tool), "S"),
            has(BTN_TOUCH, "T"),
            has(BTN_STYLUS, "S"),
            has(BTN_STYLUS2, "S2"),
            has(BTN_LEFT, "L"),
            has(BTN_MIDDLE, "M"),
            has(BTN_RIGHT, "R"),
            has(BTN_SIDE, "Sd"),
            has(BTN_EXTRA, "Ex"),
            has(BTN_0, "0"),
        );
    }

    format!(
        "{time}\t{axes}\t{tool_str:<8} ('{tool_name}', {:#x}, id {:#x}) {state_str}{proxin}",
        libinput_tablet_tool_get_serial(&tool),
        libinput_tablet_tool_get_tool_id(&tool),
    )
}

fn print_touch_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_touch_event(ev).expect("touch event");
    let type_ = libinput_event_get_type(ev);
    let mut slot = String::new();
    let mut pos = String::new();

    let time = print_event_time(opts.start_time, libinput_event_touch_get_time(t));

    if type_ != LibinputEventType::TouchFrame {
        slot = format!(
            "{} ({})",
            libinput_event_touch_get_slot(t),
            libinput_event_touch_get_seat_slot(t)
        );
    }

    if type_ == LibinputEventType::TouchDown || type_ == LibinputEventType::TouchMotion {
        let x = libinput_event_touch_get_x_transformed(t, opts.screen_width);
        let y = libinput_event_touch_get_y_transformed(t, opts.screen_height);
        let xmm = libinput_event_touch_get_x(t);
        let ymm = libinput_event_touch_get_y(t);

        pos = format!(" {x:5.2}/{y:5.2} ({xmm:5.2}/{ymm:5.2}mm)");
    }

    format!("{time}\t{slot}{pos}")
}

fn print_gesture_event_without_coords(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_gesture_event(ev).expect("gesture event");
    let finger_count = libinput_event_gesture_get_finger_count(t);
    let mut cancelled = 0;

    let type_ = libinput_event_get_type(ev);

    if type_ == LibinputEventType::GestureSwipeEnd
        || type_ == LibinputEventType::GesturePinchEnd
        || type_ == LibinputEventType::GestureHoldEnd
    {
        cancelled = libinput_event_gesture_get_cancelled(t);
    }

    let time = print_event_time(opts.start_time, libinput_event_gesture_get_time(t));
    format!(
        "{time}\t{finger_count}{}",
        if cancelled != 0 { " cancelled" } else { "" }
    )
}

fn print_gesture_event_with_coords(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let t = libinput_event_get_gesture_event(ev).expect("gesture event");
    let dx = libinput_event_gesture_get_dx(t);
    let dy = libinput_event_gesture_get_dy(t);
    let dx_unaccel = libinput_event_gesture_get_dx_unaccelerated(t);
    let dy_unaccel = libinput_event_gesture_get_dy_unaccelerated(t);
    let mut pinch = String::new();

    let time = print_event_time(opts.start_time, libinput_event_gesture_get_time(t));

    if libinput_event_get_type(ev) == LibinputEventType::GesturePinchUpdate {
        let scale = libinput_event_gesture_get_scale(t);
        let angle = libinput_event_gesture_get_angle_delta(t);

        pinch = format!(" {scale:5.2} @ {angle:5.2}");
    }

    format!(
        "{time}\t{} {dx:5.2}/{dy:5.2} ({dx_unaccel:5.2}/{dy_unaccel:5.2} unaccelerated){pinch}",
        libinput_event_gesture_get_finger_count(t)
    )
}

fn print_tablet_pad_button_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_pad_event(ev).expect("tablet pad event");

    let _time = print_event_time(opts.start_time, libinput_event_tablet_pad_get_time(p));

    let button = libinput_event_tablet_pad_get_button_number(p);
    let state = libinput_event_tablet_pad_get_button_state(p);
    let mode = libinput_event_tablet_pad_get_mode(p);

    let group = libinput_event_tablet_pad_get_mode_group(p);
    let toggle = if libinput_tablet_pad_mode_group_button_is_toggle(&group, button) != 0 {
        " <mode toggle>"
    } else {
        ""
    };

    format!(
        "{button:3} {} (mode {mode}){toggle}",
        state_str(state == LibinputButtonState::Pressed)
    )
}

fn print_tablet_pad_ring_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_pad_event(ev).expect("tablet pad event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_pad_get_time(p));

    let source = match libinput_event_tablet_pad_get_ring_source(p) {
        LibinputTabletPadRingAxisSource::Finger => "finger",
        LibinputTabletPadRingAxisSource::Unknown => "unknown",
    };

    let mode = libinput_event_tablet_pad_get_mode(p);
    format!(
        "{time}\tring {} position {:.2} (source {source}) (mode {mode})",
        libinput_event_tablet_pad_get_ring_number(p),
        libinput_event_tablet_pad_get_ring_position(p),
    )
}

fn print_tablet_pad_strip_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_pad_event(ev).expect("tablet pad event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_pad_get_time(p));

    let source = match libinput_event_tablet_pad_get_strip_source(p) {
        LibinputTabletPadStripAxisSource::Finger => "finger",
        LibinputTabletPadStripAxisSource::Unknown => "unknown",
    };

    let mode = libinput_event_tablet_pad_get_mode(p);
    format!(
        "{time}\tstrip {} position {:.2} (source {source}) (mode {mode})",
        libinput_event_tablet_pad_get_strip_number(p),
        libinput_event_tablet_pad_get_strip_position(p),
    )
}

fn print_tablet_pad_key_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_pad_event(ev).expect("tablet pad event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_pad_get_time(p));

    let (keyname, key) = key_name(opts, libinput_event_tablet_pad_get_key(p));
    let state = libinput_event_tablet_pad_get_key_state(p);
    format!(
        "{time}\t{keyname} ({key}) {}",
        state_str(state == LibinputKeyState::Pressed)
    )
}

fn print_tablet_pad_dial_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let p = libinput_event_get_tablet_pad_event(ev).expect("tablet pad event");

    let time = print_event_time(opts.start_time, libinput_event_tablet_pad_get_time(p));

    let mode = libinput_event_tablet_pad_get_mode(p);
    format!(
        "{time}\tdial {} delta {:.2} (mode {mode})",
        libinput_event_tablet_pad_get_dial_number(p),
        libinput_event_tablet_pad_get_dial_delta_v120(p),
    )
}

fn print_switch_event(ev: &LibinputEvent, opts: &LibinputPrintOptions) -> String {
    let sw = libinput_event_get_switch_event(ev).expect("switch event");

    let time = print_event_time(opts.start_time, libinput_event_switch_get_time(sw));

    let which = match libinput_event_switch_get_switch(sw) {
        LibinputSwitch::Lid => "lid",
        LibinputSwitch::TabletMode => "tablet-mode",
        LibinputSwitch::KeypadSlide => "keypad-slide",
    };

    let state = libinput_event_switch_get_switch_state(sw);

    format!("{time}\tswitch {which} state {}", state as u32)
}

/// `libinput_event_to_str`: `options` is `None` where upstream passes NULL.
pub fn libinput_event_to_str(
    ev: &LibinputEvent,
    event_repeat_count: usize,
    options: Option<&LibinputPrintOptions>,
) -> String {
    use LibinputEventType as T;
    let type_ = libinput_event_get_type(ev);
    let event_header = print_event_header(ev, event_repeat_count);

    let opts = LibinputPrintOptions {
        start_time: options.map_or(0, |o| o.start_time),
        show_keycodes: options.is_none_or(|o| o.show_keycodes),
        screen_width: options
            .filter(|o| o.screen_width > 0)
            .map_or(100, |o| o.screen_width),
        screen_height: options
            .filter(|o| o.screen_height > 0)
            .map_or(100, |o| o.screen_height),
    };

    let event_str = match type_ {
        T::None => panic!("abort"),
        T::DeviceAdded | T::DeviceRemoved => print_device_notify(ev),
        T::KeyboardKey => print_key_event(ev, &opts),
        T::PointerMotion => print_motion_event(ev, &opts),
        T::PointerMotionAbsolute => print_absmotion_event(ev, &opts),
        T::PointerButton => print_pointer_button_event(ev, &opts),
        T::PointerAxis => print_legacy_pointer_axis_event(ev, &opts),
        T::PointerScrollWheel | T::PointerScrollFinger | T::PointerScrollContinuous => {
            print_pointer_axis_event(ev, &opts)
        }
        T::TouchDown | T::TouchMotion | T::TouchUp | T::TouchCancel | T::TouchFrame => {
            print_touch_event(ev, &opts)
        }
        T::GestureSwipeBegin
        | T::GestureSwipeEnd
        | T::GesturePinchBegin
        | T::GesturePinchEnd
        | T::GestureHoldBegin
        | T::GestureHoldEnd => print_gesture_event_without_coords(ev, &opts),
        T::GestureSwipeUpdate | T::GesturePinchUpdate => print_gesture_event_with_coords(ev, &opts),
        T::TabletToolAxis => print_tablet_axis_event(ev, &opts),
        T::TabletToolProximity => print_proximity_event(ev, &opts),
        T::TabletToolTip => print_tablet_tip_event(ev, &opts),
        T::TabletToolButton => print_tablet_button_event(ev, &opts),
        T::TabletPadButton => print_tablet_pad_button_event(ev, &opts),
        T::TabletPadRing => print_tablet_pad_ring_event(ev, &opts),
        T::TabletPadStrip => print_tablet_pad_strip_event(ev, &opts),
        T::TabletPadKey => print_tablet_pad_key_event(ev, &opts),
        T::TabletPadDial => print_tablet_pad_dial_event(ev, &opts),
        T::SwitchToggle => print_switch_event(ev, &opts),
    };

    format!("{event_header} {event_str}")
}
