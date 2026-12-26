// Ported from libinput 1.31.3 (MIT):
//   test/litest.h (the static inline helpers: litest_enable_*, litest_disable_*, litest_has_*, litest_sendevents_*,
//                  litest_touchpad_is_external, litest_slot_count, litest_has_palm_detect_size, litest_send_file)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the helpers take the libinput device of the litest device where upstream takes `dev` and use
// PORT: `dev.libinput_device()` where upstream does.

//! Configuration helpers that tests share.

use super::litest::LitestDevice;
use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private_config::{
    LibinputConfigHoldState, libinput_device_config_gesture_set_hold_enabled,
};

pub const VENDOR_ID_APPLE: u32 = 0x5ac;
pub const VENDOR_ID_WACOM: u32 = 0x56a;

#[track_caller]
fn assert_success(status: LibinputConfigStatus) {
    assert_eq!(status, LibinputConfigStatus::Success);
}

/// `litest_enable_3fg_drag`: `nfingers` is 3 or 4.
#[track_caller]
pub fn litest_enable_3fg_drag(device: &EvdevDevice, nfingers: u32) {
    let enabled = match nfingers {
        3 => LibinputConfig3fgDragState::Enabled3fg,
        4 => LibinputConfig3fgDragState::Enabled4fg,
        _ => panic!("aborting: Invalid finger count"),
    };
    assert_success(libinput_device_config_3fg_drag_set_enabled(device, enabled));
}

/// `litest_enable_tap`
#[track_caller]
pub fn litest_enable_tap(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_enabled(
        device,
        LibinputConfigTapState::Enabled,
    ));
}

/// `litest_disable_tap`
#[track_caller]
pub fn litest_disable_tap(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_enabled(
        device,
        LibinputConfigTapState::Disabled,
    ));
}

/// `litest_set_tap_map`
#[track_caller]
pub fn litest_set_tap_map(device: &EvdevDevice, map: LibinputConfigTapButtonMap) {
    assert_success(libinput_device_config_tap_set_button_map(device, map));
}

/// `litest_enable_tap_drag`
#[track_caller]
pub fn litest_enable_tap_drag(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_drag_enabled(
        device,
        LibinputConfigDragState::Enabled,
    ));
}

/// `litest_disable_tap_drag`
#[track_caller]
pub fn litest_disable_tap_drag(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_drag_enabled(
        device,
        LibinputConfigDragState::Disabled,
    ));
}

/// `litest_has_2fg_scroll`
pub fn litest_has_2fg_scroll(dev: &LitestDevice) -> bool {
    libinput_device_config_scroll_get_methods(&dev.libinput_device())
        & (LibinputConfigScrollMethod::TwoFg as u32)
        != 0
}

/// `litest_enable_2fg_scroll`
#[track_caller]
pub fn litest_enable_2fg_scroll(dev: &LitestDevice) {
    let device = &dev.libinput_device();
    assert_success(libinput_device_config_scroll_set_method(
        device,
        LibinputConfigScrollMethod::TwoFg,
    ));
    libinput_device_config_scroll_set_natural_scroll_enabled(device, 0);
}

/// `litest_enable_edge_scroll`
#[track_caller]
pub fn litest_enable_edge_scroll(dev: &LitestDevice) {
    let device = &dev.libinput_device();
    assert_success(libinput_device_config_scroll_set_method(
        device,
        LibinputConfigScrollMethod::Edge,
    ));
    libinput_device_config_scroll_set_natural_scroll_enabled(device, 0);
}

/// `litest_has_clickfinger`
pub fn litest_has_clickfinger(dev: &LitestDevice) -> bool {
    libinput_device_config_click_get_methods(&dev.libinput_device())
        & (LibinputConfigClickMethod::Clickfinger as u32)
        != 0
}

/// `litest_has_btnareas`
pub fn litest_has_btnareas(dev: &LitestDevice) -> bool {
    libinput_device_config_click_get_methods(&dev.libinput_device())
        & (LibinputConfigClickMethod::ButtonAreas as u32)
        != 0
}

/// `litest_enable_clickfinger`
#[track_caller]
pub fn litest_enable_clickfinger(dev: &LitestDevice) {
    assert_success(libinput_device_config_click_set_method(
        &dev.libinput_device(),
        LibinputConfigClickMethod::Clickfinger,
    ));
}

/// `litest_set_clickfinger_map`
#[track_caller]
pub fn litest_set_clickfinger_map(dev: &LitestDevice, map: LibinputConfigClickfingerButtonMap) {
    assert_success(libinput_device_config_click_set_clickfinger_button_map(
        &dev.libinput_device(),
        map,
    ));
}

/// `litest_enable_buttonareas`
#[track_caller]
pub fn litest_enable_buttonareas(dev: &LitestDevice) {
    assert_success(libinput_device_config_click_set_method(
        &dev.libinput_device(),
        LibinputConfigClickMethod::ButtonAreas,
    ));
}

/// `litest_enable_drag_lock_sticky`
#[track_caller]
pub fn litest_enable_drag_lock_sticky(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_drag_lock_enabled(
        device,
        LibinputConfigDragLockState::EnabledSticky,
    ));
}

/// `litest_enable_drag_lock`
#[track_caller]
pub fn litest_enable_drag_lock(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_drag_lock_enabled(
        device,
        LibinputConfigDragLockState::EnabledTimeout,
    ));
}

/// `litest_disable_drag_lock`
#[track_caller]
pub fn litest_disable_drag_lock(device: &EvdevDevice) {
    assert_success(libinput_device_config_tap_set_drag_lock_enabled(
        device,
        LibinputConfigDragLockState::Disabled,
    ));
}

/// `litest_enable_middleemu`
#[track_caller]
pub fn litest_enable_middleemu(dev: &LitestDevice) {
    assert_success(libinput_device_config_middle_emulation_set_enabled(
        &dev.libinput_device(),
        LibinputConfigMiddleEmulationState::Enabled,
    ));
}

/// `litest_disable_middleemu`
#[track_caller]
pub fn litest_disable_middleemu(dev: &LitestDevice) {
    assert_success(libinput_device_config_middle_emulation_set_enabled(
        &dev.libinput_device(),
        LibinputConfigMiddleEmulationState::Disabled,
    ));
}

/// `litest_sendevents_off`
#[track_caller]
pub fn litest_sendevents_off(dev: &LitestDevice) {
    assert_success(libinput_device_config_send_events_set_mode(
        &dev.libinput_device(),
        LIBINPUT_CONFIG_SEND_EVENTS_DISABLED,
    ));
}

/// `litest_sendevents_on`
#[track_caller]
pub fn litest_sendevents_on(dev: &LitestDevice) {
    assert_success(libinput_device_config_send_events_set_mode(
        &dev.libinput_device(),
        LIBINPUT_CONFIG_SEND_EVENTS_ENABLED,
    ));
}

/// `litest_sendevents_ext_mouse`
#[track_caller]
pub fn litest_sendevents_ext_mouse(dev: &LitestDevice) {
    assert_success(libinput_device_config_send_events_set_mode(
        &dev.libinput_device(),
        LIBINPUT_CONFIG_SEND_EVENTS_DISABLED_ON_EXTERNAL_MOUSE,
    ));
}

/// `litest_enable_hold_gestures`
#[track_caller]
pub fn litest_enable_hold_gestures(device: &EvdevDevice) {
    assert_success(libinput_device_config_gesture_set_hold_enabled(
        device,
        LibinputConfigHoldState::Enabled,
    ));
}

/// `litest_disable_hold_gestures`
#[track_caller]
pub fn litest_disable_hold_gestures(device: &EvdevDevice) {
    assert_success(libinput_device_config_gesture_set_hold_enabled(
        device,
        LibinputConfigHoldState::Disabled,
    ));
}

/// `litest_touchpad_is_external`
pub fn litest_touchpad_is_external(dev: &LitestDevice) -> bool {
    if libinput_device_get_id_vendor(&dev.libinput_device()) == VENDOR_ID_WACOM {
        return true;
    }

    let udev_device = libinput_device_get_udev_device(&dev.libinput_device()).expect("udev device");
    udev_device.property_value("ID_INPUT_TOUCHPAD_INTEGRATION") == Some("external")
}

/// `litest_slot_count`
pub fn litest_slot_count(dev: &LitestDevice) -> i32 {
    dev.slot_count()
}

/// `litest_has_palm_detect_size`
pub fn litest_has_palm_detect_size(dev: &LitestDevice) -> bool {
    let vendor = libinput_device_get_id_vendor(&dev.libinput_device());
    let bustype = dev.desc.borrow().get_id_bustype();
    if vendor == VENDOR_ID_WACOM {
        return false;
    }
    if bustype == i32::from(hypertk_evdev::BUS_BLUETOOTH) {
        return false;
    }
    if vendor == VENDOR_ID_APPLE {
        return false;
    }

    match libinput_device_get_size(&dev.libinput_device()) {
        Some((width, _height)) => width >= 70.0,
        None => false,
    }
}

/// `litest_send_file`: copies the next chunk (at most 40960 bytes) of `fd` to `sock`, returning the bytes written.
pub fn litest_send_file(
    sock: &mut impl std::io::Write,
    fd: &mut impl std::io::Read,
) -> std::io::Result<usize> {
    let mut buf = vec![0u8; 40960];
    let n = fd.read(&mut buf)?;
    assert!(n > 0, "litest_send_file: nothing to send");
    sock.write(&buf[..n])
}
