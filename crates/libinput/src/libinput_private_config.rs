// Ported from libinput 1.31.3 (MIT):
//   src/libinput-private-config.h
//   src/libinput-private-config.c
// See LICENSES/libinput-MIT.txt.

use crate::evdev::EvdevDevice;
use crate::libinput::LibinputConfigStatus;

/// `enum libinput_config_hold_state`.
/// PORT: a newtype over the raw value instead of a closed enum, so `libinput_device_config_gesture_set_hold_enabled`
/// PORT: can reject out-of-range values with `LIBINPUT_CONFIG_STATUS_INVALID` like the C API does (same pattern as
/// PORT: `LibinputConfigDwtState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibinputConfigHoldState(pub u32);

#[allow(non_upper_case_globals)]
impl LibinputConfigHoldState {
    /// Hold gestures are to be disabled, or are currently disabled
    pub const Disabled: LibinputConfigHoldState = LibinputConfigHoldState(0);
    /// Hold gestures are to be enabled, or are currently disabled
    pub const Enabled: LibinputConfigHoldState = LibinputConfigHoldState(1);
}

pub fn libinput_device_config_gesture_hold_is_available(device: &EvdevDevice) -> i32 {
    if crate::libinput::libinput_device_has_capability(
        device,
        crate::libinput::LibinputDeviceCapability::Gesture,
    ) == 0
    {
        return 0;
    }
    // Upstream dereferences config.gesture unconditionally for gesture devices; a missing table panics here.
    if device
        .base
        .config
        .gesture
        .get()
        .expect("gesture config")
        .get_hold_default(device)
        == LibinputConfigHoldState::Disabled
    {
        return 0;
    }
    1
}

pub fn libinput_device_config_gesture_set_hold_enabled(
    device: &EvdevDevice,
    enable: LibinputConfigHoldState,
) -> LibinputConfigStatus {
    if enable != LibinputConfigHoldState::Enabled && enable != LibinputConfigHoldState::Disabled {
        return LibinputConfigStatus::Invalid;
    }

    if libinput_device_config_gesture_hold_is_available(device) == 0 {
        return if enable == LibinputConfigHoldState::Enabled {
            LibinputConfigStatus::Unsupported
        } else {
            LibinputConfigStatus::Success
        };
    }
    device
        .base
        .config
        .gesture
        .get()
        .unwrap()
        .set_hold_enabled(device, enable)
}

pub fn libinput_device_config_gesture_get_hold_enabled(
    device: &EvdevDevice,
) -> LibinputConfigHoldState {
    if libinput_device_config_gesture_hold_is_available(device) == 0 {
        return LibinputConfigHoldState::Disabled;
    }
    device
        .base
        .config
        .gesture
        .get()
        .unwrap()
        .get_hold_enabled(device)
}

pub fn libinput_device_config_gesture_get_hold_default_enabled(
    device: &EvdevDevice,
) -> LibinputConfigHoldState {
    if libinput_device_config_gesture_hold_is_available(device) == 0 {
        return LibinputConfigHoldState::Disabled;
    }
    device
        .base
        .config
        .gesture
        .get()
        .unwrap()
        .get_hold_default(device)
}
