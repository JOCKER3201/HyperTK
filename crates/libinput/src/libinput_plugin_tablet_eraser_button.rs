// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-tablet-eraser-button.h
//   src/libinput-plugin-tablet-eraser-button.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the plugin's `struct plugin_data` is the interface object itself (`EraserButtonPlugin`), so there is no
// PORT: user data; devices are `Rc<PluginDevice>` entries in a `Mut<Vec>`; the device reference
// PORT: (`libinput_device_ref`) is the stored `Sp<EvdevDevice>`. The timer callback captures a weak
// PORT: reference to its `PluginDevice` instead of the `void *data` pointer.
// PORT: `plugin_device->parent->plugin` is a `Wp<LibinputPlugin>` set right after `libinput_plugin_new`.
// PORT: `ERASER_BUTTON_DELAY` is a per-plugin field set when the plugin is created (150 ms under
// PORT: LIBINPUT_RUNNING_TEST_SUITE).
// PORT: `eraser_button_insert_frame` takes the button by value (`Option<EvdevUsage>`, NULL is `None`).

use crate::evdev::EvdevDevice;
use crate::evdev_frame::{
    EVDEV_BTN_STYLUS, EVDEV_BTN_STYLUS2, EVDEV_BTN_STYLUS3, EVDEV_BTN_TOOL_PEN,
    EVDEV_BTN_TOOL_RUBBER, EVDEV_BTN_TOUCH, EvdevFrame, EvdevFrameRef, EvdevUsage,
    evdev_frame_append, evdev_frame_append_one, evdev_frame_clone, evdev_frame_get_events,
    evdev_frame_get_time, evdev_frame_new, evdev_frame_reset, evdev_frame_set_time,
    evdev_frame_share, evdev_usage_cmp, evdev_usage_enum, evdev_usage_from, evdev_usage_from_code,
};
use crate::libinput::{
    LibinputConfigEraserButtonMode, LibinputDeviceCapability, libinput_device_get_sysname,
    libinput_device_has_capability, libinput_tablet_tool_config_eraser_button_get_button,
    libinput_tablet_tool_config_eraser_button_get_mode,
};
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, LibinputPluginTimer,
    libinput_plugin_enable_device_event_frame, libinput_plugin_enable_evdev_usage,
    libinput_plugin_new, libinput_plugin_prepend_evdev_frame, libinput_plugin_timer_cancel,
    libinput_plugin_timer_new, libinput_plugin_timer_set,
};
use crate::libinput_private::{Libinput, LibinputTabletTool};
use crate::util_bits::bit;
use crate::util_time::{Usec, usec_add, usec_from_millis};
use hyperwm_utils::memory::{Mut, Sp, Wp};
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameFilterState {
    Discard,
    Process,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EraserButtonState {
    Neutral,
    PenPendingEraser,
    ButtonHeldDown,
    ButtonReleased,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EraserButtonEvent {
    PenEnteringProx,
    PenLeavingProx,
    EraserEnteringProx,
    EraserLeavingProx,
    Timeout,
}

fn eraser_button_state_str(state: EraserButtonState) -> &'static str {
    match state {
        EraserButtonState::Neutral => "ERASER_BUTTON_NEUTRAL",
        EraserButtonState::PenPendingEraser => "ERASER_BUTTON_PEN_PENDING_ERASER",
        EraserButtonState::ButtonHeldDown => "ERASER_BUTTON_BUTTON_HELD_DOWN",
        EraserButtonState::ButtonReleased => "ERASER_BUTTON_BUTTON_RELEASED",
    }
}

fn eraser_button_event_str(event: EraserButtonEvent) -> &'static str {
    match event {
        EraserButtonEvent::PenEnteringProx => "ERASER_EVENT_PEN_ENTERING_PROX",
        EraserButtonEvent::PenLeavingProx => "ERASER_EVENT_PEN_LEAVING_PROX",
        EraserButtonEvent::EraserEnteringProx => "ERASER_EVENT_ERASER_ENTERING_PROX",
        EraserButtonEvent::EraserLeavingProx => "ERASER_EVENT_ERASER_LEAVING_PROX",
        EraserButtonEvent::Timeout => "ERASER_EVENT_TIMEOUT",
    }
}

// enum tool_filter
// PORT: SKIP_PEN and SKIP_ERASER are documentation only upstream too: the tool events are always filtered.
#[allow(dead_code)]
const SKIP_PEN: u32 = bit(1);
#[allow(dead_code)]
const SKIP_ERASER: u32 = bit(2);
const PEN_IN_PROX: u32 = bit(3);
const PEN_OUT_OF_PROX: u32 = bit(4);
#[allow(dead_code)]
const ERASER_IN_PROX: u32 = bit(5);
#[allow(dead_code)]
const ERASER_OUT_OF_PROX: u32 = bit(6);
const BUTTON_DOWN: u32 = bit(7);
const BUTTON_UP: u32 = bit(8);
const SKIP_BTN_TOUCH: u32 = bit(9);

/// `struct plugin_device`
struct PluginDevice {
    device: Sp<EvdevDevice>,
    plugin: Wp<LibinputPlugin>,

    pen_in_prox: Mut<bool>,
    eraser_in_prox: Mut<bool>,

    last_frame: EvdevFrameRef,

    mode: Mut<LibinputConfigEraserButtonMode>,
    /// The evdev code of the button to send
    button: Mut<EvdevUsage>,
    timer: Mut<Sp<LibinputPluginTimer>>,
    state: Mut<EraserButtonState>,

    eraser_button_delay: Usec,
}

/// `struct plugin_data`
struct EraserButtonPlugin {
    devices: Mut<Vec<Rc<PluginDevice>>>,
    eraser_button_delay: Usec,
}

impl PluginDevice {
    fn plugin(&self) -> Sp<LibinputPlugin> {
        self.plugin.lock()
    }

    fn set_state(&self, to: EraserButtonState) {
        self.state.set(to);
    }

    fn set_timer(&self, time: Usec) {
        libinput_plugin_timer_set(&self.timer.get(), usec_add(time, self.eraser_button_delay));
    }

    fn cancel_timer(&self) {
        libinput_plugin_timer_cancel(&self.timer.get());
    }

    fn state_bug(&self, event: EraserButtonEvent) {
        plugin_log_bug!(
            self.plugin(),
            "Invalid eraser button event {} in state {}\n",
            eraser_button_event_str(event),
            eraser_button_state_str(self.state.get())
        );
    }

    fn insert_frame(&self, frame_in: &EvdevFrame, filter: u32, button: Option<EvdevUsage>) {
        let events = evdev_frame_get_events(frame_in);
        let nevents = events.len();

        // +2 because we may add BTN_TOOL_PEN and BTN_TOOL_RUBBER
        let mut frame_out = evdev_frame_new(nevents + 2);

        for event in events {
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_TOOL_PEN | EVDEV_BTN_TOOL_RUBBER => {
                    // filter
                }
                EVDEV_BTN_TOUCH => {
                    if filter & SKIP_BTN_TOUCH == 0 {
                        let _ = evdev_frame_append(&mut frame_out, std::slice::from_ref(event));
                    }
                }
                _ => {
                    if button.is_none() || evdev_usage_cmp(event.usage, button.unwrap()) != 0 {
                        let _ = evdev_frame_append(&mut frame_out, std::slice::from_ref(event));
                    }
                }
            }
        }

        if filter & (PEN_IN_PROX | PEN_OUT_OF_PROX) != 0 {
            let _ = evdev_frame_append_one(
                &mut frame_out,
                evdev_usage_from(EVDEV_BTN_TOOL_PEN),
                (filter & PEN_IN_PROX != 0) as i32,
            );
        }
        if filter & (ERASER_IN_PROX | ERASER_OUT_OF_PROX) != 0 {
            let _ = evdev_frame_append_one(
                &mut frame_out,
                evdev_usage_from(EVDEV_BTN_TOOL_RUBBER),
                (filter & ERASER_IN_PROX != 0) as i32,
            );
        }
        if filter & (BUTTON_UP | BUTTON_DOWN) != 0 {
            let button = button.expect("button set with BUTTON_UP/BUTTON_DOWN");
            let _ =
                evdev_frame_append_one(&mut frame_out, button, (filter & BUTTON_DOWN != 0) as i32);
        }

        evdev_frame_set_time(&mut frame_out, evdev_frame_get_time(frame_in));
        libinput_plugin_prepend_evdev_frame(&self.plugin(), &self.device, &frame_out);
    }

    fn neutral_handle_event(
        &self,
        frame: &EvdevFrame,
        event: EraserButtonEvent,
        time: Usec,
    ) -> FrameFilterState {
        match event {
            EraserButtonEvent::PenEnteringProx => {}
            EraserButtonEvent::PenLeavingProx => {
                self.set_timer(time);
                self.set_state(EraserButtonState::PenPendingEraser);
                return FrameFilterState::Discard; // Discard this event, it has garbage data anyway
            }
            EraserButtonEvent::EraserEnteringProx => {
                // Change eraser prox in into pen prox in + button down
                self.insert_frame(
                    frame,
                    PEN_IN_PROX | SKIP_ERASER | BUTTON_DOWN,
                    Some(self.button.get()),
                );
                self.set_state(EraserButtonState::ButtonHeldDown);
                return FrameFilterState::Discard;
            }
            EraserButtonEvent::EraserLeavingProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::Timeout => {}
        }

        FrameFilterState::Process
    }

    fn pending_eraser_handle_event(
        &self,
        frame: &EvdevFrame,
        event: EraserButtonEvent,
        _time: Usec,
    ) -> FrameFilterState {
        match event {
            EraserButtonEvent::PenEnteringProx => {
                self.cancel_timer();
                self.set_state(EraserButtonState::Neutral);
                // We just papered over a quick prox out/in here
            }
            EraserButtonEvent::PenLeavingProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::EraserEnteringProx => {
                self.cancel_timer();
                self.insert_frame(
                    frame,
                    SKIP_ERASER | SKIP_PEN | BUTTON_DOWN,
                    Some(self.button.get()),
                );
                self.set_state(EraserButtonState::ButtonHeldDown);
                return FrameFilterState::Discard;
            }
            EraserButtonEvent::EraserLeavingProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::Timeout => {
                // Pen went out of prox and we delayed expecting an eraser to
                // come in prox. That didn't happen -> pen prox out
                self.set_state(EraserButtonState::Neutral);
                self.insert_frame(frame, SKIP_ERASER | PEN_OUT_OF_PROX, None);
            }
        }

        FrameFilterState::Process
    }

    fn button_held_handle_event(
        &self,
        _frame: &EvdevFrame,
        event: EraserButtonEvent,
        time: Usec,
    ) -> FrameFilterState {
        match event {
            EraserButtonEvent::PenEnteringProx | EraserButtonEvent::PenLeavingProx => {
                // We should've seen an eraser out-of-prox out here
                self.state_bug(event);
            }
            EraserButtonEvent::EraserEnteringProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::EraserLeavingProx => {
                let last_frame = self.last_frame.borrow();
                self.insert_frame(
                    &last_frame,
                    SKIP_ERASER | SKIP_PEN | BUTTON_UP,
                    Some(self.button.get()),
                );
                self.set_state(EraserButtonState::ButtonReleased);
                self.set_timer(time);
                return FrameFilterState::Discard; // Discard the actual frame, it has garbage data anyway
            }
            EraserButtonEvent::Timeout => {
                // Expected to be cancelled in previous state
                self.state_bug(event);
            }
        }

        FrameFilterState::Process
    }

    fn button_released_handle_event(
        &self,
        frame: &EvdevFrame,
        event: EraserButtonEvent,
        _time: Usec,
    ) -> FrameFilterState {
        match event {
            EraserButtonEvent::PenEnteringProx => {
                self.cancel_timer();
                self.insert_frame(frame, SKIP_PEN | SKIP_ERASER, None);
                self.set_state(EraserButtonState::Neutral);
                return FrameFilterState::Discard;
            }
            EraserButtonEvent::PenLeavingProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::EraserEnteringProx => {}
            EraserButtonEvent::EraserLeavingProx => {
                self.state_bug(event);
            }
            EraserButtonEvent::Timeout => {
                // Eraser went out of prox, we expected the pen to come back in prox but
                // that didn't happen. We still have the pen simulated in-prox  -> pen
                // prox out.
                // We release the button first, then send the pen out-of-prox
                // event sequence. This way the sequence of tip first/button first is
                // predictable.
                self.insert_frame(
                    frame,
                    SKIP_PEN | SKIP_ERASER | BUTTON_UP,
                    Some(self.button.get()),
                );
                self.insert_frame(frame, PEN_OUT_OF_PROX, None);
                self.set_state(EraserButtonState::Neutral);
            }
        }

        FrameFilterState::Process
    }

    fn handle_state(
        &self,
        frame: &EvdevFrame,
        event: EraserButtonEvent,
        time: Usec,
    ) -> FrameFilterState {
        let state = self.state.get();

        let ret = match state {
            EraserButtonState::Neutral => self.neutral_handle_event(frame, event, time),
            EraserButtonState::PenPendingEraser => {
                self.pending_eraser_handle_event(frame, event, time)
            }
            EraserButtonState::ButtonHeldDown => self.button_held_handle_event(frame, event, time),
            EraserButtonState::ButtonReleased => {
                self.button_released_handle_event(frame, event, time)
            }
        };

        if state != self.state.get() {
            plugin_log_debug!(
                self.plugin(),
                "eraser button: state {} -> {} -> {}\n",
                eraser_button_state_str(state),
                eraser_button_event_str(event),
                eraser_button_state_str(self.state.get())
            );
        }
        ret
    }

    /// Physical eraser button handling: if the physical eraser button is
    /// disabled paper over any pen prox out/eraser prox in events and send a button event
    /// instead.
    fn handle_frame(&self, frame: &mut EvdevFrame, time: Usec) {
        if self.mode.get() == LibinputConfigEraserButtonMode::Default {
            return;
        }

        let events: Vec<_> = evdev_frame_get_events(frame).to_vec();

        let mut pen_toggled = false;
        let mut eraser_toggled = false;

        for event in &events {
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_TOOL_PEN => {
                    pen_toggled = true;
                    self.pen_in_prox.set(event.value != 0);
                }
                EVDEV_BTN_TOOL_RUBBER => {
                    eraser_toggled = true;
                    self.eraser_in_prox.set(event.value != 0);
                }
                _ => {}
            }
        }

        let eraser_in_prox = self.eraser_in_prox.get();
        let pen_in_prox = self.pen_in_prox.get();

        let eraser_event = if eraser_in_prox {
            EraserButtonEvent::EraserEnteringProx
        } else {
            EraserButtonEvent::EraserLeavingProx
        };
        let pen_event = if pen_in_prox {
            EraserButtonEvent::PenEnteringProx
        } else {
            EraserButtonEvent::PenLeavingProx
        };

        let mut ret = FrameFilterState::Process;

        // bit awkward because we definitely want whatever goes out of prox to
        // be handled first but if one sends discard and the other one process?
        // Unclear...
        if eraser_toggled && pen_toggled {
            if pen_in_prox {
                self.handle_state(frame, eraser_event, time);
                ret = self.handle_state(frame, pen_event, time);
            } else {
                self.handle_state(frame, pen_event, time);
                ret = self.handle_state(frame, eraser_event, time);
            }
        } else if eraser_toggled {
            ret = self.handle_state(frame, eraser_event, time);
        } else if pen_toggled {
            ret = self.handle_state(frame, pen_event, time);
        }

        if ret == FrameFilterState::Process {
            let mut last = self.last_frame.borrow_mut(); // leaf
            let _ = evdev_frame_reset(&mut last);
            let _ = evdev_frame_append(&mut last, &events);
        } else if ret == FrameFilterState::Discard {
            let _ = evdev_frame_reset(frame);
        }
    }
}

/// `eraser_button_timer_func`
fn eraser_button_timer_func(device: &Rc<PluginDevice>, now: Usec) {
    let last_frame = device.last_frame.borrow();
    device.handle_state(&last_frame, EraserButtonEvent::Timeout, now);
}

impl EraserButtonPlugin {
    fn plugin_device_destroy(&self, device: &Rc<PluginDevice>) {
        self.devices.erase_if(|d| Rc::ptr_eq(d, device));
        libinput_plugin_timer_cancel(&device.timer.get());
    }

    fn find(&self, device: &EvdevDevice) -> Option<Rc<PluginDevice>> {
        self.devices.find(|pd| pd.device.points_to(device))
    }
}

impl LibinputPluginInterface for EraserButtonPlugin {
    fn destroy(&self, _plugin: &LibinputPlugin) {
        // plugin_data_destroy
        for device in self.devices.snapshot() {
            self.plugin_device_destroy(&device);
        }
    }

    fn device_added(&self, libinput_plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if libinput_device_has_capability(device, LibinputDeviceCapability::TabletTool) == 0 {
            return;
        }

        libinput_plugin_enable_device_event_frame(libinput_plugin, device, true);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_TOOL_PEN);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_TOOL_RUBBER);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_TOUCH);
        // These are the only ones we allow setting the eraser button to
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_STYLUS);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_STYLUS2);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_STYLUS3);

        let pd = Rc::new(PluginDevice {
            device: device.base.self_.lock(),
            plugin: libinput_plugin.downgrade(),
            pen_in_prox: Mut::new(false),
            eraser_in_prox: Mut::new(false),
            last_frame: evdev_frame_share(evdev_frame_new(64)),
            mode: Mut::new(LibinputConfigEraserButtonMode::Default),
            button: Mut::new(EvdevUsage::default()),
            timer: Mut::new(Sp::null()),
            state: Mut::new(EraserButtonState::Neutral),
            eraser_button_delay: self.eraser_button_delay,
        });

        let weak_pd: Weak<PluginDevice> = Rc::downgrade(&pd);
        let timer = libinput_plugin_timer_new(
            libinput_plugin,
            &libinput_device_get_sysname(device),
            Rc::new(move |_plugin: &Sp<LibinputPlugin>, now: Usec| {
                if let Some(pd) = weak_pd.upgrade() {
                    eraser_button_timer_func(&pd, now);
                }
            }),
            None,
        );
        pd.timer.set(timer);

        self.devices.push(pd);
    }

    fn device_removed(&self, _libinput_plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if let Some(dev) = self.find(device) {
            self.plugin_device_destroy(&dev);
        }
    }

    fn has_evdev_frame(&self) -> bool {
        true
    }

    fn evdev_frame(
        &self,
        _libinput_plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        let time = evdev_frame_get_time(frame);

        if let Some(pd) = self.find(device) {
            pd.handle_frame(frame, time);
        }
    }

    fn tool_configured(
        &self,
        _libinput_plugin: &Sp<LibinputPlugin>,
        tool: &Sp<LibinputTabletTool>,
    ) {
        for pd in self.devices.snapshot() {
            // FIXME: sigh, we need a separate list of tools?
            pd.mode
                .set(libinput_tablet_tool_config_eraser_button_get_mode(tool));
            let button = libinput_tablet_tool_config_eraser_button_get_button(tool);

            pd.button.set(evdev_usage_from_code(1, button)); // EV_KEY
        }
    }
}

/// `libinput_tablet_plugin_eraser_button`
pub fn libinput_tablet_plugin_eraser_button(libinput: &Libinput) {
    let eraser_button_delay = if std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_some() {
        usec_from_millis(150)
    } else {
        Usec(30 * 1000)
    }; // µs

    let plugin = Rc::new(EraserButtonPlugin {
        devices: Mut::new(Vec::new()),
        eraser_button_delay,
    });

    let _p = libinput_plugin_new(libinput, "tablet-eraser-button", plugin, None);
}

#[allow(dead_code)]
fn _unused(_: &EvdevFrame) {
    let _ = evdev_frame_clone;
}
