// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-mouse-wheel-lowres.h
//   src/libinput-plugin-mouse-wheel-lowres.c
// See LICENSES/libinput-MIT.txt.

use crate::evdev::{EvdevDevice, Libevdev};
use crate::evdev_frame::*;
use crate::evdev_log_info;
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, libinput_plugin_enable_device_event_frame,
    libinput_plugin_enable_evdev_usage, libinput_plugin_new,
};
use crate::libinput_private::Libinput;
use hypertk_evdev as ev;
use hyperwm_utils::memory::Sp;
use std::rc::Rc;

struct WheelLowresPlugin;

impl LibinputPluginInterface for WheelLowresPlugin {
    fn device_new(
        &self,
        plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        libevdev: &Libevdev,
        _udev_device: &hypertk_uevent::Device,
    ) {
        let (wheel, hwheel) = {
            let evdev = libevdev.borrow(); // leaf
            if evdev.has_event_code(ev::EV_REL, ev::REL_WHEEL_HI_RES)
                || evdev.has_event_code(ev::EV_REL, ev::REL_HWHEEL_HI_RES)
            {
                return;
            }
            (
                evdev.has_event_code(ev::EV_REL, ev::REL_WHEEL),
                evdev.has_event_code(ev::EV_REL, ev::REL_HWHEEL),
            )
        };

        if wheel || hwheel {
            evdev_log_info!(device, "emulating high-resolution scroll wheel events.\n");
        }

        if wheel {
            let _ = libevdev
                .borrow_mut()
                .enable_event_code(ev::EV_REL, ev::REL_WHEEL_HI_RES, None);
        }

        if hwheel {
            let _ =
                libevdev
                    .borrow_mut()
                    .enable_event_code(ev::EV_REL, ev::REL_HWHEEL_HI_RES, None);
        }

        libinput_plugin_enable_device_event_frame(plugin, device, true);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_WHEEL);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_HWHEEL);

        // A device may have those disabled via a quirk but we just re-enabled it above. Make
        // sure we get those events too to filter them out
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_WHEEL_HI_RES);
        libinput_plugin_enable_evdev_usage(plugin, EVDEV_REL_HWHEEL_HI_RES);
    }

    fn has_evdev_frame(&self) -> bool {
        true
    }

    fn evdev_frame(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        _device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        let events = evdev_frame_get_events(frame).to_vec();
        let nevents = events.len();

        let mut filtered_frame = evdev_frame_new(nevents + 2);
        for e in &events {
            match evdev_usage_enum(e.usage) {
                EVDEV_REL_WHEEL_HI_RES | EVDEV_REL_HWHEEL_HI_RES => {
                    // In the uncommon case that our device sends high-res events filter those
                    // out. This can happen on devices that have the highres scroll axes disabled
                    // via quirks. The device still sends events so when we re-enable the axis in
                    // wheel_plugin_device_new we get the device events again, effectively
                    // duplicating the high resolution scroll events.
                }
                EVDEV_REL_WHEEL => {
                    let _ = evdev_frame_append(&mut filtered_frame, std::slice::from_ref(e));
                    let _ = evdev_frame_append_one(
                        &mut filtered_frame,
                        evdev_usage_from(EVDEV_REL_WHEEL_HI_RES),
                        e.value * 120,
                    );
                }
                EVDEV_REL_HWHEEL => {
                    let _ = evdev_frame_append(&mut filtered_frame, std::slice::from_ref(e));
                    let _ = evdev_frame_append_one(
                        &mut filtered_frame,
                        evdev_usage_from(EVDEV_REL_HWHEEL_HI_RES),
                        e.value * 120,
                    );
                }
                _ => {
                    let _ = evdev_frame_append(&mut filtered_frame, std::slice::from_ref(e));
                }
            }
        }

        let _ = evdev_frame_set(frame, evdev_frame_get_events(&filtered_frame));
    }
}

pub fn libinput_mouse_plugin_wheel_lowres(libinput: &Libinput) {
    let _p = libinput_plugin_new(
        libinput,
        "mouse-wheel-lowres",
        Rc::new(WheelLowresPlugin),
        None,
    );
}
