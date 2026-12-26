// Ported from libinput 1.31.3 (MIT):
//   src/evdev-mt-touchpad-buttons.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct tp_touch *` parameters are touch indices; the per-touch timer captures the index.
// PORT: The click-method and clickpad middle-emulation config tables hold the dispatch handle.
// PORT: `evdev_to_left_handed` and the middle-button state are read from the evdev device; a bare
// PORT: `Tp` in unit tests uses its `device_left_handed_enabled`/`device_middlebutton_want_enabled`.

// Early returns, late initializations and duplicated branches mirror upstream's statements.
#![allow(
    clippy::needless_late_init,
    clippy::needless_return,
    clippy::if_same_then_else
)]

use std::rc::Rc;

use hyperwm_utils::memory::{Sp, Wp};

use crate::evdev::EvdevDevice;
use crate::evdev_frame::*;
use crate::evdev_middle_button::{
    evdev_init_middlebutton, evdev_middlebutton_get, evdev_middlebutton_get_default,
    evdev_middlebutton_is_available,
};
use crate::evdev_mt_touchpad::*;
use crate::evdev_mt_touchpad_edge_scroll::tp_edge_scroll_stop_events;
use crate::evdev_mt_touchpad_thumb::tp_thumb_ignored;
use crate::libinput::{
    LibinputButtonState, LibinputConfigClickMethod, LibinputConfigClickfingerButtonMap,
    LibinputConfigMiddleEmulationState, LibinputConfigStatus,
};
use crate::libinput_private::{ConfigClickMethod, ConfigMiddleEmulation, DeviceCoords, PhysCoords};
use crate::quirks::Quirk;
use crate::timer::{LibinputTimer, libinput_timer_init};
use crate::util_bits::bit;
use crate::util_time::*;

const DEFAULT_BUTTON_ENTER_TIMEOUT: Usec = Usec(100 * 1000);
const DEFAULT_BUTTON_LEAVE_TIMEOUT: Usec = Usec(300 * 1000);
const INPUT_PROP_BUTTONPAD: u16 = 0x02;
const INPUT_PROP_TOPBUTTONPAD: u16 = 0x04;
const EV_KEY: u16 = 0x01;
/// `VENDOR_ID_APPLE` (libinput-util.h).
const VENDOR_ID_APPLE: i32 = 0x5ac;

// BEFORE YOU EDIT THIS FILE, look at the state diagram in
// doc/touchpad-softbutton-state-machine.svg (generated with
// https://www.diagrams.net).
// Any changes in this file must be represented in the diagram.
//
// The state machine only affects the soft button area code.

fn button_state_to_str(state: ButtonState) -> &'static str {
    match state {
        ButtonState::None => "BUTTON_STATE_NONE",
        ButtonState::Area => "BUTTON_STATE_AREA",
        ButtonState::Bottom => "BUTTON_STATE_BOTTOM",
        ButtonState::Top => "BUTTON_STATE_TOP",
        ButtonState::TopNew => "BUTTON_STATE_TOP_NEW",
        ButtonState::TopToIgnore => "BUTTON_STATE_TOP_TO_IGNORE",
        ButtonState::Ignore => "BUTTON_STATE_IGNORE",
    }
}

fn button_event_to_str(event: ButtonEvent) -> &'static str {
    match event {
        ButtonEvent::InBottomR => "BUTTON_EVENT_IN_BOTTOM_R",
        ButtonEvent::InBottomM => "BUTTON_EVENT_IN_BOTTOM_M",
        ButtonEvent::InBottomL => "BUTTON_EVENT_IN_BOTTOM_L",
        ButtonEvent::InTopR => "BUTTON_EVENT_IN_TOP_R",
        ButtonEvent::InTopM => "BUTTON_EVENT_IN_TOP_M",
        ButtonEvent::InTopL => "BUTTON_EVENT_IN_TOP_L",
        ButtonEvent::InArea => "BUTTON_EVENT_IN_AREA",
        ButtonEvent::Up => "BUTTON_EVENT_UP",
        ButtonEvent::Press => "BUTTON_EVENT_PRESS",
        ButtonEvent::Release => "BUTTON_EVENT_RELEASE",
        ButtonEvent::Timeout => "BUTTON_EVENT_TIMEOUT",
    }
}

fn is_inside_bottom_button_area(tp: &Tp, t: &TpTouch) -> bool {
    t.point.y >= tp.buttons.bottom_area.top_edge
}

fn is_inside_bottom_right_area(tp: &Tp, t: &TpTouch) -> bool {
    is_inside_bottom_button_area(tp, t) && t.point.x > tp.buttons.bottom_area.rightbutton_left_edge
}

fn is_inside_bottom_middle_area(tp: &Tp, t: &TpTouch) -> bool {
    is_inside_bottom_button_area(tp, t)
        && !is_inside_bottom_right_area(tp, t)
        && t.point.x > tp.buttons.bottom_area.middlebutton_left_edge
}

fn is_inside_top_button_area(tp: &Tp, t: &TpTouch) -> bool {
    t.point.y <= tp.buttons.top_area.bottom_edge
}

fn is_inside_top_right_area(tp: &Tp, t: &TpTouch) -> bool {
    is_inside_top_button_area(tp, t) && t.point.x > tp.buttons.top_area.rightbutton_left_edge
}

fn is_inside_top_middle_area(tp: &Tp, t: &TpTouch) -> bool {
    is_inside_top_button_area(tp, t)
        && t.point.x >= tp.buttons.top_area.leftbutton_right_edge
        && t.point.x <= tp.buttons.top_area.rightbutton_left_edge
}

fn tp_button_set_enter_timer(tp: &Tp, t: usize, time: Usec) {
    tp_timer_set(
        &tp.touches[t].button.timer,
        usec_add(time, DEFAULT_BUTTON_ENTER_TIMEOUT),
    );
}

fn tp_button_set_leave_timer(tp: &Tp, t: usize, time: Usec) {
    tp_timer_set(
        &tp.touches[t].button.timer,
        usec_add(time, DEFAULT_BUTTON_LEAVE_TIMEOUT),
    );
}

/// tp_button_set_state, change state and implement on-entry behavior
/// as described in the state machine diagram.
fn tp_button_set_state(
    tp: &mut Tp,
    t: usize,
    new_state: ButtonState,
    event: ButtonEvent,
    time: Usec,
) {
    tp_timer_cancel(&tp.touches[t].button.timer);

    tp.touches[t].button.state = new_state;

    match new_state {
        // PORT: upstream stores 0 (no event), represented by `Up` (see `ButtonEvent`).
        ButtonState::None => tp.touches[t].button.current = ButtonEvent::Up,
        ButtonState::Area => tp.touches[t].button.current = ButtonEvent::InArea,
        ButtonState::Bottom => tp.touches[t].button.current = event,
        ButtonState::Top => {}
        ButtonState::TopNew => {
            tp.touches[t].button.current = event;
            tp_button_set_enter_timer(tp, t, time);
        }
        ButtonState::TopToIgnore => tp_button_set_leave_timer(tp, t, time),
        ButtonState::Ignore => tp.touches[t].button.current = ButtonEvent::Up,
    }
}

fn tp_button_none_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR | E::InBottomM | E::InBottomL => {
            tp_button_set_state(tp, t, ButtonState::Bottom, event, time)
        }
        E::InTopR | E::InTopM | E::InTopL => {
            tp_button_set_state(tp, t, ButtonState::TopNew, event, time)
        }
        E::InArea => tp_button_set_state(tp, t, ButtonState::Area, event, time),
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press | E::Release | E::Timeout => {}
    }
}

fn tp_button_area_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR
        | E::InBottomM
        | E::InBottomL
        | E::InTopR
        | E::InTopM
        | E::InTopL
        | E::InArea => {}
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press | E::Release | E::Timeout => {}
    }
}

/// Release any button in the bottom area, provided it started within a
/// threshold around start_time (i.e. simultaneously with the other touch
/// that triggered this call).
fn tp_button_release_other_bottom_touches(tp: &mut Tp, other_start_time: Usec) {
    for t in tp.touches.iter_mut() {
        if t.button.state != ButtonState::Bottom || t.button.has_moved {
            continue;
        }

        let tdelta = if usec_cmp(other_start_time, t.button.initial_time) > 0 {
            usec_delta(other_start_time, t.button.initial_time)
        } else {
            usec_delta(t.button.initial_time, other_start_time)
        };

        if usec_cmp(tdelta, usec_from_millis(80)) > 0 {
            continue;
        }

        t.button.has_moved = true;
    }
}

fn tp_button_bottom_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR | E::InBottomM | E::InBottomL => {
            if event != tp.touches[t].button.current {
                tp_button_set_state(tp, t, ButtonState::Bottom, event, time);
            }
        }
        E::InTopR | E::InTopM | E::InTopL | E::InArea => {
            tp_button_set_state(tp, t, ButtonState::Area, event, time);

            // We just transitioned one finger from BOTTOM to AREA,
            // if there are other fingers in BOTTOM that started
            // simultaneously with this finger, release those fingers
            // because they're part of a gesture.
            let initial_time = tp.touches[t].button.initial_time;
            tp_button_release_other_bottom_touches(tp, initial_time);
        }
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press | E::Release | E::Timeout => {}
    }
}

fn tp_button_top_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR | E::InBottomM | E::InBottomL => {
            tp_button_set_state(tp, t, ButtonState::TopToIgnore, event, time)
        }
        E::InTopR | E::InTopM | E::InTopL => {
            if event != tp.touches[t].button.current {
                tp_button_set_state(tp, t, ButtonState::TopNew, event, time);
            }
        }
        E::InArea => tp_button_set_state(tp, t, ButtonState::TopToIgnore, event, time),
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press | E::Release | E::Timeout => {}
    }
}

fn tp_button_top_new_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR | E::InBottomM | E::InBottomL => {
            tp_button_set_state(tp, t, ButtonState::Area, event, time)
        }
        E::InTopR | E::InTopM | E::InTopL => {
            if event != tp.touches[t].button.current {
                tp_button_set_state(tp, t, ButtonState::TopNew, event, time);
            }
        }
        E::InArea => tp_button_set_state(tp, t, ButtonState::Area, event, time),
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press => tp_button_set_state(tp, t, ButtonState::Top, event, time),
        E::Release => {}
        E::Timeout => tp_button_set_state(tp, t, ButtonState::Top, event, time),
    }
}

fn tp_button_top_to_ignore_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InTopR | E::InTopM | E::InTopL => {
            if event == tp.touches[t].button.current {
                tp_button_set_state(tp, t, ButtonState::Top, event, time);
            } else {
                tp_button_set_state(tp, t, ButtonState::TopNew, event, time);
            }
        }
        E::InBottomR | E::InBottomM | E::InBottomL | E::InArea => {}
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press | E::Release => {}
        E::Timeout => tp_button_set_state(tp, t, ButtonState::Ignore, event, time),
    }
}

fn tp_button_ignore_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    use ButtonEvent as E;
    match event {
        E::InBottomR
        | E::InBottomM
        | E::InBottomL
        | E::InTopR
        | E::InTopM
        | E::InTopL
        | E::InArea => {}
        E::Up => tp_button_set_state(tp, t, ButtonState::None, event, time),
        E::Press => tp.touches[t].button.current = ButtonEvent::InArea,
        E::Release => {}
        E::Timeout => {}
    }
}

fn tp_button_handle_event(tp: &mut Tp, t: usize, event: ButtonEvent, time: Usec) {
    let current = tp.touches[t].button.state;

    match current {
        ButtonState::None => tp_button_none_handle_event(tp, t, event, time),
        ButtonState::Area => tp_button_area_handle_event(tp, t, event, time),
        ButtonState::Bottom => tp_button_bottom_handle_event(tp, t, event, time),
        ButtonState::Top => tp_button_top_handle_event(tp, t, event, time),
        ButtonState::TopNew => tp_button_top_new_handle_event(tp, t, event, time),
        ButtonState::TopToIgnore => tp_button_top_to_ignore_handle_event(tp, t, event, time),
        ButtonState::Ignore => tp_button_ignore_handle_event(tp, t, event, time),
    }

    if current != tp.touches[t].button.state {
        tp_log_debug!(
            tp,
            "button state: touch {} from {:<20} event {:<24} to {:<20}\n",
            tp.touches[t].index,
            button_state_to_str(current),
            button_event_to_str(event),
            button_state_to_str(tp.touches[t].button.state)
        );
    }
}

fn tp_button_check_for_movement(tp: &mut Tp, t: usize) {
    if tp.touches[t].button.has_moved {
        return;
    }

    match tp.touches[t].button.state {
        ButtonState::None
        | ButtonState::Area
        | ButtonState::Top
        | ButtonState::TopNew
        | ButtonState::TopToIgnore
        | ButtonState::Ignore => {
            // No point calculating if we're not going to use it
            return;
        }
        ButtonState::Bottom => {}
    }

    let touch = &tp.touches[t];
    let delta = DeviceCoords {
        x: touch.point.x - touch.button.initial.x,
        y: touch.point.y - touch.button.initial.y,
    };
    let mm = tp_unit_delta_to_mm(tp, &delta);
    let vector_length = mm.x.hypot(mm.y);

    if vector_length > 5.0 {
        // mm
        tp.touches[t].button.has_moved = true;
        let initial_time = tp.touches[t].button.initial_time;
        tp_button_release_other_bottom_touches(tp, initial_time);
    }
}

pub fn tp_button_handle_state(tp: &mut Tp, time: Usec) {
    for t in 0..tp.touches.len() {
        if tp.touches[t].state == TouchState::None || tp.touches[t].state == TouchState::Hovering {
            continue;
        }

        if tp.touches[t].state == TouchState::Begin {
            let touch = &mut tp.touches[t];
            touch.button.initial = touch.point;
            touch.button.initial_time = time;
            touch.button.has_moved = false;
        }

        if tp.touches[t].state == TouchState::End {
            tp_button_handle_event(tp, t, ButtonEvent::Up, time);
        } else if tp.touches[t].dirty {
            let event;

            if is_inside_bottom_button_area(tp, &tp.touches[t]) {
                if is_inside_bottom_right_area(tp, &tp.touches[t]) {
                    event = ButtonEvent::InBottomR;
                } else if is_inside_bottom_middle_area(tp, &tp.touches[t]) {
                    event = ButtonEvent::InBottomM;
                } else {
                    event = ButtonEvent::InBottomL;
                }

                // In the bottom area we check for movement
                // within the area. Top area - meh
                tp_button_check_for_movement(tp, t);
            } else if is_inside_top_button_area(tp, &tp.touches[t]) {
                if is_inside_top_right_area(tp, &tp.touches[t]) {
                    event = ButtonEvent::InTopR;
                } else if is_inside_top_middle_area(tp, &tp.touches[t]) {
                    event = ButtonEvent::InTopM;
                } else {
                    event = ButtonEvent::InTopL;
                }
            } else {
                event = ButtonEvent::InArea;
            }

            tp_button_handle_event(tp, t, event, time);
        }
        if tp.queued & TOUCHPAD_EVENT_BUTTON_RELEASE != 0 {
            tp_button_handle_event(tp, t, ButtonEvent::Release, time);
        }
        if tp.queued & TOUCHPAD_EVENT_BUTTON_PRESS != 0 {
            tp_button_handle_event(tp, t, ButtonEvent::Press, time);
        }
    }
}

fn tp_button_handle_timeout(tp: &mut Tp, t: usize, now: Usec) {
    tp_button_handle_event(tp, t, ButtonEvent::Timeout, now);
}

pub fn tp_process_button(tp: &mut Tp, e: &EvdevEvent, _time: Usec) {
    let mask = bit(evdev_usage_enum(e.usage) - EVDEV_BTN_LEFT);

    // Ignore other buttons on clickpads
    if tp.buttons.is_clickpad && evdev_usage_ne(e.usage, EVDEV_BTN_LEFT) {
        tp_log_bug_kernel!(
            tp,
            "received {} button event on a clickpad\n",
            evdev_event_get_code_name(e).unwrap_or("?")
        );
        return;
    }

    if e.value != 0 {
        tp.buttons.state |= mask;
        tp.queued |= TOUCHPAD_EVENT_BUTTON_PRESS;
    } else {
        tp.buttons.state &= !mask;
        tp.queued |= TOUCHPAD_EVENT_BUTTON_RELEASE;
    }
    tp_buttons_state_changed(tp);
}

pub fn tp_release_all_buttons(tp: &mut Tp, _time: Usec) {
    if tp.buttons.state != 0 {
        tp.buttons.state = 0;
        tp.queued |= TOUCHPAD_EVENT_BUTTON_RELEASE;
        tp_buttons_state_changed(tp);
    }
}

fn has_model_quirk(tp: &Tp, q: Quirk) -> bool {
    tp.device
        .try_pin()
        .is_some_and(|d| crate::libinput::libinput_device_has_model_quirk(&d, q))
}

fn tp_init_softbuttons(tp: &mut Tp) {
    let (width, height) = tp_get_size(tp).unwrap_or((0.0, 0.0));

    // button height: 10mm or 15% or the touchpad height,
    // whichever is smaller
    let mut mm = PhysCoords {
        x: width * 0.5,
        y: if height * 0.15 > 10.0 {
            height - 10.0
        } else {
            height * 0.85
        },
    };

    let edges = tp_mm_to_units(tp, &mm);
    tp.buttons.bottom_area.top_edge = edges.y;
    tp.buttons.bottom_area.rightbutton_left_edge = edges.x;

    tp.buttons.bottom_area.middlebutton_left_edge = i32::MAX;

    // if middlebutton emulation is enabled, don't init a software area
    let middlebutton_want_enabled = match tp.device.try_pin() {
        Some(device) => device.middlebutton.borrow().want_enabled,
        // PORT: a bare `Tp` in unit tests uses its mirror.
        None => tp.device_middlebutton_want_enabled,
    };
    if middlebutton_want_enabled {
        return;
    }

    // The middle button is 25% of the touchpad and centered. Many
    // touchpads don't have markings for the middle button at all so we
    // need to make it big enough to reliably hit it but not too big so
    // it takes away all the space.
    //
    // On touchpads with visible markings we reduce the size of the
    // middle button since users have a visual guide.
    let (mb_le, mb_re);
    if has_model_quirk(tp, Quirk::ModelTouchpadVisibleMarker) {
        mm.x = width / 2.0 - 5.0; // 10mm wide
        mb_le = tp_mm_to_units(tp, &mm).x;

        mm.x = width / 2.0 + 5.0; // 10mm wide
        mb_re = tp_mm_to_units(tp, &mm).x;
    } else {
        mm.x = width * 0.375;
        mb_le = tp_mm_to_units(tp, &mm).x;

        mm.x = width * 0.625;
        mb_re = tp_mm_to_units(tp, &mm).x;
    }

    tp.buttons.bottom_area.middlebutton_left_edge = mb_le;
    tp.buttons.bottom_area.rightbutton_left_edge = mb_re;
}

pub fn tp_init_top_softbuttons(tp: &mut Tp, topbutton_size_mult: f64) {
    if tp.buttons.has_topbuttons {
        // T440s has the top button line 5mm from the top, event
        // analysis has shown events to start down to ~10mm from the
        // top - which maps to 15%.  We allow the caller to enlarge the
        // area using a multiplier for the touchpad disabled case.
        let topsize_mm = 10.0 * topbutton_size_mult;

        let (width, _height) = tp_get_size(tp).unwrap_or((0.0, 0.0));

        let mut mm = PhysCoords {
            x: width * 0.60,
            y: topsize_mm,
        };
        let edges = tp_mm_to_units(tp, &mm);
        tp.buttons.top_area.bottom_edge = edges.y;
        tp.buttons.top_area.rightbutton_left_edge = edges.x;

        mm.x = width * 0.40;
        let edges = tp_mm_to_units(tp, &mm);
        tp.buttons.top_area.leftbutton_right_edge = edges.x;
    } else {
        tp.buttons.top_area.bottom_edge = i32::MIN;
    }
}

fn tp_button_config_click_get_methods(tp: &Tp) -> u32 {
    let mut methods = LibinputConfigClickMethod::None as u32;

    if tp.buttons.is_clickpad {
        methods |= LibinputConfigClickMethod::ButtonAreas as u32;
        if tp.has_mt {
            methods |= LibinputConfigClickMethod::Clickfinger as u32;
        }
    }

    if tp.model_flags.apple_touchpad_onebutton {
        methods |= LibinputConfigClickMethod::Clickfinger as u32;
    }

    methods
}

fn tp_switch_click_method(tp: &mut Tp) {
    // All we need to do when switching click methods is to change the
    // bottom_area.top_edge so that when in clickfinger mode the bottom
    // touchpad area is not dead wrt finger movement starting there.
    //
    // We do not need to take any state into account, fingers which are
    // already down will simply keep the state / area they have assigned
    // until they are released, and the post_button_events path is state
    // agnostic.
    match tp.buttons.click_method {
        LibinputConfigClickMethod::ButtonAreas => tp_init_softbuttons(tp),
        LibinputConfigClickMethod::Clickfinger | LibinputConfigClickMethod::None => {
            tp.buttons.bottom_area.top_edge = i32::MAX;
        }
    }
}

fn tp_click_get_default_method(tp: &Tp) -> LibinputConfigClickMethod {
    if has_model_quirk(tp, Quirk::ModelChromebook)
        || has_model_quirk(tp, Quirk::ModelSystem76Bonobo)
        || has_model_quirk(tp, Quirk::ModelSystem76Galago)
        || has_model_quirk(tp, Quirk::ModelSystem76Kudu)
        || has_model_quirk(tp, Quirk::ModelClevoW740su)
        || has_model_quirk(tp, Quirk::ModelAppleTouchpadOnebutton)
    {
        return LibinputConfigClickMethod::Clickfinger;
    }

    if !tp.buttons.is_clickpad {
        return LibinputConfigClickMethod::None;
    }

    if has_model_quirk(tp, Quirk::ModelAppleTouchpad) {
        return LibinputConfigClickMethod::Clickfinger;
    }

    LibinputConfigClickMethod::ButtonAreas
}

pub fn tp_clickpad_middlebutton_apply_config(tp: &mut Tp) {
    if !tp.buttons.is_clickpad || tp.buttons.state != 0 {
        return;
    }

    // PORT: a bare `Tp` in unit tests has no device and no middle-button state.
    let Some(device) = tp.device.try_pin() else {
        return;
    };

    let (want_enabled, enabled) = {
        let mb = device.middlebutton.borrow(); // leaf
        (mb.want_enabled, mb.enabled)
    };
    if want_enabled == enabled {
        return;
    }

    device.middlebutton.borrow_mut().enabled = want_enabled;
    if tp.buttons.click_method == LibinputConfigClickMethod::ButtonAreas {
        tp_init_softbuttons(tp);
    }
}

/// The clickpad's `ConfigMiddleEmulation` (`device->middlebutton.config` with the clickpad members).
pub struct TpClickpadMiddlebuttonConfig {
    pub tp: Wp<TpDispatch>,
}

impl ConfigMiddleEmulation for TpClickpadMiddlebuttonConfig {
    fn available(&self, device: &EvdevDevice) -> i32 {
        evdev_middlebutton_is_available(device)
    }
    fn set(
        &self,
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

        tp_clickpad_middlebutton_apply_config(&mut self.tp.pin().tp.borrow_mut());

        LibinputConfigStatus::Success
    }
    fn get(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
        evdev_middlebutton_get(device)
    }
    fn get_default(&self, device: &EvdevDevice) -> LibinputConfigMiddleEmulationState {
        evdev_middlebutton_get_default(device)
    }
}

fn tp_init_clickpad_middlebutton_emulation(tp: &mut Tp, device: &EvdevDevice) {
    {
        let mut mb = device.middlebutton.borrow_mut(); // leaf
        mb.enabled_default = false;
        mb.want_enabled = false;
        mb.enabled = false;
    }

    device
        .base
        .config
        .middle_emulation
        .set(Some(Rc::new(TpClickpadMiddlebuttonConfig {
            tp: tp.self_.clone(),
        })));
}

fn tp_init_middlebutton_emulation(tp: &mut Tp, evdev: &dyn TpEvdev) {
    // PORT: a bare `Tp` in unit tests has no device to hold the middle-button state.
    let Some(device) = tp.device.try_pin() else {
        return;
    };
    let enable_by_default;
    let want_config_option;

    // On clickpads we provide the config option but disable by default.
    // When enabled, the middle software button disappears
    if tp.buttons.is_clickpad {
        tp_init_clickpad_middlebutton_emulation(tp, &device);
        return;
    }

    // init middle button emulation on non-clickpads, but only if we
    // don't have a middle button. Exception: ALPS touchpads don't know
    // if they have a middle button, so we always want the option there
    // and enabled by default.
    if !evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_MIDDLE)) {
        enable_by_default = true;
        want_config_option = false;
    } else if crate::evdev::evdev_device_has_model_quirk(&device, Quirk::ModelAlpsSerialTouchpad) {
        enable_by_default = true;
        want_config_option = true;
    } else {
        return;
    }

    evdev_init_middlebutton(&device, enable_by_default, want_config_option);
}

fn tp_guess_clickpad(tp: &Tp, evdev: &dyn TpEvdev) -> bool {
    let has_left = evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_LEFT));
    let has_middle = evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_MIDDLE));
    let has_right = evdev.has_event_code(EV_KEY, code_of(EVDEV_BTN_RIGHT));

    let mut is_clickpad = evdev.has_property(INPUT_PROP_BUTTONPAD);

    // A non-clickpad without a right button is a clickpad, assume the
    // kernel is wrong.
    // Exceptions here:
    // - The one-button Apple touchpad (discontinued in 2008) has a
    //   single physical button
    // - Wacom touch devices have neither left nor right buttons
    if !is_clickpad && has_left && !has_right && !tp.model_flags.apple_touchpad_onebutton {
        tp_log_bug_kernel!(tp, "missing right button, assuming it is a clickpad.\n");
        is_clickpad = true;
    }

    if has_middle || has_right {
        if is_clickpad {
            tp_log_bug_kernel!(
                tp,
                "clickpad advertising right button. See {}/clickpad-with-right-button.html for details\n",
                crate::libinput::HTTP_DOC_LINK
            );
        }
    } else if has_left && !is_clickpad && evdev.get_id_vendor() != VENDOR_ID_APPLE {
        tp_log_bug_kernel!(tp, "non clickpad without right button?\n");
    }

    is_clickpad
}

fn tp_button_update_clickfinger_map(tp: &mut Tp) {
    // PORT: upstream compares the button bitmask with BUTTON_STATE_NONE (0).
    if tp.buttons.state != 0 {
        return;
    }

    if tp.buttons.map != tp.buttons.want_map {
        tp.buttons.map = tp.buttons.want_map;
    }
}

pub fn tp_button_post_process_state(tp: &mut Tp) {
    tp_button_update_clickfinger_map(tp);
}

/// The touchpad's `ConfigClickMethod` (`tp->buttons.config_method`).
pub struct TpClickConfig {
    pub tp: Wp<TpDispatch>,
}

impl ConfigClickMethod for TpClickConfig {
    fn get_methods(&self, _device: &EvdevDevice) -> u32 {
        tp_button_config_click_get_methods(&self.tp.pin().tp.borrow())
    }
    fn set_method(
        &self,
        _device: &EvdevDevice,
        method: LibinputConfigClickMethod,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();
        tp.buttons.click_method = method;
        tp_switch_click_method(&mut tp);

        LibinputConfigStatus::Success
    }
    fn get_method(&self, _device: &EvdevDevice) -> LibinputConfigClickMethod {
        self.tp.pin().tp.borrow().buttons.click_method
    }
    fn get_default_method(&self, _device: &EvdevDevice) -> LibinputConfigClickMethod {
        tp_click_get_default_method(&self.tp.pin().tp.borrow())
    }
    fn set_clickfinger_map(
        &self,
        _device: &EvdevDevice,
        map: LibinputConfigClickfingerButtonMap,
    ) -> LibinputConfigStatus {
        let d = self.tp.pin();
        let mut tp = d.tp.borrow_mut();
        tp.buttons.want_map = map;
        tp_button_update_clickfinger_map(&mut tp);

        LibinputConfigStatus::Success
    }
    fn get_clickfinger_map(&self, _device: &EvdevDevice) -> LibinputConfigClickfingerButtonMap {
        self.tp.pin().tp.borrow().buttons.want_map
    }
    fn get_default_clickfinger_map(
        &self,
        _device: &EvdevDevice,
    ) -> LibinputConfigClickfingerButtonMap {
        LibinputConfigClickfingerButtonMap::Lrm
    }
}

fn tp_button_timer_new(tp: &Tp, t: usize) -> Sp<LibinputTimer> {
    let Some(device) = tp.device.try_pin() else {
        return Sp::null();
    };
    let Some(libinput) = device.base.seat.get().libinput.try_pin() else {
        return Sp::null();
    };
    let name = format!(
        "{} ({}) button",
        crate::evdev::evdev_device_get_sysname(&device),
        t + 1
    );
    let this = tp.self_.clone();
    libinput_timer_init(
        &libinput,
        &name,
        Rc::new(move |now| {
            if let Some(d) = this.try_pin() {
                tp_button_handle_timeout(&mut d.tp.borrow_mut(), t, now);
            }
        }),
    )
}

pub fn tp_init_buttons(tp: &mut Tp, evdev: &dyn TpEvdev) {
    tp.buttons.is_clickpad = tp_guess_clickpad(tp, evdev);

    tp.buttons.has_topbuttons = evdev.has_property(INPUT_PROP_TOPBUTTONPAD);

    // pinned-finger motion threshold, see tp_unpin_finger.
    tp.buttons.motion_dist.x_scale_coeff = 1.0 / tp.absinfo_x.resolution as f64;
    tp.buttons.motion_dist.y_scale_coeff = 1.0 / tp.absinfo_y.resolution as f64;

    if let Some(device) = tp.device.try_pin() {
        device
            .base
            .config
            .click_method
            .set(Some(Rc::new(TpClickConfig {
                tp: tp.self_.clone(),
            })));
    }

    tp.buttons.map = LibinputConfigClickfingerButtonMap::Lrm;
    tp.buttons.want_map = tp.buttons.map;

    tp.buttons.click_method = tp_click_get_default_method(tp);
    tp_switch_click_method(tp);

    tp_init_top_softbuttons(tp, 1.0);

    tp_init_middlebutton_emulation(tp, evdev);

    for t in 0..tp.touches.len() {
        tp.touches[t].button.state = ButtonState::None;
        tp.touches[t].button.timer = tp_button_timer_new(tp, t);
    }
}

pub fn tp_remove_buttons(tp: &mut Tp) {
    for t in tp.touches.iter() {
        tp_timer_cancel(&t.button.timer);
        tp_timer_destroy(&t.button.timer);
    }
}

fn tp_post_physical_buttons(tp: &mut Tp, time: Usec) -> i32 {
    let mut current = tp.buttons.state;
    let mut old = tp.buttons.old_state;
    let mut button = EVDEV_BTN_LEFT;

    while current != 0 || old != 0 {
        if (current & 0x1) ^ (old & 0x1) != 0 {
            let state = if current & 0x1 != 0 {
                LibinputButtonState::Pressed
            } else {
                LibinputButtonState::Released
            };

            let b = tp_evdev_to_left_handed(tp, evdev_usage_from_uint32_t(button));
            tp_evdev_pointer_notify_physical_button(tp, time, b, state);
        }

        button += 1;
        current >>= 1;
        old >>= 1;
    }

    0
}

/// `evdev_to_left_handed(tp->device, button)` (evdev.h).
fn tp_evdev_to_left_handed(tp: &Tp, button: EvdevUsage) -> EvdevUsage {
    if let Some(device) = tp.device.try_pin() {
        return crate::evdev::evdev_to_left_handed(&device, button);
    }
    // PORT: a bare `Tp` in unit tests uses its `device_left_handed_enabled` mirror.
    if tp.device_left_handed_enabled {
        if evdev_usage_eq(button, EVDEV_BTN_LEFT) {
            return evdev_usage_from(EVDEV_BTN_RIGHT);
        } else if evdev_usage_eq(button, EVDEV_BTN_RIGHT) {
            return evdev_usage_from(EVDEV_BTN_LEFT);
        }
    }
    button
}

fn tp_clickfinger_within_distance(tp: &Tp, t1: Option<usize>, t2: Option<usize>) -> bool {
    let (Some(t1), Some(t2)) = (t1, t2) else {
        return false;
    };
    let (t1, t2) = (&tp.touches[t1], &tp.touches[t2]);

    if tp_thumb_ignored(tp, t1) || tp_thumb_ignored(tp, t2) {
        return false;
    }

    let xres = tp.absinfo_x.resolution;
    let yres = tp.absinfo_y.resolution;
    let x = (t1.point.x - t2.point.x).abs() as f64 / xres as f64;
    let y = (t1.point.y - t2.point.y).abs() as f64 / yres as f64;

    // maximum horiz spread is 40mm horiz, 30mm vert, anything wider
    // than that is probably a gesture.
    if x > 40.0 || y > 30.0 {
        return false;
    }

    // if y spread is <= 20mm, they're definitely together.
    if y <= 20.0 {
        return true;
    }

    // if they're vertically spread between 20-40mm, they're not
    // together if:
    // - the touchpad's vertical size is >50mm, anything smaller is
    //   unlikely to have a thumb resting on it
    // - and one of the touches is in the bottom 20mm of the touchpad
    //   and the other one isn't
    let dimensions_y = tp_abs_dimensions(tp).y;
    if dimensions_y / yres < 50 {
        return true;
    }

    let bottom_threshold = tp.absinfo_y.maximum - 20 * yres;
    (t1.point.y > bottom_threshold) == (t2.point.y > bottom_threshold)
}

fn tp_clickfinger_set_button(tp: &Tp) -> EvdevUsage {
    let mut nfingers = 0u32;
    let mut first = None;
    let mut second = None;
    let button_map: [[u32; 3]; 2] = [
        [EVDEV_BTN_LEFT, EVDEV_BTN_RIGHT, EVDEV_BTN_MIDDLE],
        [EVDEV_BTN_LEFT, EVDEV_BTN_MIDDLE, EVDEV_BTN_RIGHT],
    ];

    for (i, t) in tp.touches.iter().enumerate() {
        if t.state != TouchState::Begin && t.state != TouchState::Update {
            continue;
        }

        if tp_thumb_ignored(tp, t) {
            continue;
        }

        if t.palm.state != TouchPalmState::None {
            continue;
        }

        nfingers += 1;

        if first.is_none() {
            first = Some(i);
        } else if second.is_none() {
            second = Some(i);
        }
    }

    // Only check for finger distance when there are 2 fingers on the
    // touchpad
    if nfingers == 2 {
        nfingers = if tp_clickfinger_within_distance(tp, first, second) {
            2
        } else {
            1
        };
    }

    nfingers = nfingers.max(1);

    let button = match nfingers {
        1..=3 => button_map[tp.buttons.map as usize][(nfingers - 1) as usize],
        _ => 0,
    };

    evdev_usage_from_uint32_t(button)
}

fn tp_notify_clickpadbutton(
    tp: &mut Tp,
    time: Usec,
    mut button: EvdevUsage,
    is_topbutton: bool,
    state: LibinputButtonState,
) -> i32 {
    // If we've a trackpoint, send top buttons through the trackpoint
    if tp.buttons.trackpoint.valid() {
        if is_topbutton {
            let trackpoint = tp.buttons.trackpoint.pin();
            let mut frame = evdev_frame_new(2);
            let dispatch = trackpoint.dispatch.get();
            let value = if state == LibinputButtonState::Pressed {
                1
            } else {
                0
            };
            evdev_frame_set_time(&mut frame, time);
            // PORT: the frame has room for two events, so appending one cannot fail.
            let _ = evdev_frame_append_one(&mut frame, button, value);
            dispatch.process(&trackpoint, &mut frame, time);
            // PORT: listener calls that could not borrow `tp` during the trackpoint's dispatch (see TpDispatch).
            tp_run_pending_external_mouse_events(tp, time);
            return 1;
        }

        // Ignore button events not for the trackpoint while suspended
        if crate::evdev_mt_touchpad::tp_device_is_suspended(tp) {
            return 0;
        }
    }

    // A button click always terminates edge scrolling, even if we
    // don't end up sending a button event.
    tp_edge_scroll_stop_events(tp, time);

    // If the user has requested clickfinger replace the button chosen
    // by the softbutton code with one based on the number of fingers.
    if tp.buttons.click_method == LibinputConfigClickMethod::Clickfinger
        && state == LibinputButtonState::Pressed
    {
        button = tp_clickfinger_set_button(tp);
        tp.buttons.active = button;

        if evdev_usage_eq(button, 0) {
            return 0;
        }
    }

    tp_evdev_pointer_notify_button(tp, time, button, state);
    1
}

fn tp_post_clickpadbutton_buttons(tp: &mut Tp, time: Usec) -> i32 {
    const AREA: u32 = 0x01;
    const LEFT: u32 = 0x02;
    const MIDDLE: u32 = 0x04;
    const RIGHT: u32 = 0x08;
    let mut want_left_handed = true;

    let current = tp.buttons.state;
    let old = tp.buttons.old_state;
    let mut is_top = false;

    if !tp.buttons.click_pending && current == old {
        return 0;
    }

    let button;
    let state;
    if current != 0 {
        let mut area = 0u32;

        if has_model_quirk(tp, Quirk::ModelTouchpadPhantomClicks) && tp.nactive_slots == 0 {
            // Some touchpads, notably those on the Dell XPS 15 9500,
            // are prone to registering touchpad clicks when the
            // case is sufficiently flexed. Ignore these by
            // disregarding any clicks that are registered without
            // touchpad touch.
            tp.buttons.click_pending = true;
            return 0;
        }

        for t in tp.touches.iter() {
            match t.button.current {
                ButtonEvent::InArea => area |= AREA,
                ButtonEvent::InTopL => {
                    is_top = true;
                    area |= LEFT;
                }
                ButtonEvent::InBottomL => area |= LEFT,
                ButtonEvent::InTopM => {
                    is_top = true;
                    area |= MIDDLE;
                }
                ButtonEvent::InBottomM => area |= MIDDLE,
                ButtonEvent::InTopR => {
                    is_top = true;
                    area |= RIGHT;
                }
                ButtonEvent::InBottomR => area |= RIGHT,
                _ => {}
            }
        }

        if area == 0 && tp.buttons.click_method != LibinputConfigClickMethod::Clickfinger {
            // No touches, wait for a touch before processing
            tp.buttons.click_pending = true;
            return 0;
        }

        // PORT: a bare `Tp` in unit tests has no middle-button state.
        let middlebutton_enabled = tp
            .device
            .try_pin()
            .is_some_and(|d| d.middlebutton.borrow().enabled);
        let mut b = if (middlebutton_enabled || is_top) && (area & LEFT != 0) && (area & RIGHT != 0)
        {
            evdev_usage_from(EVDEV_BTN_MIDDLE)
        } else if area & MIDDLE != 0 {
            evdev_usage_from(EVDEV_BTN_MIDDLE)
        } else if area & RIGHT != 0 {
            evdev_usage_from(EVDEV_BTN_RIGHT)
        } else if area & LEFT != 0 {
            evdev_usage_from(EVDEV_BTN_LEFT)
        } else {
            // main or no area (for clickfinger) is always BTN_LEFT
            want_left_handed = false;
            evdev_usage_from(EVDEV_BTN_LEFT)
        };

        if is_top {
            want_left_handed = false;
        }

        if want_left_handed {
            b = tp_evdev_to_left_handed(tp, b);
        }

        tp.buttons.active = b;
        tp.buttons.active_is_topbutton = is_top;
        button = b;
        state = LibinputButtonState::Pressed;
    } else {
        button = tp.buttons.active;
        is_top = tp.buttons.active_is_topbutton;
        tp.buttons.active = evdev_usage_from_uint32_t(0);
        tp.buttons.active_is_topbutton = false;
        state = LibinputButtonState::Released;
    }

    tp.buttons.click_pending = false;

    if evdev_usage_ne(button, 0) {
        return tp_notify_clickpadbutton(tp, time, button, is_top, state);
    }

    0
}

pub fn tp_post_button_events(tp: &mut Tp, time: Usec) -> i32 {
    if tp.buttons.is_clickpad || tp.model_flags.apple_touchpad_onebutton {
        return tp_post_clickpadbutton_buttons(tp, time);
    }
    tp_post_physical_buttons(tp, time)
}

pub fn tp_button_touch_active(_tp: &Tp, t: &TpTouch) -> bool {
    t.button.state == ButtonState::Area || t.button.has_moved
}

pub fn tp_button_is_inside_softbutton_area(tp: &Tp, t: &TpTouch) -> bool {
    is_inside_top_button_area(tp, t) || is_inside_bottom_button_area(tp, t)
}

// Unit tests of the softbutton state machine on a bare `Tp`; not upstream ports (those are in
// tests/test_touchpad_buttons.rs, ported from libinput 1.31.3 test/test-touchpad-buttons.c).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::evdev_mt_touchpad::test_support::*;

    fn clickpad() -> Tp {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        tp.buttons.is_clickpad = true;
        tp.buttons.click_method = LibinputConfigClickMethod::ButtonAreas;
        tp_switch_click_method(&mut tp);
        tp_init_top_softbuttons(&mut tp, 1.0);
        tp
    }

    #[test]
    fn touchpad_softbutton_areas() {
        let tp = clickpad();
        // 100x75mm touchpad: bottom 10mm are buttons, split at 37.5% and 62.5%
        assert_eq!(tp.buttons.bottom_area.top_edge, 2600);
        assert_eq!(tp.buttons.bottom_area.middlebutton_left_edge, 1500);
        assert_eq!(tp.buttons.bottom_area.rightbutton_left_edge, 2500);
        assert_eq!(tp.buttons.top_area.bottom_edge, i32::MIN);
    }

    #[test]
    fn touchpad_softbutton_state_bottom_right() {
        let mut tp = clickpad();
        touch_down(&mut tp, 0, 3500, 2900, ms(10));
        assert_eq!(tp.touches[0].button.state, ButtonState::Bottom);
        assert_eq!(tp.touches[0].button.current, ButtonEvent::InBottomR);
        assert!(!tp_button_touch_active(&tp, &tp.touches[0]));
        frame(&mut tp, &[(EVDEV_BTN_LEFT, 1)], ms(30));
        assert_eq!(tp.buttons.active, evdev_usage_from(EVDEV_BTN_RIGHT));
        frame(&mut tp, &[(EVDEV_BTN_LEFT, 0)], ms(60));
        assert_eq!(tp.buttons.active, EvdevUsage(0));
        touch_up(&mut tp, 0, 0, ms(70));
        assert_eq!(tp.touches[0].button.state, ButtonState::None);
    }

    #[test]
    fn touchpad_softbutton_main_area_is_left() {
        let mut tp = clickpad();
        touch_down(&mut tp, 0, 2000, 1000, ms(10));
        assert_eq!(tp.touches[0].button.state, ButtonState::Area);
        assert!(tp_button_touch_active(&tp, &tp.touches[0]));
        frame(&mut tp, &[(EVDEV_BTN_LEFT, 1)], ms(30));
        assert_eq!(tp.buttons.active, evdev_usage_from(EVDEV_BTN_LEFT));
        // the clicking finger is pinned
        assert!(tp.touches[0].pinned.is_pinned);
    }

    #[test]
    fn touchpad_softbutton_leaving_bottom_becomes_area() {
        let mut tp = clickpad();
        touch_down(&mut tp, 0, 3500, 2900, ms(10));
        touch_move(&mut tp, 0, 3500, 1000, ms(22));
        assert_eq!(tp.touches[0].button.state, ButtonState::Area);
    }

    #[test]
    fn touchpad_click_without_touch_is_pending() {
        let mut tp = clickpad();
        frame(&mut tp, &[(EVDEV_BTN_LEFT, 1)], ms(10));
        assert!(tp.buttons.click_pending);
        assert_eq!(tp.buttons.active, EvdevUsage(0));
    }

    #[test]
    fn touchpad_clickfinger_two_fingers_is_right() {
        let mut tp = clickpad();
        tp.buttons.click_method = LibinputConfigClickMethod::Clickfinger;
        tp_switch_click_method(&mut tp);
        touch_down(&mut tp, 0, 1500, 1000, ms(10));
        touch_down(&mut tp, 1, 2200, 1000, ms(20));
        frame(&mut tp, &[(EVDEV_BTN_LEFT, 1)], ms(30));
        assert_eq!(tp.buttons.active, evdev_usage_from(EVDEV_BTN_RIGHT));
    }

    #[test]
    fn touchpad_physical_buttons_non_clickpad() {
        let mut tp = tp_new_for_test(2, 5);
        tp.tap.enabled = false;
        frame(&mut tp, &[(EVDEV_BTN_RIGHT, 1)], ms(10));
        assert_eq!(tp.buttons.old_state, 0x2);
        frame(&mut tp, &[(EVDEV_BTN_RIGHT, 0)], ms(20));
        assert_eq!(tp.buttons.old_state, 0);
    }

    #[test]
    fn touchpad_topbuttons() {
        let mut tp = clickpad();
        tp.buttons.has_topbuttons = true;
        tp_init_top_softbuttons(&mut tp, 1.0);
        assert_eq!(tp.buttons.top_area.bottom_edge, 400);
        touch_down(&mut tp, 0, 2000, 100, ms(10));
        assert_eq!(tp.touches[0].button.state, ButtonState::TopNew);
        assert_eq!(tp.touches[0].button.current, ButtonEvent::InTopM);
    }
}
