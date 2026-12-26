// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-button-debounce.h
//   src/libinput-plugin-button-debounce.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct plugin_data` is the plugin interface object; `struct plugin_device` is an `Rc<PluginDevice>`
// PORT: with `Mut` members, and the timers capture a weak reference to it instead of the `void *data`.

use crate::evdev::{EvdevDevice, HTTP_DOC_LINK};
use crate::evdev_frame::*;
use crate::libinput::*;
use crate::libinput_feature::LibinputFeature;
use crate::libinput_plugin::*;
use crate::libinput_private::Libinput;
use crate::quirks::{Quirk, quirks_get_bool};
use crate::util_prop_parsers::parse_boolean_property;
use crate::util_time::{Usec, usec_add, usec_from_millis};
use hypertk_evdev as ev;
use hyperwm_utils::memory::{Mut, Sp, Wp};
use std::rc::{Rc, Weak};

// Debounce cases to handle
//      P ... button press
//      R ... button release
//      ---|  timeout duration
//
//      'normal' .... event sent when it happens
//      'filtered' .. event is not sent (but may be sent later)
//      'delayed' ... event is sent with wall-clock delay
//
//    1) P---| R		P normal, R normal
//    2) R---| P		R normal, P normal
//    3) P---R--| P	P normal, R filtered, delayed, P normal
//    4) R---P--| R	R normal, P filtered, delayed, R normal
//    4.1) P---| R--P--|	P normal, R filtered
//    5) P--R-P-| R	P normal, R filtered, P filtered, R normal
//    6) R--P-R-| P	R normal, P filtered, R filtered, P normal
//    7) P--R--|
// 	  ---P-|	P normal, R filtered, P filtered
//    8) R--P--|
// 	  ---R-|	R normal, P filtered, R filtered
//
//    1, 2 are the normal click cases without debouncing taking effect
//    3, 4 are fast clicks where the second event is delivered with a delay
//    5, 6 are contact bounces, fast
//    7, 8 are contact bounces, slow
//
//    4.1 is a special case with the same event sequence as 4 but we want to filter the *release*
//    event out, it's a button losing contact while being held down.
//
//    7 and 8 are cases where the first event happens within the first timeout but the second
//    event is outside that timeout (but within the timeout of the second event). These cases are
//    handled by restarting the timer on every event that could be part of a bouncing sequence,
//    which makes these cases indistinguishable from 5 and 6.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DebounceEvent {
    Press = 50,
    Release,
    Timeout,
    TimeoutShort,
    Otherbutton,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DebounceState {
    IsUp = 100,
    IsDown,
    IsDownWaiting,
    IsUpDelaying,
    IsUpDelayingSpurious,
    IsUpDetectingSpurious,
    IsDownDetectingSpurious,
    IsUpWaiting,
    IsDownDelaying,

    Disabled = 999,
}

fn debounce_state_to_str(state: DebounceState) -> &'static str {
    use DebounceState as S;
    match state {
        S::IsUp => "DEBOUNCE_STATE_IS_UP",
        S::IsDown => "DEBOUNCE_STATE_IS_DOWN",
        S::IsDownWaiting => "DEBOUNCE_STATE_IS_DOWN_WAITING",
        S::IsUpDelaying => "DEBOUNCE_STATE_IS_UP_DELAYING",
        S::IsUpDelayingSpurious => "DEBOUNCE_STATE_IS_UP_DELAYING_SPURIOUS",
        S::IsUpDetectingSpurious => "DEBOUNCE_STATE_IS_UP_DETECTING_SPURIOUS",
        S::IsDownDetectingSpurious => "DEBOUNCE_STATE_IS_DOWN_DETECTING_SPURIOUS",
        S::IsUpWaiting => "DEBOUNCE_STATE_IS_UP_WAITING",
        S::IsDownDelaying => "DEBOUNCE_STATE_IS_DOWN_DELAYING",
        S::Disabled => "DEBOUNCE_STATE_DISABLED",
    }
}

fn debounce_event_to_str(event: DebounceEvent) -> &'static str {
    use DebounceEvent as E;
    match event {
        E::Press => "DEBOUNCE_EVENT_PRESS",
        E::Release => "DEBOUNCE_EVENT_RELEASE",
        E::Timeout => "DEBOUNCE_EVENT_TIMEOUT",
        E::TimeoutShort => "DEBOUNCE_EVENT_TIMEOUT_SHORT",
        E::Otherbutton => "DEBOUNCE_EVENT_OTHERBUTTON",
    }
}

/// `struct plugin_device`
struct PluginDevice {
    device: Sp<EvdevDevice>,
    plugin: Wp<LibinputPlugin>,

    button_usage: Mut<EvdevUsage>,
    button_time: Mut<Usec>,
    state: Mut<DebounceState>,
    spurious_enabled: Mut<bool>,

    want_feature_disabled: Mut<bool>,

    timer: Mut<Sp<LibinputPluginTimer>>,
    timer_short: Mut<Sp<LibinputPluginTimer>>,
}

fn plugin_device_destroy(device: &PluginDevice) {
    let timer = device.timer.replace(Sp::null());
    libinput_plugin_timer_cancel(&timer);
    libinput_plugin_timer_unref(timer);
    let timer_short = device.timer_short.replace(Sp::null());
    libinput_plugin_timer_cancel(&timer_short);
    libinput_plugin_timer_unref(timer_short);
}

/// `struct plugin_data`
struct PluginData {
    devices: Mut<Vec<Rc<PluginDevice>>>,
}

fn log_debounce_bug(device: &PluginDevice, event: DebounceEvent) {
    crate::plugin_log_bug_libinput!(
        device.plugin.pin(),
        "invalid debounce event {} in state {}\n",
        debounce_event_to_str(event),
        debounce_state_to_str(device.state.get())
    );
}

fn debounce_maybe_disable(device: &PluginDevice) {
    if device.state.get() != DebounceState::IsUp {
        return;
    }

    if device.want_feature_disabled.get() {
        crate::plugin_log_debug!(
            device.plugin.pin(),
            "{}: disabled button debouncing on request\n",
            libinput_device_get_name(&device.device)
        );
        device.state.set(DebounceState::Disabled);
        libinput_plugin_enable_device_event_frame(&device.plugin.pin(), &device.device, false);
    }
}

fn debounce_set_state(device: &PluginDevice, new_state: DebounceState) {
    assert!(new_state >= DebounceState::IsUp && new_state <= DebounceState::IsDownDelaying);

    device.state.set(new_state);
}

fn debounce_set_timer(device: &PluginDevice, time: Usec) {
    let debounce_timeout_bounce = usec_from_millis(25);

    libinput_plugin_timer_set(&device.timer.get(), usec_add(time, debounce_timeout_bounce));
}

fn debounce_set_timer_short(device: &PluginDevice, time: Usec) {
    let debounce_timeout_spurious = usec_from_millis(12);

    libinput_plugin_timer_set(
        &device.timer_short.get(),
        usec_add(time, debounce_timeout_spurious),
    );
}

fn debounce_cancel_timer(device: &PluginDevice) {
    libinput_plugin_timer_cancel(&device.timer.get());
}

fn debounce_cancel_timer_short(device: &PluginDevice) {
    libinput_plugin_timer_cancel(&device.timer_short.get());
}

fn debounce_enable_spurious(device: &PluginDevice) {
    if device.spurious_enabled.get() {
        crate::plugin_log_bug!(
            device.plugin.pin(),
            "tried to enable spurious debouncing twice\n"
        );
    }

    device.spurious_enabled.set(true);
    crate::plugin_log_info!(
        device.plugin.pin(),
        "{}: enabling spurious button debouncing, see {}/button-debouncing.html for details\n",
        libinput_device_get_name(&device.device),
        HTTP_DOC_LINK
    );
}

fn debounce_notify_button(
    device: &PluginDevice,
    frame: Option<&mut EvdevFrame>,
    state: LibinputButtonState,
) {
    let mut button_frame;
    let used_original = frame.is_some();
    let frame = match frame {
        Some(f) => f,
        None => {
            button_frame = evdev_frame_new(2);
            &mut button_frame
        }
    };

    let _ = evdev_frame_append_one(
        frame,
        device.button_usage.get(),
        if state == LibinputButtonState::Pressed {
            1
        } else {
            0
        },
    );
    evdev_frame_set_time(frame, device.button_time.get());

    libinput_plugin_prepend_evdev_frame(&device.plugin.lock(), &device.device, frame);

    // If we used the original frame, reset it to avoid re-sending any non-button events that may
    // be present in this frame
    if used_original {
        let _ = evdev_frame_reset(frame);
    }
}

fn debounce_is_up_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            device.button_time.set(time);
            debounce_set_timer(device, time);
            debounce_set_state(device, DebounceState::IsDownWaiting);
            debounce_notify_button(device, frame, LibinputButtonState::Pressed);
        }
        E::Release | E::Timeout | E::TimeoutShort => log_debounce_bug(device, event),
        E::Otherbutton => {}
    }
}

fn debounce_is_down_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            // If we lost the kernel button release event (e.g. something grabbed the device for
            // a short while) we quietly ignore the next down event
        }
        E::Release => {
            device.button_time.set(time);
            debounce_set_timer(device, time);
            debounce_set_timer_short(device, time);
            if device.spurious_enabled.get() {
                debounce_set_state(device, DebounceState::IsUpDelayingSpurious);
            } else {
                debounce_set_state(device, DebounceState::IsUpDetectingSpurious);
                debounce_notify_button(device, frame, LibinputButtonState::Released);
            }
        }
        E::Timeout | E::TimeoutShort => log_debounce_bug(device, event),
        E::Otherbutton => {}
    }
}

fn debounce_is_down_waiting_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    _frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => log_debounce_bug(device, event),
        E::Release => {
            debounce_set_timer(device, time);
            debounce_set_state(device, DebounceState::IsUpDelaying);
            // Note: In the debouncing RPR case, we use the last release's time stamp
            device.button_time.set(time);
        }
        E::Timeout => debounce_set_state(device, DebounceState::IsDown),
        E::TimeoutShort => log_debounce_bug(device, event),
        E::Otherbutton => debounce_set_state(device, DebounceState::IsDown),
    }
}

fn debounce_is_up_delaying_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            debounce_set_timer(device, time);
            debounce_set_state(device, DebounceState::IsDownWaiting);
        }
        E::Release | E::TimeoutShort => log_debounce_bug(device, event),
        E::Timeout | E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsUp);
            debounce_maybe_disable(device);
            debounce_notify_button(device, frame, LibinputButtonState::Released);
        }
    }
}

fn debounce_is_up_delaying_spurious_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    _time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            debounce_set_state(device, DebounceState::IsDown);
            debounce_cancel_timer(device);
            debounce_cancel_timer_short(device);
        }
        E::Release | E::Timeout => log_debounce_bug(device, event),
        E::TimeoutShort => {
            debounce_set_state(device, DebounceState::IsUpWaiting);
            debounce_notify_button(device, frame, LibinputButtonState::Released);
        }
        E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsUp);
            debounce_maybe_disable(device);
            debounce_notify_button(device, frame, LibinputButtonState::Released);
        }
    }
}

fn debounce_is_up_detecting_spurious_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    _frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            debounce_set_timer(device, time);
            debounce_set_timer_short(device, time);
            // Note: in a bouncing PRP case, we use the last press event time
            device.button_time.set(time);
            debounce_set_state(device, DebounceState::IsDownDetectingSpurious);
        }
        E::Release => log_debounce_bug(device, event),
        E::Timeout => {
            debounce_set_state(device, DebounceState::IsUp);
            debounce_maybe_disable(device);
        }
        E::TimeoutShort => debounce_set_state(device, DebounceState::IsUpWaiting),
        E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsUp);
            debounce_maybe_disable(device);
        }
    }
}

fn debounce_is_down_detecting_spurious_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => log_debounce_bug(device, event),
        E::Release => {
            debounce_set_timer(device, time);
            debounce_set_timer_short(device, time);
            debounce_set_state(device, DebounceState::IsUpDetectingSpurious);
        }
        E::TimeoutShort => {
            debounce_cancel_timer(device);
            debounce_set_state(device, DebounceState::IsDown);
            debounce_enable_spurious(device);
            debounce_notify_button(device, frame, LibinputButtonState::Pressed);
        }
        E::Timeout | E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsDown);
            debounce_notify_button(device, frame, LibinputButtonState::Pressed);
        }
    }
}

fn debounce_is_up_waiting_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    _frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            debounce_set_timer(device, time);
            // Note: in a debouncing PRP case, we use the last press' time
            device.button_time.set(time);
            debounce_set_state(device, DebounceState::IsDownDelaying);
        }
        E::Release | E::TimeoutShort => log_debounce_bug(device, event),
        E::Timeout | E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsUp);
            debounce_maybe_disable(device);
        }
    }
}

fn debounce_is_down_delaying_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => log_debounce_bug(device, event),
        E::Release => {
            debounce_set_timer(device, time);
            debounce_set_state(device, DebounceState::IsUpWaiting);
        }
        E::TimeoutShort => log_debounce_bug(device, event),
        E::Timeout | E::Otherbutton => {
            debounce_set_state(device, DebounceState::IsDown);
            debounce_notify_button(device, frame, LibinputButtonState::Pressed);
        }
    }
}

fn debounce_disabled_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceEvent as E;
    match event {
        E::Press => {
            device.button_time.set(time);
            debounce_notify_button(device, frame, LibinputButtonState::Pressed);
        }
        E::Release => {
            device.button_time.set(time);
            debounce_notify_button(device, frame, LibinputButtonState::Released);
        }
        E::TimeoutShort | E::Timeout => log_debounce_bug(device, event),
        E::Otherbutton => {}
    }
}

fn debounce_handle_event(
    device: &PluginDevice,
    event: DebounceEvent,
    frame: Option<&mut EvdevFrame>,
    time: Usec,
) {
    use DebounceState as S;
    let current = device.state.get();

    if event == DebounceEvent::Otherbutton {
        debounce_cancel_timer(device);
        debounce_cancel_timer_short(device);
    }

    match current {
        S::IsUp => debounce_is_up_handle_event(device, event, frame, time),
        S::IsDown => debounce_is_down_handle_event(device, event, frame, time),
        S::IsDownWaiting => debounce_is_down_waiting_handle_event(device, event, frame, time),
        S::IsUpDelaying => debounce_is_up_delaying_handle_event(device, event, frame, time),
        S::IsUpDelayingSpurious => {
            debounce_is_up_delaying_spurious_handle_event(device, event, frame, time)
        }
        S::IsUpDetectingSpurious => {
            debounce_is_up_detecting_spurious_handle_event(device, event, frame, time)
        }
        S::IsDownDetectingSpurious => {
            debounce_is_down_detecting_spurious_handle_event(device, event, frame, time)
        }
        S::IsUpWaiting => debounce_is_up_waiting_handle_event(device, event, frame, time),
        S::IsDownDelaying => debounce_is_down_delaying_handle_event(device, event, frame, time),
        S::Disabled => debounce_disabled_handle_event(device, event, frame, time),
    }

    crate::plugin_log_debug!(
        device.plugin.pin(),
        "debounce state: {} → {} → {}\n",
        debounce_state_to_str(current),
        debounce_event_to_str(event),
        debounce_state_to_str(device.state.get())
    );
}

fn debounce_plugin_handle_frame(device: &PluginDevice, frame: &mut EvdevFrame, time: Usec) {
    let mut nchanged = 0;
    let mut flushed = false;

    let events = evdev_frame_get_events(frame).to_vec();
    let nevents = events.len();

    // Strip out all button events from this frame (if any). Then append the button events to
    // that stripped frame according to our state machine.
    //
    // We allow for a max of 16 buttons to be appended, if you press more than 16 buttons within
    // the same frame good luck to you.
    let mut filtered_frame = evdev_frame_new(nevents + 16);
    for e in &events {
        if !evdev_usage_is_button(e.usage) {
            let _ = evdev_frame_append(&mut filtered_frame, std::slice::from_ref(e));
            continue;
        }

        nchanged += 1;

        // If we have more than one button this frame or a different button, flush the state
        // machine with otherbutton
        if !flushed && (nchanged > 1 || evdev_usage_cmp(e.usage, device.button_usage.get()) != 0) {
            debounce_handle_event(device, DebounceEvent::Otherbutton, None, time);
            flushed = true;
        }
    }

    if nchanged == 0 {
        return;
    }

    // The state machine has some pre-conditions:
    // - the IS_DOWN and IS_UP states are neutral entry states without any timeouts
    // - a OTHERBUTTON event always flushes the state to IS_DOWN or IS_UP
    for e in &events {
        let is_down = e.value != 0;

        if !evdev_usage_is_button(e.usage) {
            continue;
        }

        if flushed && device.state.get() != DebounceState::Disabled {
            debounce_set_state(
                device,
                if !is_down {
                    DebounceState::IsDown
                } else {
                    DebounceState::IsUp
                },
            );
            flushed = false;
            debounce_maybe_disable(device);
        }

        device.button_usage.set(e.usage);
        debounce_handle_event(
            device,
            if is_down {
                DebounceEvent::Press
            } else {
                DebounceEvent::Release
            },
            Some(&mut filtered_frame),
            time,
        );

        // if we have more than one event, we flush the state machine immediately after the event
        // itself
        if nchanged > 1 {
            debounce_handle_event(
                device,
                DebounceEvent::Otherbutton,
                Some(&mut filtered_frame),
                time,
            );
            flushed = true;
        }
    }

    let _ = evdev_frame_set(frame, evdev_frame_get_events(&filtered_frame));
}

fn debounce_timeout(device: &PluginDevice, now: Usec) {
    debounce_handle_event(device, DebounceEvent::Timeout, None, now);
}

fn debounce_timeout_short(device: &PluginDevice, now: Usec) {
    debounce_handle_event(device, DebounceEvent::TimeoutShort, None, now);
}

impl LibinputPluginInterface for PluginData {
    /// `plugin_destroy`
    fn destroy(&self, _plugin: &LibinputPlugin) {
        for device in self.devices.take() {
            plugin_device_destroy(&device);
        }
    }

    /// `debounce_plugin_device_added`
    fn device_added(&self, plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if libinput_device_has_capability(device, LibinputDeviceCapability::Pointer) == 0 {
            return;
        }

        if libinput_device_is_virtual(device) {
            return;
        }

        if let Some(udev_device) = libinput_device_get_udev_device(device) {
            let prop = udev_device.property_value("ID_INPUT_TOUCHPAD");
            if parse_boolean_property(prop) == Some(true) {
                return;
            }
        }

        let q = crate::libinput::libinput_device_get_quirks(device);
        if q.as_ref()
            .and_then(|q| quirks_get_bool(q, Quirk::ModelBouncingKeys))
            == Some(true)
        {
            return;
        }

        libinput_plugin_enable_device_event_frame(plugin, device, true);

        // We don't care about BTN_TRIGGER_HAPPY_*
        for code in ev::BTN_0..=ev::KEY_OK {
            let usage = evdev_usage_from_code(ev::EV_KEY as u32, code as u32);
            if evdev_usage_is_button(usage) {
                libinput_plugin_enable_evdev_usage(plugin, evdev_usage_enum(usage));
            }
        }

        let sysname = libinput_device_get_sysname(device);
        let timer1_name = format!("debounce-{}", sysname);
        let timer2_name = format!("debounce-short-{}", sysname);
        let pd = Rc::new_cyclic(|weak: &Weak<PluginDevice>| {
            let w1 = weak.clone();
            let w2 = weak.clone();
            PluginDevice {
                device: device.base.self_.lock(),
                plugin: plugin.downgrade(),
                button_usage: Mut::new(EvdevUsage(0)),
                button_time: Mut::new(Usec(0)),
                state: Mut::new(DebounceState::IsUp),
                spurious_enabled: Mut::new(false),
                want_feature_disabled: Mut::new(false),
                timer: Mut::new(libinput_plugin_timer_new(
                    plugin,
                    &timer1_name,
                    Rc::new(move |_plugin: &Sp<LibinputPlugin>, now| {
                        if let Some(pd) = w1.upgrade() {
                            debounce_timeout(&pd, now);
                        }
                    }),
                    None,
                )),
                timer_short: Mut::new(libinput_plugin_timer_new(
                    plugin,
                    &timer2_name,
                    Rc::new(move |_plugin: &Sp<LibinputPlugin>, now| {
                        if let Some(pd) = w2.upgrade() {
                            debounce_timeout_short(&pd, now);
                        }
                    }),
                    None,
                )),
            }
        });

        self.devices.push(pd);
    }

    /// `debounce_plugin_device_removed`
    fn device_removed(&self, _plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if let Some(pos) = self.devices.position(|d| std::ptr::eq(&*d.device, device)) {
            let dev = self.devices.remove(pos);
            plugin_device_destroy(&dev);
        }
    }

    fn has_evdev_frame(&self) -> bool {
        true
    }

    /// `debounce_plugin_evdev_frame`
    fn evdev_frame(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        if let Some(pd) = self.devices.find(|d| std::ptr::eq(&*d.device, device)) {
            let time = evdev_frame_get_time(frame);
            debounce_plugin_handle_frame(&pd, frame, time);
        }
    }

    /// `debounce_plugin_feature_disabled`
    fn feature_disabled(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        feature: LibinputFeature,
    ) {
        if feature != LibinputFeature::ButtonDebouncing {
            return;
        }

        if let Some(pd) = self.devices.find(|d| std::ptr::eq(&*d.device, device)) {
            pd.want_feature_disabled.set(true);
        }
    }
}

pub fn libinput_debounce_plugin(libinput: &Libinput) {
    let plugin = Rc::new(PluginData {
        devices: Mut::new(Vec::new()),
    });

    let _p = libinput_plugin_new(libinput, "button-debounce", plugin, None);
}
