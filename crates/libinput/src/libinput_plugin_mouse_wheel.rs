// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-mouse-wheel.h
//   src/libinput-plugin-mouse-wheel.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct plugin_data` is the plugin interface object; `struct plugin_device` is an `Rc<PluginDevice>`
// PORT: with `Mut` members, and the scroll timer captures a weak reference to it instead of the `void *data`.

use crate::evdev::{EvdevDevice, HTTP_DOC_LINK, Libevdev};
use crate::evdev_frame::*;
use crate::evdev_log_bug_kernel_ratelimit;
use crate::libinput::*;
use crate::libinput_feature::LibinputFeature;
use crate::libinput_plugin::*;
use crate::libinput_private::{DeviceCoords, Libinput};
use crate::quirks::Quirk;
use crate::util_ratelimit::{Ratelimit, ratelimit_init};
use crate::util_time::{Usec, usec_add, usec_from_hours};
use hypertk_evdev as ev;
use hyperwm_utils::memory::{Mut, Sp, Wp};
use std::rc::{Rc, Weak};

/// 1/4 of a wheel detent
const ACC_V120_TRIGGER_THRESHOLD: i32 = 30;
/// Good for both high-ish multipliers (8/120) and the rest of the mice (30/120, 40/120, etc)
const ACC_V120_THRESHOLD: i32 = 47;
const WHEEL_SCROLL_TIMEOUT: Usec = Usec(500 * 1000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelState {
    None,
    AccumulatingScroll,
    Scrolling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelDirection {
    Unknow,
    Vpos,
    Vneg,
    Hpos,
    Hneg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelEvent {
    ScrollAccumulated,
    Scroll,
    ScrollTimeout,
    ScrollDirChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IgnoreStrategy {
    /// use heuristics but don't yet accumulate
    Maybe = 1,
    /// accumulate scroll wheel events
    Accumulate,
    /// always accumulate wheel events
    AlwaysAccumulate,
}

/// `struct plugin_device`
struct PluginDevice {
    plugin: Wp<LibinputPlugin>,
    device: Sp<EvdevDevice>,

    state: Mut<WheelState>,
    lo_res: Mut<DeviceCoords>,
    hi_res: Mut<DeviceCoords>,
    hi_res_event_received: Mut<bool>,
    scroll_timer: Mut<Sp<LibinputPluginTimer>>,
    dir: Mut<WheelDirection>,
    ignore_small_hi_res_movements: Mut<IgnoreStrategy>,
    min_movement: Mut<i32>,

    hires_warning_limit: Mut<Ratelimit>,

    want_feature_disabled: Mut<bool>,
}

/// `struct plugin_data`
struct PluginData {
    devices: Mut<Vec<Rc<PluginDevice>>>,
}

fn wheel_state_to_str(state: WheelState) -> &'static str {
    match state {
        WheelState::None => "WHEEL_STATE_NONE",
        WheelState::AccumulatingScroll => "WHEEL_STATE_ACCUMULATING_SCROLL",
        WheelState::Scrolling => "WHEEL_STATE_SCROLLING",
    }
}

fn wheel_event_to_str(event: WheelEvent) -> &'static str {
    match event {
        WheelEvent::ScrollAccumulated => "WHEEL_EVENT_SCROLL_ACCUMULATED",
        WheelEvent::Scroll => "WHEEL_EVENT_SCROLL",
        WheelEvent::ScrollTimeout => "WHEEL_EVENT_SCROLL_TIMEOUT",
        WheelEvent::ScrollDirChanged => "WHEEL_EVENT_SCROLL_DIR_CHANGED",
    }
}

fn log_wheel_bug(pd: &PluginDevice, event: WheelEvent) {
    crate::plugin_log_bug_libinput!(
        pd.plugin.pin(),
        "invalid wheel event {} in state {}\n",
        wheel_event_to_str(event),
        wheel_state_to_str(pd.state.get())
    );
}

fn wheel_set_scroll_timer(pd: &PluginDevice, time: Usec) {
    let timer = pd.scroll_timer.get();
    if !timer.valid() {
        return;
    }

    libinput_plugin_timer_set(&timer, usec_add(time, WHEEL_SCROLL_TIMEOUT));
}

fn wheel_cancel_scroll_timer(pd: &PluginDevice) {
    let timer = pd.scroll_timer.get();
    if !timer.valid() {
        return;
    }

    libinput_plugin_timer_cancel(&timer);
}

fn wheel_maybe_disable(device: &PluginDevice) {
    if device.want_feature_disabled.get() {
        crate::plugin_log_debug!(
            device.plugin.pin(),
            "{}: disabled wheel debouncing on request\n",
            libinput_device_get_name(&device.device)
        );
        libinput_plugin_enable_device_event_frame(&device.plugin.pin(), &device.device, false);
        let timer = device.scroll_timer.get();
        if timer.valid() {
            libinput_plugin_timer_cancel(&timer);
            libinput_plugin_timer_unref(device.scroll_timer.replace(Sp::null()));
        }
    }
}

fn wheel_handle_event_on_state_none(pd: &PluginDevice, event: WheelEvent, _time: Usec) {
    match event {
        WheelEvent::Scroll => match pd.ignore_small_hi_res_movements.get() {
            IgnoreStrategy::Accumulate | IgnoreStrategy::AlwaysAccumulate => {
                pd.state.set(WheelState::AccumulatingScroll)
            }
            IgnoreStrategy::Maybe => pd.state.set(WheelState::Scrolling),
        },
        WheelEvent::ScrollDirChanged => {}
        WheelEvent::ScrollAccumulated | WheelEvent::ScrollTimeout => log_wheel_bug(pd, event),
    }
}

fn wheel_handle_event_on_state_accumulating_scroll(
    pd: &PluginDevice,
    event: WheelEvent,
    time: Usec,
) {
    match event {
        WheelEvent::ScrollAccumulated => {
            pd.state.set(WheelState::Scrolling);
            wheel_set_scroll_timer(pd, time);
        }
        WheelEvent::Scroll => {
            // Ignore scroll while accumulating deltas
        }
        WheelEvent::ScrollDirChanged => pd.state.set(WheelState::None),
        WheelEvent::ScrollTimeout => log_wheel_bug(pd, event),
    }
}

fn wheel_handle_event_on_state_scrolling(pd: &PluginDevice, event: WheelEvent, time: Usec) {
    match event {
        WheelEvent::Scroll => wheel_set_scroll_timer(pd, time),
        WheelEvent::ScrollTimeout => pd.state.set(WheelState::None),
        WheelEvent::ScrollDirChanged => {
            wheel_cancel_scroll_timer(pd);
            pd.state.set(WheelState::None);
        }
        WheelEvent::ScrollAccumulated => log_wheel_bug(pd, event),
    }
}

fn wheel_handle_event(pd: &PluginDevice, event: WheelEvent, time: Usec) {
    let oldstate = pd.state.get();

    match oldstate {
        WheelState::None => wheel_handle_event_on_state_none(pd, event, time),
        WheelState::AccumulatingScroll => {
            wheel_handle_event_on_state_accumulating_scroll(pd, event, time)
        }
        WheelState::Scrolling => wheel_handle_event_on_state_scrolling(pd, event, time),
    }

    if oldstate != pd.state.get() {
        crate::plugin_log_debug!(
            pd.plugin.pin(),
            "wheel: {} → {} → {}\n",
            wheel_state_to_str(oldstate),
            wheel_event_to_str(event),
            wheel_state_to_str(pd.state.get())
        );
    }
}

fn wheel_remove_scroll_events(frame: &mut EvdevFrame) {
    let copy = evdev_frame_clone(frame);
    let events = evdev_frame_get_events(&copy);

    let _ = evdev_frame_reset(frame);

    for e in events {
        match evdev_usage_enum(e.usage) {
            EVDEV_REL_WHEEL
            | EVDEV_REL_WHEEL_HI_RES
            | EVDEV_REL_HWHEEL
            | EVDEV_REL_HWHEEL_HI_RES => {
                // Do not append scroll events
            }
            _ => {
                let _ = evdev_frame_append(frame, std::slice::from_ref(e));
            }
        }
    }
}

fn wheel_queue_scroll_events(pd: &PluginDevice, frame: &mut EvdevFrame) {
    let hi_res = pd.hi_res.get();
    let lo_res = pd.lo_res.get();

    if hi_res.y != 0 {
        let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_REL_WHEEL_HI_RES), hi_res.y);
        pd.hi_res.borrow_mut().y = 0;
    }

    if lo_res.y != 0 {
        let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_REL_WHEEL), lo_res.y);
        pd.lo_res.borrow_mut().y = 0;
    }

    if hi_res.x != 0 {
        let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_REL_HWHEEL_HI_RES), hi_res.x);
        pd.hi_res.borrow_mut().x = 0;
    }

    if lo_res.x != 0 {
        let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_REL_HWHEEL), lo_res.x);
        pd.lo_res.borrow_mut().x = 0;
    }
}

fn wheel_handle_state_none(_pd: &PluginDevice, _frame: &mut EvdevFrame, _time: Usec) {}

fn wheel_handle_state_accumulating_scroll(pd: &PluginDevice, frame: &mut EvdevFrame, time: Usec) {
    wheel_remove_scroll_events(frame);

    let hi_res = pd.hi_res.get();
    let min_movement = pd.min_movement.get();
    if hi_res.x.abs() > min_movement || hi_res.y.abs() > min_movement {
        wheel_handle_event(pd, WheelEvent::ScrollAccumulated, time);
        wheel_queue_scroll_events(pd, frame);
    }
}

fn wheel_handle_state_scrolling(pd: &PluginDevice, frame: &mut EvdevFrame, _time: Usec) {
    wheel_remove_scroll_events(frame);
    wheel_queue_scroll_events(pd, frame);
}

fn wheel_handle_direction_change(pd: &PluginDevice, e: &EvdevEvent, time: Usec) {
    let new_dir = match evdev_usage_enum(e.usage) {
        EVDEV_REL_WHEEL_HI_RES => {
            if e.value > 0 {
                WheelDirection::Vpos
            } else {
                WheelDirection::Vneg
            }
        }
        EVDEV_REL_HWHEEL_HI_RES => {
            if e.value > 0 {
                WheelDirection::Hpos
            } else {
                WheelDirection::Hneg
            }
        }
        _ => return,
    };

    if new_dir != WheelDirection::Unknow && new_dir != pd.dir.get() {
        pd.dir.set(new_dir);
        wheel_handle_event(pd, WheelEvent::ScrollDirChanged, time);
    }
}

fn wheel_update_strategy(pd: &PluginDevice, value: i32) {
    if pd.ignore_small_hi_res_movements.get() != IgnoreStrategy::AlwaysAccumulate {
        pd.min_movement.set(pd.min_movement.get().min(value.abs()));

        // Only if a wheel sends movements less than the trigger threshold activate the
        // accumulation and debouncing of scroll directions, etc.
        if pd.ignore_small_hi_res_movements.get() == IgnoreStrategy::Maybe
            && pd.min_movement.get() < ACC_V120_TRIGGER_THRESHOLD
        {
            pd.ignore_small_hi_res_movements
                .set(IgnoreStrategy::Accumulate);
        }
    }
}

fn wheel_process_relative(pd: &PluginDevice, e: &EvdevEvent, time: Usec) {
    match evdev_usage_enum(e.usage) {
        EVDEV_REL_WHEEL => {
            pd.lo_res.borrow_mut().y += e.value;
            wheel_handle_event(pd, WheelEvent::Scroll, time);
        }
        EVDEV_REL_HWHEEL => {
            pd.lo_res.borrow_mut().x += e.value;
            wheel_handle_event(pd, WheelEvent::Scroll, time);
        }
        EVDEV_REL_WHEEL_HI_RES => {
            pd.hi_res.borrow_mut().y += e.value;
            pd.hi_res_event_received.set(true);
            wheel_update_strategy(pd, e.value);
            wheel_handle_direction_change(pd, e, time);
            wheel_handle_event(pd, WheelEvent::Scroll, time);
        }
        EVDEV_REL_HWHEEL_HI_RES => {
            pd.hi_res.borrow_mut().x += e.value;
            pd.hi_res_event_received.set(true);
            wheel_update_strategy(pd, e.value);
            wheel_handle_direction_change(pd, e, time);
            wheel_handle_event(pd, WheelEvent::Scroll, time);
        }
        _ => {}
    }
}

fn wheel_handle_state(pd: &PluginDevice, frame: &mut EvdevFrame, time: Usec) {
    let lo_res = pd.lo_res.get();
    if !pd.hi_res_event_received.get() && (lo_res.x != 0 || lo_res.y != 0) {
        evdev_log_bug_kernel_ratelimit!(
            pd.device,
            &pd.hires_warning_limit,
            "device supports high-resolution scroll but only low-resolution events have been received.\nSee {}/incorrectly-enabled-hires.html for details\n",
            HTTP_DOC_LINK
        );
        pd.hi_res.set(DeviceCoords {
            x: lo_res.x * 120,
            y: lo_res.y * 120,
        });
    }

    match pd.state.get() {
        WheelState::None => wheel_handle_state_none(pd, frame, time),
        WheelState::AccumulatingScroll => wheel_handle_state_accumulating_scroll(pd, frame, time),
        WheelState::Scrolling => wheel_handle_state_scrolling(pd, frame, time),
    }

    wheel_maybe_disable(pd);
}

fn wheel_on_scroll_timer_timeout(pd: &PluginDevice, now: Usec) {
    wheel_handle_event(pd, WheelEvent::ScrollTimeout, now);
}

fn wheel_plugin_device_create(
    plugin: &Sp<LibinputPlugin>,
    device: &EvdevDevice,
) -> Option<Rc<PluginDevice>> {
    if libinput_device_is_virtual(device) {
        return None;
    }

    let ignore = if libinput_device_has_model_quirk(device, Quirk::ModelScrollOnMiddleClick) {
        IgnoreStrategy::AlwaysAccumulate
    } else {
        IgnoreStrategy::Maybe
    };

    let mut limit = Ratelimit::default();
    ratelimit_init(&mut limit, usec_from_hours(24), 1);

    let sysname = libinput_device_get_sysname(device);
    let pd = Rc::new_cyclic(|weak: &Weak<PluginDevice>| {
        let w = weak.clone();
        PluginDevice {
            plugin: plugin.downgrade(),
            device: device.base.self_.lock(),
            state: Mut::new(WheelState::None),
            lo_res: Mut::new(DeviceCoords::default()),
            hi_res: Mut::new(DeviceCoords::default()),
            hi_res_event_received: Mut::new(false),
            scroll_timer: Mut::new(libinput_plugin_timer_new(
                plugin,
                &sysname,
                Rc::new(move |_plugin: &Sp<LibinputPlugin>, now| {
                    if let Some(pd) = w.upgrade() {
                        wheel_on_scroll_timer_timeout(&pd, now);
                    }
                }),
                None,
            )),
            dir: Mut::new(WheelDirection::Unknow),
            ignore_small_hi_res_movements: Mut::new(ignore),
            min_movement: Mut::new(ACC_V120_THRESHOLD),
            hires_warning_limit: Mut::new(limit),
            want_feature_disabled: Mut::new(false),
        }
    });
    Some(pd)
}

fn wheel_plugin_device_destroy(pd: &PluginDevice) {
    let timer = pd.scroll_timer.get();
    if timer.valid() {
        wheel_cancel_scroll_timer(pd);
        libinput_plugin_timer_unref(pd.scroll_timer.replace(Sp::null()));
    }
    // libinput_device_unref happens when `pd` drops.
}

impl PluginData {
    fn remove_device(&self, device: &EvdevDevice) {
        if let Some(pos) = self.devices.position(|d| std::ptr::eq(&*d.device, device)) {
            let pd = self.devices.remove(pos);
            wheel_plugin_device_destroy(&pd);
        }
    }
}

impl LibinputPluginInterface for PluginData {
    /// `wheel_plugin_destroy`
    fn destroy(&self, _plugin: &LibinputPlugin) {
        for pd in self.devices.take() {
            wheel_plugin_device_destroy(&pd);
        }
    }

    /// `wheel_plugin_device_new`
    fn device_new(
        &self,
        plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        libevdev: &Libevdev,
        _udev_device: &hypertk_uevent::Device,
    ) {
        {
            let evdev = libevdev.borrow(); // leaf
            if !evdev.has_event_code(ev::EV_REL, ev::REL_WHEEL_HI_RES)
                && !evdev.has_event_code(ev::EV_REL, ev::REL_HWHEEL_HI_RES)
            {
                return;
            }
        }

        let Some(pd) = wheel_plugin_device_create(plugin, device) else {
            return;
        };

        self.devices.push(pd);

        libinput_plugin_enable_device_event_frame(plugin, device, true);

        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_WHEEL);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_WHEEL_HI_RES);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_HWHEEL);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_HWHEEL_HI_RES);
    }

    /// `wheel_plugin_device_removed`
    fn device_ignored(&self, _plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        self.remove_device(device);
    }

    /// `wheel_plugin_device_added`
    fn device_added(&self, _plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if libinput_device_has_capability(device, LibinputDeviceCapability::Pointer) != 0 {
            return;
        }

        // For any non-pointer device: check if we happened to have added it during device_new
        // and if so, remove it. We only want to enable this on devices that have a wheel *and*
        // are a pointer device
        self.remove_device(device);
    }

    /// `wheel_plugin_device_removed`
    fn device_removed(&self, _plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        self.remove_device(device);
    }

    fn has_evdev_frame(&self) -> bool {
        true
    }

    /// `wheel_plugin_evdev_frame`
    fn evdev_frame(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        let time = evdev_frame_get_time(frame);

        let Some(pd) = self.devices.find(|d| std::ptr::eq(&*d.device, device)) else {
            return;
        };

        // wheel_handle_frame
        let events = evdev_frame_get_events(frame).to_vec();
        for e in &events {
            let type_ = evdev_event_type(e);

            match type_ {
                ev::EV_REL => wheel_process_relative(&pd, e, time),
                ev::EV_SYN => wheel_handle_state(&pd, frame, time),
                _ => {}
            }
        }
    }

    /// `wheel_plugin_feature_disabled`
    fn feature_disabled(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        feature: LibinputFeature,
    ) {
        if feature != LibinputFeature::WheelDebouncing {
            return;
        }

        if let Some(pd) = self.devices.find(|d| std::ptr::eq(&*d.device, device)) {
            pd.want_feature_disabled.set(true);
            wheel_maybe_disable(&pd);
        }
    }
}

pub fn libinput_mouse_plugin_wheel(libinput: &Libinput) {
    let plugin = Rc::new(PluginData {
        devices: Mut::new(Vec::new()),
    });

    let _p = libinput_plugin_new(libinput, "mouse-wheel", plugin, None);
}
