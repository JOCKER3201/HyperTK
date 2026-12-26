// Ported from libinput 1.31.3 (MIT):
//   src/evdev-plugin.h
//   src/evdev-plugin.c
// See LICENSES/libinput-MIT.txt.

use crate::evdev::{EvdevDevice, evdev_libinput_context};
use crate::evdev_frame::{EvdevFrame, evdev_frame_get_time, evdev_frame_reset};
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, libinput_plugin_enable_device_event_frame,
    libinput_plugin_new,
};
use crate::libinput_private::Libinput;
use crate::timer::libinput_timer_flush;
use crate::util_time::Usec;
use hyperwm_utils::memory::Sp;
use std::rc::Rc;

fn evdev_process_frame(device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
    let dispatch = device.dispatch.get();

    libinput_timer_flush(&evdev_libinput_context(device), time);

    dispatch.process(device, frame, time);
}

struct EvdevPlugin;

impl LibinputPluginInterface for EvdevPlugin {
    fn device_added(&self, plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
        libinput_plugin_enable_device_event_frame(plugin, device, true);
    }

    fn has_evdev_frame(&self) -> bool {
        true
    }

    /// `evdev_device_dispatch_frame`
    fn evdev_frame(
        &self,
        _plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
        let time = evdev_frame_get_time(frame);
        evdev_process_frame(device, frame, time);

        // Discard event to make the plugin system aware we're done
        let _ = evdev_frame_reset(frame);
    }
}

/// Registers the evdev dispatch plugin, always the last plugin.
pub fn libinput_evdev_dispatch_plugin(libinput: &Libinput) {
    let _p = libinput_plugin_new(libinput, "evdev", Rc::new(EvdevPlugin), None);
}
