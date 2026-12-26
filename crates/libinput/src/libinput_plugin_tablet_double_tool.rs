// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-tablet-double-tool.h
//   src/libinput-plugin-tablet-double-tool.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the plugin's `struct plugin_data` is the interface object itself (`DoubleToolPlugin`), so there is no
// PORT: user data; devices are `Rc<PluginDevice>` entries in a `Mut<Vec>`; the device reference
// PORT: (`libinput_device_ref`) is the stored `Sp<EvdevDevice>`.
// PORT: `evdev_frame_set(frame, events, nevents)` is called with the output frame's events only, since the
// PORT: frame API stops at the terminating SYN_REPORT (the trailing events upstream passes are never read).
// PORT: EVENT_DEBUGGING-only code is not ported.

use crate::evdev::EvdevDevice;
use crate::evdev_frame::{
    EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_RUBBER, EvdevFrame, evdev_frame_append,
    evdev_frame_append_one, evdev_frame_get_events, evdev_frame_get_time, evdev_frame_new,
    evdev_frame_reset, evdev_frame_set, evdev_frame_set_time, evdev_usage_enum, evdev_usage_from,
};
use crate::libinput::{
    LibinputDeviceCapability, libinput_device_get_name, libinput_device_has_capability,
};
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, libinput_plugin_enable_device_event_frame,
    libinput_plugin_enable_evdev_usage, libinput_plugin_new, libinput_plugin_prepend_evdev_frame,
};
use crate::libinput_private::Libinput;
use crate::util_bits::{
    Bitmask, bit, bitmask_all, bitmask_bit_is_set, bitmask_from_bits, bitmask_new, bitmask_set_bit,
};
use hyperwm_utils::memory::{Mut, Sp};
use std::rc::Rc;

const TOOL_PEN_DOWN: u32 = 0;
const TOOL_PEN_UP: u32 = 1;
const TOOL_ERASER_DOWN: u32 = 2;
const TOOL_ERASER_UP: u32 = 3;
const TOOL_DOUBLE_TOOL: u32 = 4;

// enum tool_filter
const SKIP_PEN: u32 = bit(1);
const SKIP_ERASER: u32 = bit(2);
const PEN_IN_PROX: u32 = bit(3);
const PEN_OUT_OF_PROX: u32 = bit(4);
const ERASER_IN_PROX: u32 = bit(5);
const ERASER_OUT_OF_PROX: u32 = bit(6);

/// `struct plugin_device`
struct PluginDevice {
    device: Sp<EvdevDevice>,
    ignore_pen: Mut<bool>,
    tools_seen: Mut<Bitmask>,

    pen_value: Mut<i32>,
    eraser_value: Mut<i32>,
}

/// `struct plugin_data`
struct DoubleToolPlugin {
    devices: Mut<Vec<Rc<PluginDevice>>>,
}

impl DoubleToolPlugin {
    fn plugin_device_destroy(&self, device: &Rc<PluginDevice>) {
        self.devices.erase_if(|d| Rc::ptr_eq(d, device));
    }

    fn find(&self, device: &EvdevDevice) -> Option<Rc<PluginDevice>> {
        self.devices.find(|pd| pd.device.points_to(device))
    }

    fn filter_frame(&self, frame_in: &EvdevFrame, filter: u32) -> EvdevFrame {
        let events = evdev_frame_get_events(frame_in);
        let nevents = events.len();

        // +2 because we may add BTN_TOOL_PEN and BTN_TOOL_RUBBER
        let mut frame_out = evdev_frame_new(nevents + 2);
        evdev_frame_set_time(&mut frame_out, evdev_frame_get_time(frame_in));

        for event in events {
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_TOOL_PEN | EVDEV_BTN_TOOL_RUBBER => {
                    // skip
                }
                _ => {
                    let _ = evdev_frame_append(&mut frame_out, std::slice::from_ref(event));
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

        frame_out
    }

    /// Kernel tools are supposed to be mutually exclusive, but we may have
    /// two bits set due to firmware/kernel bugs.
    /// Two cases that have been seen in the wild:
    /// - BTN_TOOL_PEN on proximity in, followed by
    ///   BTN_TOOL_RUBBER later, see #259
    ///   -> We force a prox-out of the pen, trigger prox-in for eraser
    /// - BTN_TOOL_RUBBER on proximity in, but BTN_TOOL_PEN when
    ///   the tip is down, see #702.
    ///   -> We ignore BTN_TOOL_PEN
    ///
    /// In both cases the eraser is what we want, so we bias
    /// towards that.
    fn device_handle_frame(
        &self,
        libinput_plugin: &Sp<LibinputPlugin>,
        device: &Rc<PluginDevice>,
        frame: &mut EvdevFrame,
    ) {
        let nevents = evdev_frame_get_events(frame).len();

        let mut eraser_toggled = false;
        let mut pen_toggled = false;

        for event in evdev_frame_get_events(frame) {
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_TOOL_RUBBER => {
                    eraser_toggled = true;
                    device.eraser_value.set(event.value);
                }
                EVDEV_BTN_TOOL_PEN => {
                    pen_toggled = true;
                    device.pen_value.set(event.value);
                }
                _ => {}
            }
        }

        let eraser_is_down = device.eraser_value.get() != 0;
        let pen_is_down = device.pen_value.get() != 0;

        let mut tools_seen = device.tools_seen.get();
        if !bitmask_bit_is_set(tools_seen, TOOL_DOUBLE_TOOL) {
            let tool_mask =
                bitmask_from_bits(&[TOOL_PEN_DOWN, TOOL_PEN_UP, TOOL_ERASER_DOWN, TOOL_ERASER_UP]);
            if eraser_toggled {
                if eraser_is_down {
                    bitmask_set_bit(&mut tools_seen, TOOL_ERASER_DOWN);
                } else {
                    bitmask_set_bit(&mut tools_seen, TOOL_ERASER_UP);
                }
            }
            if pen_toggled {
                if pen_is_down {
                    bitmask_set_bit(&mut tools_seen, TOOL_PEN_DOWN);
                } else {
                    bitmask_set_bit(&mut tools_seen, TOOL_PEN_UP);
                }
            }
            device.tools_seen.set(tools_seen);
            // If we successfully get all four tool events without
            // a doubled-up tool, assume the device is sane and
            // unregister this device
            if bitmask_all(tools_seen, tool_mask) {
                plugin_log_debug!(
                    libinput_plugin,
                    "device {}: device is fine, unregistering device\n",
                    libinput_device_get_name(&device.device)
                );
                libinput_plugin_enable_device_event_frame(libinput_plugin, &device.device, false);
                self.plugin_device_destroy(device);
                return;
            }
        }

        // rubber after pen
        if eraser_toggled {
            if eraser_is_down && pen_is_down {
                if !pen_toggled {
                    let pen_out_of_prox = self.filter_frame(frame, SKIP_ERASER | PEN_OUT_OF_PROX);
                    libinput_plugin_prepend_evdev_frame(
                        libinput_plugin,
                        &device.device,
                        &pen_out_of_prox,
                    );
                }

                let eraser_in_prox = self.filter_frame(frame, SKIP_PEN | ERASER_IN_PROX);

                libinput_plugin_prepend_evdev_frame(
                    libinput_plugin,
                    &device.device,
                    &eraser_in_prox,
                );
                device.ignore_pen.set(true);

                let mut seen = device.tools_seen.get();
                bitmask_set_bit(&mut seen, TOOL_DOUBLE_TOOL);
                device.tools_seen.set(seen);

                // discard the original frame
                let _ = evdev_frame_reset(frame);

                return;
            } else if !eraser_is_down {
                let eraser_out_of_prox = self.filter_frame(frame, SKIP_PEN | ERASER_OUT_OF_PROX);

                libinput_plugin_prepend_evdev_frame(
                    libinput_plugin,
                    &device.device,
                    &eraser_out_of_prox,
                );

                // Only revert back to the pen if the pen was actually toggled
                // in this frame, otherwise it's just still set from before
                if pen_toggled && pen_is_down {
                    let pen_in_prox = self.filter_frame(frame, SKIP_ERASER | PEN_IN_PROX);
                    libinput_plugin_prepend_evdev_frame(
                        libinput_plugin,
                        &device.device,
                        &pen_in_prox,
                    );
                }

                device.ignore_pen.set(false);

                // discard the original frame
                let _ = evdev_frame_reset(frame);

                return;
            }
        }

        // pen after rubber
        if pen_toggled && eraser_is_down {
            device.ignore_pen.set(true);
        }

        if device.ignore_pen.get() {
            let frame_out = self.filter_frame(frame, SKIP_PEN);
            let _ = evdev_frame_set(frame, evdev_frame_get_events(&frame_out));
            let mut seen = device.tools_seen.get();
            bitmask_set_bit(&mut seen, TOOL_DOUBLE_TOOL);
            device.tools_seen.set(seen);
        } else if pen_is_down {
            let frame_out = self.filter_frame(frame, PEN_IN_PROX);
            let _ = evdev_frame_set(frame, evdev_frame_get_events(&frame_out));
        }
        let _ = nevents;
    }
}

impl LibinputPluginInterface for DoubleToolPlugin {
    fn destroy(&self, _plugin: &LibinputPlugin) {
        // plugin_data_destroy
        self.devices.clear();
    }

    fn device_added(&self, libinput_plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        if libinput_device_has_capability(device, LibinputDeviceCapability::TabletTool) == 0 {
            return;
        }

        libinput_plugin_enable_device_event_frame(libinput_plugin, device, true);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_TOOL_PEN);
        libinput_plugin_enable_evdev_usage(libinput_plugin, EVDEV_BTN_TOOL_RUBBER);

        let pd = Rc::new(PluginDevice {
            device: device.base.self_.lock(),
            ignore_pen: Mut::new(false),
            tools_seen: Mut::new(bitmask_new()),
            pen_value: Mut::new(0),
            eraser_value: Mut::new(0),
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

/// `libinput_tablet_plugin_double_tool`
pub fn libinput_tablet_plugin_double_tool(libinput: &Libinput) {
    let plugin = Rc::new(DoubleToolPlugin {
        devices: Mut::new(Vec::new()),
    });

    let _p = libinput_plugin_new(libinput, "tablet-double-tool", plugin, None);
}
