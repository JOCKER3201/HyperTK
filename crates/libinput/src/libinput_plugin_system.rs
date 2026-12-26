// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin-system.h
//   src/libinput-plugin.c (the plugin system functions)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the Lua plugin runtime is not ported: `libinput_plugin_system_load_plugins` loads only the
// PORT: internal C plugins and returns -ENOSYS like an upstream build without plugin support.
// PORT: mtdev (protocol-A devices) is not ported, so `libinput_mtdev_plugin` is never loaded.

use crate::evdev::{EvdevDevice, Libevdev};
use crate::evdev_frame::{
    EvdevFrame, EvdevFrameRef, evdev_frame_get_time, evdev_frame_set_time, evdev_frame_share,
    evdev_frame_unref,
};
use crate::libinput_feature::{LIBINPUT_N_FEATURES, LibinputFeature};
use crate::libinput_plugin::{
    LibinputPlugin, PluginQueuedEvent, libinput_plugin_notify_device_added,
    libinput_plugin_notify_device_ignored, libinput_plugin_notify_device_new,
    libinput_plugin_notify_device_removed, libinput_plugin_process_frame, libinput_plugin_run,
    libinput_plugin_unregister, plugin_has_mask, plugin_queued_event_destroy,
    plugin_queued_event_new,
};
use crate::libinput_private::{Libinput, LibinputTabletTool};
use crate::util_bits::bitmask_bit_is_set;
use crate::util_time::usec_is_zero;
use hyperwm_utils::memory::{Mut, Sp};

/// `LIBINPUT_PLUGIN_ETCDIR`
pub const LIBINPUT_PLUGIN_ETCDIR: &str = "/etc/libinput/plugins";
/// `LIBINPUT_PLUGIN_LIBDIR`
pub const LIBINPUT_PLUGIN_LIBDIR: &str = "/usr/lib/libinput/plugins";

/// `struct libinput_plugin_system`
#[derive(Default)]
pub struct LibinputPluginSystem {
    /// Empty once loaded.
    pub directories: Mut<Vec<String>>,
    pub loaded: Mut<bool>,
    pub autoload: Mut<bool>,
    pub plugins: Mut<Vec<Sp<LibinputPlugin>>>,
    pub removed_plugins: Mut<Vec<Sp<LibinputPlugin>>>,
    /// sequential index of all plugins
    pub next_plugin_index: Mut<usize>,
}

fn plugin_system_append_path(plugin_system: &LibinputPluginSystem, path: &str) {
    if plugin_system.directories.any(|d| d == path) {
        return;
    }
    plugin_system.directories.push(path.to_owned());
}

pub fn libinput_plugin_system_append_path(libinput: &Libinput, path: &str) {
    if libinput.plugin_system.loaded.get() {
        log_bug_client!(libinput, "plugin system already initialized\n");
        return;
    }
    libinput.plugin_system.autoload.set(false);
    plugin_system_append_path(&libinput.plugin_system, path);
}

pub fn libinput_plugin_system_append_default_paths(libinput: &Libinput) {
    if libinput.plugin_system.loaded.get() {
        log_bug_client!(libinput, "plugin system already initialized\n");
        return;
    }
    libinput.plugin_system.autoload.set(false);
    plugin_system_append_path(&libinput.plugin_system, LIBINPUT_PLUGIN_ETCDIR);
    plugin_system_append_path(&libinput.plugin_system, LIBINPUT_PLUGIN_LIBDIR);
}

pub fn libinput_plugin_system_autoload(libinput: &Libinput) {
    if libinput.plugin_system.loaded.get() {
        return;
    }

    if libinput.plugin_system.autoload.get() {
        libinput_plugin_system_append_default_paths(libinput);
        libinput_plugin_system_load_plugins(
            libinput,
            crate::libinput::LIBINPUT_PLUGIN_SYSTEM_FLAG_NONE,
        );
    } else {
        libinput_plugin_system_load_internal_plugins(libinput, &libinput.plugin_system);
    }
}

pub fn libinput_plugin_system_load_plugins(libinput: &Libinput, _flags: u32) -> i32 {
    if libinput.plugin_system.loaded.get() {
        log_bug_client!(
            libinput,
            "{}() called twice\n",
            "libinput_plugin_system_load_plugins"
        );
        return 0;
    }

    // PORT: Lua plugins (HAVE_LUA) are not ported; the directories are dropped.
    libinput.plugin_system.directories.clear();

    libinput_plugin_system_load_internal_plugins(libinput, &libinput.plugin_system);
    libinput.plugin_system.loaded.set(true);

    libinput_plugin_system_run(&libinput.plugin_system);

    -rustix::io::Errno::NOSYS.raw_os_error()
}

pub fn libinput_plugin_system_run(system: &LibinputPluginSystem) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_run(&plugin);
    }
}

pub fn libinput_plugin_system_register_plugin(
    system: &LibinputPluginSystem,
    plugin: &Sp<LibinputPlugin>,
) {
    system.plugins.push(plugin.clone());
}

pub fn libinput_plugin_system_unregister_plugin(
    system: &LibinputPluginSystem,
    plugin: &Sp<LibinputPlugin>,
) {
    if let Some(pos) = system.plugins.position(|p| p == plugin) {
        let p = system.plugins.remove(pos);
        system.removed_plugins.push(p);
    }
}

fn libinput_plugin_system_drop_unregistered_plugins(system: &LibinputPluginSystem) {
    let removed = system.removed_plugins.take();
    drop(removed);
}

pub fn libinput_plugin_system_init() -> LibinputPluginSystem {
    // PORT: AUTOLOAD_PLUGINS is a meson option that defaults to off.
    LibinputPluginSystem {
        directories: Mut::new(Vec::new()),
        loaded: Mut::new(false),
        autoload: Mut::new(false),
        plugins: Mut::new(Vec::new()),
        removed_plugins: Mut::new(Vec::new()),
        next_plugin_index: Mut::new(0),
    }
}

fn libinput_plugin_system_load_internal_plugins(
    libinput: &Libinput,
    system: &LibinputPluginSystem,
) {
    if system.loaded.get() {
        return;
    }
    system.loaded.set(true);

    // PORT: HAVE_MTDEV: libinput_mtdev_plugin is not ported.
    crate::libinput_plugin_tablet_forced_tool::libinput_tablet_plugin_forced_tool(libinput);
    crate::libinput_plugin_tablet_double_tool::libinput_tablet_plugin_double_tool(libinput);
    crate::libinput_plugin_tablet_proximity_timer::libinput_tablet_plugin_proximity_timer(libinput);
    crate::libinput_plugin_tablet_eraser_button::libinput_tablet_plugin_eraser_button(libinput);
    crate::libinput_plugin_button_debounce::libinput_debounce_plugin(libinput);
    crate::libinput_plugin_mouse_wheel_lowres::libinput_mouse_plugin_wheel_lowres(libinput);
    crate::libinput_plugin_mouse_wheel::libinput_mouse_plugin_wheel(libinput);

    // Our own event dispatch is implemented as mini-plugin,
    // guarantee this one to always be last
    crate::evdev_plugin::libinput_evdev_dispatch_plugin(libinput);
}

pub fn libinput_plugin_system_destroy(system: &LibinputPluginSystem) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_unregister(&plugin);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
    system.directories.clear();
}

pub fn libinput_plugin_system_notify_device_new(
    system: &LibinputPluginSystem,
    device: &EvdevDevice,
    evdev: &Libevdev,
    udev_device: &hypertk_uevent::Device,
) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_notify_device_new(&plugin, device, evdev, udev_device);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

pub fn libinput_plugin_system_notify_device_added(
    system: &LibinputPluginSystem,
    device: &EvdevDevice,
) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_notify_device_added(&plugin, device);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);

    // Now that we added all our devices in all our plugins, notify
    // all plugins about disabled features.
    let mut feature = LIBINPUT_N_FEATURES;
    while {
        feature -= 1;
        feature > 0
    } {
        if bitmask_bit_is_set(device.base.disabled_features.get(), feature) {
            libinput_plugin_system_notify_device_feature_disabled(
                system,
                device,
                feature_from_u32(feature),
            );
        }
    }
}

fn feature_from_u32(v: u32) -> LibinputFeature {
    match v {
        1 => LibinputFeature::ButtonDebouncing,
        2 => LibinputFeature::WheelDebouncing,
        3 => LibinputFeature::TouchpadJumpDetection,
        4 => LibinputFeature::TouchpadHysteresis,
        _ => LibinputFeature::TouchpadPalmDetection,
    }
}

pub fn libinput_plugin_system_notify_device_removed(
    system: &LibinputPluginSystem,
    device: &EvdevDevice,
) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_notify_device_removed(&plugin, device);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

pub fn libinput_plugin_system_notify_device_ignored(
    system: &LibinputPluginSystem,
    device: &EvdevDevice,
) {
    for plugin in system.plugins.snapshot() {
        libinput_plugin_notify_device_ignored(&plugin, device);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

pub fn libinput_plugin_system_notify_tablet_tool_configured(
    system: &LibinputPluginSystem,
    tool: &Sp<LibinputTabletTool>,
) {
    for plugin in system.plugins.snapshot() {
        plugin.interface.tool_configured(&plugin, tool);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

pub fn libinput_plugin_system_notify_device_feature_disabled(
    system: &LibinputPluginSystem,
    device: &EvdevDevice,
    feature: LibinputFeature,
) {
    crate::libinput::libinput_device_disable_feature(device, feature);

    for plugin in system.plugins.snapshot() {
        plugin.interface.feature_disabled(&plugin, device, feature);
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

pub(crate) fn plugin_system_notify_evdev_frame(
    system: &LibinputPluginSystem,
    device: &Sp<EvdevDevice>,
    frame: &EvdevFrameRef,
    sender_plugin: Option<&Sp<LibinputPlugin>>,
) {
    // A single event frame may cause each plugin to generate multiple
    // event frames for potentially different devices; replaying is a
    // breadth-first traversal over a queue of frames.
    let our_event = plugin_queued_event_new(frame, device.clone());

    let mut queued_events: Vec<PluginQueuedEvent> = vec![our_event];

    let frame_time = evdev_frame_get_time(&frame.borrow());

    let mut delay = sender_plugin.is_some();

    for plugin in system.plugins.snapshot() {
        // We start processing *after* the sender plugin.
        if delay {
            delay = Some(&plugin) != sender_plugin;
            continue;
        }

        // The list of queued events for the *next* plugin
        let mut next_events = Vec::new();

        for event in std::mem::take(&mut queued_events) {
            if usec_is_zero(evdev_frame_get_time(&event.frame.borrow())) {
                evdev_frame_set_time(&mut event.frame.borrow_mut(), frame_time);
            }

            if !bitmask_bit_is_set(
                device.base.plugin_frame_callbacks.get(),
                plugin.index as u32,
            ) || !plugin_has_mask(&plugin, &event.frame.borrow())
            {
                next_events.push(event);
                continue;
            }

            #[cfg(feature = "internal-event-debugging")]
            {
                let prefix = format!(
                    "{:>7}: plugin {:<22} - ",
                    crate::libinput::libinput_device_get_sysname(&event.device),
                    plugin.name
                );
                crate::libinput_plugin::print_frame(
                    &crate::libinput::libinput_device_get_context(device).pin(),
                    &event.frame.borrow(),
                    &prefix,
                );
            }

            let mut next = Vec::new();
            libinput_plugin_process_frame(&plugin, &event.device, &event.frame, &mut next);
            next_events.extend(next);
            plugin_queued_event_destroy(event);
        }
        queued_events = next_events;
        if queued_events.is_empty() {
            #[cfg(feature = "internal-event-debugging")]
            if system.plugins.snapshot().last() != Some(&plugin) {
                crate::log_debug!(
                    crate::libinput::libinput_device_get_context(device).pin(),
                    "{}: --- empty frame queue - end of events ---\n",
                    plugin.name
                );
            }
            // No more events to process, stop here
            break;
        }
    }

    // Our own evdev plugin is last and discards the event for us
    if !queued_events.is_empty() {
        log_bug_libinput!(
            crate::libinput::libinput_device_get_context(device).pin(),
            "Events left over to replay after last plugin\n"
        );
    }
    libinput_plugin_system_drop_unregistered_plugins(system);
}

// PORT: takes the caller's frame by value (evdev.rs passes a copy) and gives it its first reference.
pub fn libinput_plugin_system_notify_evdev_frame(
    system: &LibinputPluginSystem,
    device: &Sp<EvdevDevice>,
    frame: EvdevFrame,
) {
    let frame = evdev_frame_share(frame);
    plugin_system_notify_evdev_frame(system, device, &frame, None);
    evdev_frame_unref(Some(frame));
}
