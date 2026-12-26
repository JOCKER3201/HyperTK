// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-tablet-proximity-timer.h
//   src/libinput-plugin-tablet-proximity-timer.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the plugin's `struct plugin_data` is the interface object itself (`ProximityTimerPlugin`), so there is
// PORT: no user data; devices are `Rc<PluginDevice>` entries in a `Mut<Vec>`; the device reference
// PORT: (`libinput_device_ref`) is the stored `Sp<EvdevDevice>`. The timer callback captures a weak
// PORT: reference to its `PluginDevice` instead of the `void *data` pointer.
// PORT: `FORCED_PROXOUT_TIMEOUT` is a per-plugin field set when the plugin is created (150 ms under
// PORT: LIBINPUT_RUNNING_TEST_SUITE).

use crate::evdev::EvdevDevice;
use crate::evdev_frame::{
    EVDEV_BTN_STYLUS, EVDEV_BTN_STYLUS2, EVDEV_BTN_STYLUS3, EVDEV_BTN_TOOL_AIRBRUSH,
    EVDEV_BTN_TOOL_BRUSH, EVDEV_BTN_TOOL_FINGER, EVDEV_BTN_TOOL_LENS, EVDEV_BTN_TOOL_MOUSE,
    EVDEV_BTN_TOOL_PEN, EVDEV_BTN_TOOL_PENCIL, EVDEV_BTN_TOOL_RUBBER, EVDEV_BTN_TOUCH, EvdevFrame,
    evdev_event_code, evdev_frame_append_one, evdev_frame_get_events, evdev_frame_get_time,
    evdev_frame_new, evdev_frame_set_time, evdev_usage_enum, evdev_usage_from,
};
use crate::libinput::{
    LibinputDeviceCapability, libinput_device_get_name, libinput_device_get_sysname,
    libinput_device_has_capability,
};
use crate::libinput_plugin::{
    LibinputPlugin, LibinputPluginInterface, LibinputPluginTimer,
    libinput_plugin_enable_device_event_frame, libinput_plugin_new,
    libinput_plugin_prepend_evdev_frame, libinput_plugin_timer_cancel, libinput_plugin_timer_new,
    libinput_plugin_timer_set,
};
use crate::libinput_private::Libinput;
use crate::util_bits::{
    Bitmask, bitmask_clear_bit, bitmask_is_empty, bitmask_new, bitmask_set_bit,
};
use crate::util_time::{Usec, usec_add, usec_cmp, usec_from_millis, usec_is_zero, usec_sub};
use hyperwm_utils::memory::{Mut, Sp};
use std::rc::{Rc, Weak};

/// `BTN_STYLUS3`
const BTN_STYLUS3: u32 = 0x149;

/// `struct plugin_device`
struct PluginDevice {
    prox_out_timer: Mut<Sp<LibinputPluginTimer>>,
    proximity_out_forced: Mut<bool>,
    last_event_time: Mut<Usec>,

    pen_state: Mut<bool>,
    button_state: Mut<Bitmask>,

    device: Sp<EvdevDevice>,
    forced_proxout_timeout: Usec,
}

impl PluginDevice {
    /// `proximity_timer_plugin_set_timer`
    fn set_timer(&self, time: Usec) {
        libinput_plugin_timer_set(
            &self.prox_out_timer.get(),
            usec_add(time, self.forced_proxout_timeout),
        );
    }
}

/// `tablet_proximity_out_quirk_timer_func`
fn proximity_out_quirk_timer_func(
    plugin: &Sp<LibinputPlugin>,
    device: &Rc<PluginDevice>,
    now: Usec,
) {
    if !bitmask_is_empty(device.button_state.get()) {
        device.set_timer(now);
        return;
    }

    let proxout_time = usec_sub(now, device.forced_proxout_timeout);
    if usec_cmp(device.last_event_time.get(), proxout_time) > 0 {
        device.set_timer(device.last_event_time.get());
        return;
    }

    plugin_log_debug!(
        plugin,
        "{}: forcing proximity out after timeout\n",
        libinput_device_get_name(&device.device)
    );

    let mut prox_out_frame = evdev_frame_new(2);
    let _ = evdev_frame_append_one(&mut prox_out_frame, evdev_usage_from(EVDEV_BTN_TOOL_PEN), 0);
    evdev_frame_set_time(&mut prox_out_frame, now);

    libinput_plugin_prepend_evdev_frame(plugin, &device.device, &prox_out_frame);

    device.proximity_out_forced.set(true);
}

/// `struct plugin_data`
struct ProximityTimerPlugin {
    devices: Mut<Vec<Rc<PluginDevice>>>,
    /// The tablet sends events every ~2ms , 50ms should be plenty enough to
    /// detect out-of-range.
    /// This value is higher during test suite runs
    forced_proxout_timeout: Usec,
}

impl ProximityTimerPlugin {
    fn plugin_device_destroy(&self, device: &Rc<PluginDevice>) {
        self.devices.erase_if(|d| Rc::ptr_eq(d, device));
        let timer = device.prox_out_timer.get();
        libinput_plugin_timer_cancel(&timer);
    }

    fn find(&self, device: &EvdevDevice) -> Option<Rc<PluginDevice>> {
        self.devices.find(|pd| pd.device.points_to(device))
    }

    /// Handling for the proximity out workaround. Some tablets only send
    /// BTN_TOOL_PEN on the very first event, then leave it set even when the pen
    /// leaves the detectable range. To libinput this looks like we always have
    /// the pen in proximity.
    ///
    /// To avoid this, we set a timer on BTN_TOOL_PEN in. We expect the tablet to
    /// continuously send events, and while it's doing so we keep updating the
    /// timer. Once we go Xms without an event we assume proximity out and inject
    /// a BTN_TOOL_PEN 0 event into the sequence through the timer func.
    ///
    /// On the next axis event after a prox out we enforce
    /// BTN_TOOL_PEN 1 to force proximity in.
    fn device_handle_frame(
        &self,
        libinput_plugin: &Sp<LibinputPlugin>,
        device: &Rc<PluginDevice>,
        frame: &mut EvdevFrame,
    ) {
        let time = evdev_frame_get_time(frame);
        // First event after adding a device - by definition the pen
        // is in proximity if we get this one
        if usec_is_zero(device.last_event_time.get()) {
            device.set_timer(time);
        }

        device.last_event_time.set(time);

        let mut pen_toggled = false;

        let events: Vec<_> = evdev_frame_get_events(frame).to_vec();
        for event in &events {
            // The proximity timeout is only needed for BTN_TOOL_PEN, devices
            // that require it don't do erasers
            match evdev_usage_enum(event.usage) {
                EVDEV_BTN_STYLUS | EVDEV_BTN_STYLUS2 | EVDEV_BTN_STYLUS3 | EVDEV_BTN_TOUCH => {
                    let mut state = device.button_state.get();
                    // PORT: `evdev_event_code - BTN_STYLUS3` wraps for BTN_STYLUS (0x14b) and BTN_TOUCH
                    // PORT: (0x14a) are above BTN_STYLUS3 (0x149); BTN_STYLUS2 (0x14c) maps to 3.
                    let bit_ = (evdev_event_code(event) as u32).wrapping_sub(BTN_STYLUS3);
                    if event.value != 0 {
                        bitmask_set_bit(&mut state, bit_);
                    } else {
                        bitmask_clear_bit(&mut state, bit_);
                    }
                    device.button_state.set(state);
                }
                EVDEV_BTN_TOOL_PEN => {
                    pen_toggled = true;
                    device.pen_state.set(event.value == 1);
                }
                EVDEV_BTN_TOOL_RUBBER
                | EVDEV_BTN_TOOL_BRUSH
                | EVDEV_BTN_TOOL_PENCIL
                | EVDEV_BTN_TOOL_AIRBRUSH
                | EVDEV_BTN_TOOL_FINGER
                | EVDEV_BTN_TOOL_MOUSE
                | EVDEV_BTN_TOOL_LENS => {
                    libinput_plugin_enable_device_event_frame(
                        libinput_plugin,
                        &device.device,
                        false,
                    );
                    self.plugin_device_destroy(device);
                    return;
                }
                _ => {}
            }
        }

        if pen_toggled {
            if device.pen_state.get() {
                device.set_timer(time);
            } else {
                // If we get a BTN_TOOL_PEN 0 it means the tablet will
                // give us the right events after all and we can disable
                // our timer-based proximity out.
                libinput_plugin_timer_cancel(&device.prox_out_timer.get());
                plugin_log_debug!(
                    libinput_plugin,
                    "{}: proximity out timer unloaded\n",
                    libinput_device_get_name(&device.device)
                );
                libinput_plugin_enable_device_event_frame(libinput_plugin, &device.device, false);
                self.plugin_device_destroy(device);
            }
        } else if device.proximity_out_forced.get() {
            plugin_log_debug!(
                libinput_plugin,
                "{}: forcing proximity in\n",
                libinput_device_get_name(&device.device)
            );
            let _ = evdev_frame_append_one(frame, evdev_usage_from(EVDEV_BTN_TOOL_PEN), 1);
            device.proximity_out_forced.set(false);
            device.set_timer(time);
        }
    }
}

impl LibinputPluginInterface for ProximityTimerPlugin {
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

        let pd = Rc::new(PluginDevice {
            prox_out_timer: Mut::new(Sp::null()),
            proximity_out_forced: Mut::new(false),
            last_event_time: Mut::new(Usec(0)),
            pen_state: Mut::new(false),
            button_state: Mut::new(bitmask_new()),
            device: device.base.self_.lock(),
            forced_proxout_timeout: self.forced_proxout_timeout,
        });

        let weak_pd: Weak<PluginDevice> = Rc::downgrade(&pd);
        let timer = libinput_plugin_timer_new(
            libinput_plugin,
            &libinput_device_get_sysname(device),
            Rc::new(move |plugin: &Sp<LibinputPlugin>, now: Usec| {
                if let Some(pd) = weak_pd.upgrade() {
                    proximity_out_quirk_timer_func(plugin, &pd, now);
                }
            }),
            None,
        );
        pd.prox_out_timer.set(timer);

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

/// `libinput_tablet_plugin_proximity_timer`
pub fn libinput_tablet_plugin_proximity_timer(libinput: &Libinput) {
    // Stop false positives caused by the forced proximity code
    let forced_proxout_timeout = if std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_some() {
        usec_from_millis(150)
    } else {
        Usec(50 * 1000)
    };

    let plugin = Rc::new(ProximityTimerPlugin {
        devices: Mut::new(Vec::new()),
        forced_proxout_timeout,
    });

    let _p = libinput_plugin_new(libinput, "tablet-proximity-timer", plugin, None);
}
