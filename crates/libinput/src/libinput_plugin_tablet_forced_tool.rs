// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-tablet-forced-tool.h
//   src/libinput-plugin-tablet-forced-tool.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the plugin's `struct plugin_data` is the interface object itself (`ForcedToolPlugin`), so there is no
// PORT: user data; devices are `Rc<PluginDevice>` entries in a `Mut<Vec>`; the device reference
// PORT: (`libinput_device_ref`) is the stored `Sp<EvdevDevice>`.

// Handling for tools that never set BTN_TOOL_PEN.

use crate::evdev::EvdevDevice;
use crate::evdev_frame::{
    EVDEV_ABS_PRESSURE, EVDEV_ABS_TILT_X, EVDEV_ABS_TILT_Y, EVDEV_ABS_WHEEL, EVDEV_ABS_X,
    EVDEV_ABS_Y, EVDEV_ABS_Z, EVDEV_BTN_TOOL_AIRBRUSH, EVDEV_BTN_TOOL_BRUSH, EVDEV_BTN_TOOL_LENS,
    EVDEV_BTN_TOOL_MOUSE, EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_PENCIL, EVDEV_BTN_TOOL_RUBBER,
    EVDEV_REL_WHEEL, EvdevFrame, evdev_event_code, evdev_frame_append_one, evdev_frame_get_events,
    evdev_frame_get_time, evdev_frame_new, evdev_frame_set_time, evdev_usage_enum,
    evdev_usage_from,
};
use crate::libinput::{
    LibinputDeviceCapability, libinput_device_get_name, libinput_device_has_capability,
};
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, libinput_plugin_enable_device_event_frame,
    libinput_plugin_new, libinput_plugin_prepend_evdev_frame,
};
use crate::libinput_private::Libinput;
use crate::util_bits::{
    Bitmask, bitmask_any, bitmask_clear_bit, bitmask_from_bits, bitmask_new, bitmask_set_bit,
};
use hyperwm_utils::memory::{Mut, Sp};
use std::rc::Rc;

/// `BTN_TOOL_PEN`
const BTN_TOOL_PEN: u32 = 0x140;

// enum tools
const PEN: u32 = 0;
const RUBBER: u32 = 1;
const BRUSH: u32 = 2;
const PENCIL: u32 = 3;
const AIRBRUSH: u32 = 4;
const MOUSE: u32 = 5;
const LENS: u32 = 6;

/// `struct plugin_device`
struct PluginDevice {
    device: Sp<EvdevDevice>,
    tool_state: Mut<Bitmask>,
    pen_forced_into_proximity: Mut<bool>,
    pen_prox_out_events: Mut<usize>,
}

/// `struct plugin_data`
struct ForcedToolPlugin {
    devices: Mut<Vec<Rc<PluginDevice>>>,
}

impl ForcedToolPlugin {
    fn plugin_device_destroy(&self, device: &Rc<PluginDevice>) {
        self.devices.erase_if(|d| Rc::ptr_eq(d, device));
    }

    fn find(&self, device: &EvdevDevice) -> Option<Rc<PluginDevice>> {
        self.devices.find(|pd| pd.device.points_to(device))
    }

    fn force_pen_out(
        &self,
        libinput_plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &EvdevFrame,
    ) {
        let mut prox_out_frame = evdev_frame_new(2);
        let _ =
            evdev_frame_append_one(&mut prox_out_frame, evdev_usage_from(EVDEV_BTN_TOOL_PEN), 0);
        evdev_frame_set_time(&mut prox_out_frame, evdev_frame_get_time(frame));

        libinput_plugin_prepend_evdev_frame(libinput_plugin, device, &prox_out_frame);
    }

    fn device_handle_frame(
        &self,
        libinput_plugin: &Sp<LibinputPlugin>,
        device: &Rc<PluginDevice>,
        frame: &mut EvdevFrame,
    ) {
        let mut axis_change = false;

        let events: Vec<_> = evdev_frame_get_events(frame).to_vec();
        for event in &events {
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_TOOL_PEN => {
                    let mut state = device.tool_state.get();
                    if event.value == 1 {
                        bitmask_set_bit(&mut state, PEN);
                        device.tool_state.set(state);
                    } else {
                        bitmask_clear_bit(&mut state, PEN);
                        device.tool_state.set(state);
                        device.pen_forced_into_proximity.set(false);

                        // If we get three valid pen proximity out events, let's
                        // assume this device works fine and disable our plugin
                        device
                            .pen_prox_out_events
                            .set(device.pen_prox_out_events.get() + 1);
                        if device.pen_prox_out_events.get() > 2 {
                            plugin_log_debug!(
                                libinput_plugin,
                                "{}: forced tool handling unloaded\n",
                                libinput_device_get_name(&device.device)
                            );
                            libinput_plugin_enable_device_event_frame(
                                libinput_plugin,
                                &device.device,
                                false,
                            );
                            self.plugin_device_destroy(device);
                            return;
                        }
                    }
                    return; // Nothing to do
                }
                EVDEV_BTN_TOOL_RUBBER
                | EVDEV_BTN_TOOL_BRUSH
                | EVDEV_BTN_TOOL_PENCIL
                | EVDEV_BTN_TOOL_AIRBRUSH
                | EVDEV_BTN_TOOL_MOUSE
                | EVDEV_BTN_TOOL_LENS => {
                    let code = evdev_event_code(event) as u32 - BTN_TOOL_PEN;
                    let mut state = device.tool_state.get();
                    if event.value == 1 {
                        bitmask_set_bit(&mut state, code);
                        device.tool_state.set(state);
                        if device.pen_forced_into_proximity.get() {
                            self.force_pen_out(libinput_plugin, &device.device, frame);
                            device.pen_forced_into_proximity.set(false);
                        }
                    } else {
                        bitmask_clear_bit(&mut state, code);
                        device.tool_state.set(state);
                    }
                    return; // Keep the frame as-is
                }
                // no early return here, the BTN_TOOL updates
                // may come after the ABS_ events
                // (Z is rotation, WHEEL is the slider, not ABS_DISTANCE!)
                EVDEV_ABS_X | EVDEV_ABS_Y | EVDEV_ABS_Z | EVDEV_ABS_PRESSURE | EVDEV_ABS_TILT_X
                | EVDEV_ABS_TILT_Y | EVDEV_ABS_WHEEL => {
                    axis_change = true;
                }
                // no early return here, the BTN_TOOL updates
                // may come after the REL_ events
                EVDEV_REL_WHEEL => {
                    axis_change = true;
                }
                _ => {}
            }
        }

        if !axis_change {
            return;
        }

        let all_tools = bitmask_from_bits(&[PEN, RUBBER, BRUSH, PENCIL, AIRBRUSH, MOUSE, LENS]);
        if bitmask_any(device.tool_state.get(), all_tools) {
            return;
        }

        // We need to force a BTN_TOOL_PEN if we get an axis event (i.e.
        // stylus is def. in proximity). We don't do this for pure
        // button events because we discard those.
        let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_BTN_TOOL_PEN), 1); // libinput's event frame will have space
        device.pen_forced_into_proximity.set(true);
    }
}

impl LibinputPluginInterface for ForcedToolPlugin {
    fn destroy(&self, _plugin: &LibinputPlugin) {
        // plugin_data_destroy
        self.devices.clear();
    }

    fn device_added(&self, libinput_plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if libinput_device_has_capability(device, LibinputDeviceCapability::TabletTool) == 0 {
            return;
        }

        libinput_plugin_enable_device_event_frame(libinput_plugin, device, true);

        let pd = Rc::new(PluginDevice {
            device: device.base.self_.lock(),
            tool_state: Mut::new(bitmask_new()),
            pen_forced_into_proximity: Mut::new(false),
            pen_prox_out_events: Mut::new(0),
        });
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
        libinput_plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        if let Some(pd) = self.find(device) {
            self.device_handle_frame(libinput_plugin, &pd, frame);
        }
    }
}

/// `libinput_tablet_plugin_forced_tool`
pub fn libinput_tablet_plugin_forced_tool(libinput: &Libinput) {
    let plugin = Rc::new(ForcedToolPlugin {
        devices: Mut::new(Vec::new()),
    });

    let _p = libinput_plugin_new(libinput, "tablet-forced-tool", plugin, None);
}
