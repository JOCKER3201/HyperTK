// Ported from libinput 1.31.3 (MIT):
//   src/evdev-middle-button.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the state lives in `EvdevDevice::middlebutton` (a `Mut`); the handlers return `bool` for upstream's 0/1 `int`.

use crate::evdev::*;
use crate::evdev_frame::*;
use crate::libinput::{
    LibinputButtonState, LibinputConfigMiddleEmulationState, LibinputConfigStatus,
};
use crate::libinput_private::ConfigMiddleEmulation;
use crate::timer::{libinput_timer_cancel, libinput_timer_init, libinput_timer_set};
use crate::util_bits::bit;
use crate::util_time::{Usec, usec_add, usec_from_millis};
use crate::{evdev_log_bug_libinput, evdev_log_debug};
use std::rc::Rc;

fn middlebutton_timeout() -> Usec {
    usec_from_millis(50)
}

// BEFORE YOU EDIT THIS FILE, look at the state diagram in
// doc/middle-button-emulation-state-machine.svg (generated with https://www.diagrams.net).
//
// Any changes in this file must be represented in the diagram.
//
// Note in regards to the state machine: it only handles left, right and emulated middle button
// clicks, all other button events are passed through. When in the PASSTHROUGH state, all events
// are passed through as-is.

fn middlebutton_state_to_str(state: EvdevMiddlebuttonState) -> &'static str {
    use EvdevMiddlebuttonState as S;
    match state {
        S::Idle => "MIDDLEBUTTON_IDLE",
        S::LeftDown => "MIDDLEBUTTON_LEFT_DOWN",
        S::RightDown => "MIDDLEBUTTON_RIGHT_DOWN",
        S::Middle => "MIDDLEBUTTON_MIDDLE",
        S::LeftUpPending => "MIDDLEBUTTON_LEFT_UP_PENDING",
        S::RightUpPending => "MIDDLEBUTTON_RIGHT_UP_PENDING",
        S::Passthrough => "MIDDLEBUTTON_PASSTHROUGH",
        S::IgnoreLr => "MIDDLEBUTTON_IGNORE_LR",
        S::IgnoreL => "MIDDLEBUTTON_IGNORE_L",
        S::IgnoreR => "MIDDLEBUTTON_IGNORE_R",
    }
}

fn middlebutton_event_to_str(event: EvdevMiddlebuttonEvent) -> &'static str {
    use EvdevMiddlebuttonEvent as E;
    match event {
        E::LDown => "MIDDLEBUTTON_EVENT_L_DOWN",
        E::RDown => "MIDDLEBUTTON_EVENT_R_DOWN",
        E::Other => "MIDDLEBUTTON_EVENT_OTHER",
        E::LUp => "MIDDLEBUTTON_EVENT_L_UP",
        E::RUp => "MIDDLEBUTTON_EVENT_R_UP",
        E::Timeout => "MIDDLEBUTTON_EVENT_TIMEOUT",
        E::AllUp => "MIDDLEBUTTON_EVENT_ALL_UP",
    }
}

fn middlebutton_state_error(device: &EvdevDevice, event: EvdevMiddlebuttonEvent) {
    evdev_log_bug_libinput!(
        device,
        "Invalid event {} in middle btn state {}\n",
        middlebutton_event_to_str(event),
        middlebutton_state_to_str(device.middlebutton.borrow().state)
    );
}

fn middlebutton_timer_set(device: &EvdevDevice, now: Usec) {
    let timer = device.middlebutton.borrow().timer.clone();
    libinput_timer_set(&timer, usec_add(now, middlebutton_timeout()));
}

fn middlebutton_timer_cancel(device: &EvdevDevice) {
    let timer = device.middlebutton.borrow().timer.clone();
    libinput_timer_cancel(&timer);
}

fn middlebutton_set_state(device: &EvdevDevice, state: EvdevMiddlebuttonState, now: Usec) {
    use EvdevMiddlebuttonState as S;
    match state {
        S::LeftDown | S::RightDown => {
            middlebutton_timer_set(device, now);
            device.middlebutton.borrow_mut().first_event_time = now;
        }
        S::Idle
        | S::Middle
        | S::LeftUpPending
        | S::RightUpPending
        | S::Passthrough
        | S::IgnoreLr
        | S::IgnoreL
        | S::IgnoreR => {
            middlebutton_timer_cancel(device);
        }
    }

    device.middlebutton.borrow_mut().state = state;
}

fn middlebutton_post_event(
    device: &EvdevDevice,
    now: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    evdev_pointer_notify_button(device, now, button, state);
}

fn first_event_time(device: &EvdevDevice) -> Usec {
    device.middlebutton.borrow().first_event_time
}

fn evdev_middlebutton_idle_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => middlebutton_set_state(device, S::LeftDown, time),
        E::RDown => middlebutton_set_state(device, S::RightDown, time),
        E::Other => return false,
        E::RUp | E::LUp | E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => {}
    }

    true
}

fn evdev_middlebutton_ldown_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => middlebutton_state_error(device, event),
        E::RDown => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Middle, time);
        }
        E::Other => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Passthrough, time);
            return false;
        }
        E::RUp => middlebutton_state_error(device, event),
        E::LUp => {
            middlebutton_post_event(
                device,
                first_event_time(device),
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Pressed,
            );
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Released,
            );
            middlebutton_set_state(device, S::Idle, time);
        }
        E::Timeout => {
            middlebutton_post_event(
                device,
                first_event_time(device),
                evdev_usage_from(EVDEV_BTN_LEFT),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Passthrough, time);
        }
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_rdown_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Middle, time);
        }
        E::RDown => middlebutton_state_error(device, event),
        E::Other => {
            middlebutton_post_event(
                device,
                first_event_time(device),
                evdev_usage_from(EVDEV_BTN_RIGHT),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Passthrough, time);
            return false;
        }
        E::RUp => {
            middlebutton_post_event(
                device,
                first_event_time(device),
                evdev_usage_from(EVDEV_BTN_RIGHT),
                LibinputButtonState::Pressed,
            );
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_RIGHT),
                LibinputButtonState::Released,
            );
            middlebutton_set_state(device, S::Idle, time);
        }
        E::LUp => middlebutton_state_error(device, event),
        E::Timeout => {
            middlebutton_post_event(
                device,
                first_event_time(device),
                evdev_usage_from(EVDEV_BTN_RIGHT),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Passthrough, time);
        }
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_middle_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown | E::RDown => middlebutton_state_error(device, event),
        E::Other => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Released,
            );
            middlebutton_set_state(device, S::IgnoreLr, time);
            return false;
        }
        E::RUp => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Released,
            );
            middlebutton_set_state(device, S::LeftUpPending, time);
        }
        E::LUp => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Released,
            );
            middlebutton_set_state(device, S::RightUpPending, time);
        }
        E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_lup_pending_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => middlebutton_state_error(device, event),
        E::RDown => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Middle, time);
        }
        E::Other => {
            middlebutton_set_state(device, S::IgnoreL, time);
            return false;
        }
        E::RUp => middlebutton_state_error(device, event),
        E::LUp => middlebutton_set_state(device, S::Idle, time),
        E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_rup_pending_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => {
            middlebutton_post_event(
                device,
                time,
                evdev_usage_from(EVDEV_BTN_MIDDLE),
                LibinputButtonState::Pressed,
            );
            middlebutton_set_state(device, S::Middle, time);
        }
        E::RDown => middlebutton_state_error(device, event),
        E::Other => {
            middlebutton_set_state(device, S::IgnoreR, time);
            return false;
        }
        E::RUp => middlebutton_set_state(device, S::Idle, time),
        E::LUp => middlebutton_state_error(device, event),
        E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_passthrough_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown | E::RDown | E::Other | E::RUp | E::LUp => return false,
        E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => middlebutton_set_state(device, S::Idle, time),
    }

    true
}

fn evdev_middlebutton_ignore_lr_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown | E::RDown => middlebutton_state_error(device, event),
        E::Other => return false,
        E::RUp => middlebutton_set_state(device, S::IgnoreL, time),
        E::LUp => middlebutton_set_state(device, S::IgnoreR, time),
        E::Timeout => middlebutton_state_error(device, event),
        E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_ignore_l_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => middlebutton_state_error(device, event),
        E::RDown => return false,
        E::Other | E::RUp => return false,
        E::LUp => middlebutton_set_state(device, S::Passthrough, time),
        E::Timeout | E::AllUp => middlebutton_state_error(device, event),
    }

    true
}

fn evdev_middlebutton_ignore_r_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    use EvdevMiddlebuttonState as S;
    match event {
        E::LDown => return false,
        E::RDown => middlebutton_state_error(device, event),
        E::Other => return false,
        E::RUp => middlebutton_set_state(device, S::Passthrough, time),
        E::LUp => return false,
        E::Timeout | E::AllUp => {}
    }

    true
}

fn evdev_middlebutton_handle_event(
    device: &EvdevDevice,
    time: Usec,
    event: EvdevMiddlebuttonEvent,
) -> bool {
    use EvdevMiddlebuttonState as S;
    let current = device.middlebutton.borrow().state;

    let rc = match current {
        S::Idle => evdev_middlebutton_idle_handle_event(device, time, event),
        S::LeftDown => evdev_middlebutton_ldown_handle_event(device, time, event),
        S::RightDown => evdev_middlebutton_rdown_handle_event(device, time, event),
        S::Middle => evdev_middlebutton_middle_handle_event(device, time, event),
        S::LeftUpPending => evdev_middlebutton_lup_pending_handle_event(device, time, event),
        S::RightUpPending => evdev_middlebutton_rup_pending_handle_event(device, time, event),
        S::Passthrough => evdev_middlebutton_passthrough_handle_event(device, time, event),
        S::IgnoreLr => evdev_middlebutton_ignore_lr_handle_event(device, time, event),
        S::IgnoreL => evdev_middlebutton_ignore_l_handle_event(device, time, event),
        S::IgnoreR => evdev_middlebutton_ignore_r_handle_event(device, time, event),
    };
    // PORT: the "Invalid middle button state" default branch cannot be reached with a Rust enum.

    evdev_log_debug!(
        device,
        "middlebutton state: {} → {} → {}, rc {}\n",
        middlebutton_state_to_str(current),
        middlebutton_event_to_str(event),
        middlebutton_state_to_str(device.middlebutton.borrow().state),
        rc as i32
    );

    rc
}

fn evdev_middlebutton_apply_config(device: &EvdevDevice) {
    let mut mb = device.middlebutton.borrow_mut(); // leaf
    if mb.want_enabled == mb.enabled {
        return;
    }

    if mb.button_mask != 0 {
        return;
    }

    mb.enabled = mb.want_enabled;
}

pub fn evdev_middlebutton_filter_button(
    device: &EvdevDevice,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) -> bool {
    use EvdevMiddlebuttonEvent as E;
    let is_press = state == LibinputButtonState::Pressed;
    let btnbit = evdev_usage_enum(button).wrapping_sub(EVDEV_BTN_LEFT);

    if !device.middlebutton.borrow().enabled {
        return false;
    }

    let event = match evdev_usage_enum(button) {
        EVDEV_BTN_LEFT => {
            if is_press {
                E::LDown
            } else {
                E::LUp
            }
        }
        EVDEV_BTN_RIGHT => {
            if is_press {
                E::RDown
            } else {
                E::RUp
            }
        }
        // BTN_MIDDLE counts as "other" and resets middle button emulation
        _ => E::Other,
    };

    if evdev_usage_lt(button, EVDEV_BTN_LEFT) || btnbit >= u32::BITS {
        evdev_log_bug_libinput!(
            device,
            "Button mask too small for {}\n",
            evdev_usage_code_name(button).unwrap_or("?")
        );
        return true;
    }

    let rc = evdev_middlebutton_handle_event(device, time, event);

    let old_mask = device.middlebutton.borrow().button_mask;
    if is_press {
        device.middlebutton.borrow_mut().button_mask |= bit(btnbit);
    } else {
        device.middlebutton.borrow_mut().button_mask &= !bit(btnbit);
    }

    let new_mask = device.middlebutton.borrow().button_mask;
    if old_mask != new_mask && new_mask == 0 {
        evdev_middlebutton_handle_event(device, time, E::AllUp);
        evdev_middlebutton_apply_config(device);
    }

    rc
}

fn evdev_middlebutton_handle_timeout(device: &EvdevDevice, now: Usec) {
    evdev_middlebutton_handle_event(device, now, EvdevMiddlebuttonEvent::Timeout);
}

pub fn evdev_middlebutton_is_available(_device: &EvdevDevice) -> i32 {
    1
}

fn evdev_middlebutton_set(
    device: &EvdevDevice,
    enable: LibinputConfigMiddleEmulationState,
) -> LibinputConfigStatus {
    match enable {
        LibinputConfigMiddleEmulationState::Enabled => {
            device.middlebutton.borrow_mut().want_enabled = true
        }
        LibinputConfigMiddleEmulationState::Disabled => {
            device.middlebutton.borrow_mut().want_enabled = false
        }
    }
    // PORT: the INVALID return for out-of-range enum values cannot happen in Rust.

    evdev_middlebutton_apply_config(device);

    LibinputConfigStatus::Success
}

pub fn evdev_middlebutton_get(device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
    if device.middlebutton.borrow().want_enabled {
        LibinputConfigMiddleEmulationState::Enabled
    } else {
        LibinputConfigMiddleEmulationState::Disabled
    }
}

pub fn evdev_middlebutton_get_default(device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
    if device.middlebutton.borrow().enabled_default {
        LibinputConfigMiddleEmulationState::Enabled
    } else {
        LibinputConfigMiddleEmulationState::Disabled
    }
}

/// The middle-emulation config of `evdev_init_middlebutton`.
pub struct EvdevMiddlebuttonConfig;

impl ConfigMiddleEmulation for EvdevMiddlebuttonConfig {
    fn available(&self, device: &EvdevDevice) -> i32 {
        evdev_middlebutton_is_available(device)
    }

    fn set(
        &self,
        device: &EvdevDevice,
        state: LibinputConfigMiddleEmulationState,
    ) -> LibinputConfigStatus {
        evdev_middlebutton_set(device, state)
    }

    fn get(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
        evdev_middlebutton_get(device)
    }

    fn get_default(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
        evdev_middlebutton_get_default(device)
    }
}

pub fn evdev_init_middlebutton(device: &EvdevDevice, enable: bool, want_config: bool) {
    let timer_name = format!("{} middlebutton", evdev_device_get_sysname(device));
    let weak = device.base.self_.get();
    let timer = libinput_timer_init(
        &evdev_libinput_context(device),
        &timer_name,
        Rc::new(move |now| {
            if let Some(d) = weak.try_pin() {
                evdev_middlebutton_handle_timeout(&d, now);
            }
        }),
    );
    {
        let mut mb = device.middlebutton.borrow_mut(); // leaf
        mb.timer = timer;
        mb.enabled_default = enable;
        mb.want_enabled = enable;
        mb.enabled = enable;
    }

    if !want_config {
        return;
    }

    device
        .base
        .config
        .middle_emulation
        .set(Some(Rc::new(EvdevMiddlebuttonConfig)));
}
