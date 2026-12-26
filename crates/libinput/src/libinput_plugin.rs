// Ported from libinput 1.31.3 (MIT):
//   src/libinput-plugin.h
//   src/libinput-plugin-private.h
//   src/libinput-plugin.c (the plugin object, plugin timers and frame queueing)
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct libinput_plugin_interface` is the `LibinputPluginInterface` trait; its default
// PORT: methods are the NULL function pointers. A plugin is an `Sp<LibinputPlugin>`.
// PORT: queued frames are `EvdevFrameRef`s, the queued event owning a reference as upstream.
// PORT: the per-plugin event queues are `Mut<Option<Vec<..>>>` (NULL outside frame processing).
// PORT: `print_frame` is called only with the `internal-event-debugging` feature (upstream: EVENT_DEBUGGING).

use crate::evdev::{EvdevDevice, Libevdev};
use crate::evdev_frame::{
    EvdevFrame, EvdevFrameRef, EvdevMask, evdev_frame_clone, evdev_frame_get_events,
    evdev_frame_is_empty, evdev_frame_ref, evdev_frame_share, evdev_frame_unref, evdev_mask_is_set,
    evdev_mask_new, evdev_mask_set_usage, evdev_usage_from,
};
use crate::libinput::LibinputLogPriority;
use crate::libinput_feature::LibinputFeature;
use crate::libinput_log::{log_is_logged, log_msg};
use crate::libinput_plugin_system::{
    libinput_plugin_system_notify_device_feature_disabled, libinput_plugin_system_register_plugin,
    libinput_plugin_system_unregister_plugin, plugin_system_notify_evdev_frame,
};
use crate::libinput_private::{Libinput, LibinputTabletTool, UserData};
use crate::timer::{
    LibinputTimer, libinput_timer_cancel, libinput_timer_destroy, libinput_timer_init,
    libinput_timer_set,
};
use crate::util_bits::{bitmask_clear_bit, bitmask_set_bit};
use crate::util_time::Usec;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, make_shared_cyclic};
use std::rc::Rc;

thread_local! {
    /// `static uint32_t offset` and `static uint32_t last_time` of `print_frame`.
    static PRINT_FRAME_TIMES: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// `print_frame` (`_unused_` upstream: called only with EVENT_DEBUGGING)
#[cfg_attr(not(feature = "internal-event-debugging"), allow(dead_code))]
pub(crate) fn print_frame(libinput: &Libinput, frame: &EvdevFrame, prefix: &str) {
    use crate::evdev_frame::{
        EVDEV_KEY_CAPSLOCK, EVDEV_KEY_ESC, EVDEV_KEY_KP7, EVDEV_KEY_KPDOT, EVDEV_MSC_SCAN,
        EVDEV_MSC_SERIAL, EVDEV_SYN_REPORT, evdev_event_get_code_name, evdev_event_get_type_name,
        evdev_frame_get_time, evdev_usage_enum,
    };
    use crate::util_time::usec_to_millis;

    let (mut offset, mut last_time) = PRINT_FRAME_TIMES.with(|t| t.get());
    let mut time = usec_to_millis(evdev_frame_get_time(frame));

    if offset == 0 {
        offset = time;
        last_time = time.wrapping_sub(offset);
    }

    time = time.wrapping_sub(offset);

    for mut e in evdev_frame_get_events(frame).iter().copied() {
        let usage = evdev_usage_enum(e.usage);

        if (usage > EVDEV_KEY_ESC && usage < EVDEV_KEY_CAPSLOCK)
            || (EVDEV_KEY_KP7..=EVDEV_KEY_KPDOT).contains(&usage)
        {
            e.usage = evdev_usage_from(crate::evdev_frame::EVDEV_KEY_A);
        } else if usage == EVDEV_MSC_SCAN {
            e.value = 30; // KEY_A scancode
        }

        let type_name = evdev_event_get_type_name(&e).unwrap_or("(null)");
        let code_name = evdev_event_get_code_name(&e).unwrap_or("(null)");
        match evdev_usage_enum(e.usage) {
            EVDEV_SYN_REPORT => {
                log_msg(
                    libinput,
                    LibinputLogPriority::Debug,
                    format_args!(
                        "{prefix}{}.{:03} ----------------- EV_SYN ----------------- +{}ms\n",
                        time / 1000,
                        time % 1000,
                        time.wrapping_sub(last_time)
                    ),
                );

                last_time = time;
            }
            EVDEV_MSC_SERIAL => {
                log_msg(
                    libinput,
                    LibinputLogPriority::Debug,
                    format_args!(
                        "{prefix}{}.{:03} {type_name:<16} {code_name:<16} {:#010x}\n",
                        time / 1000,
                        time % 1000,
                        e.value as u32
                    ),
                );
            }
            _ => {
                log_msg(
                    libinput,
                    LibinputLogPriority::Debug,
                    format_args!(
                        "{prefix}{}.{:03} {type_name:<16} {code_name:<20} {:4}\n",
                        time / 1000,
                        time % 1000,
                        e.value
                    ),
                );
            }
        }
    }

    PRINT_FRAME_TIMES.with(|t| t.set((offset, last_time)));
}

/// `plugin_log_msg`
pub fn plugin_log_msg(
    plugin: &LibinputPlugin,
    priority: LibinputLogPriority,
    args: std::fmt::Arguments<'_>,
) {
    let libinput = plugin.libinput.pin();
    if !log_is_logged(&libinput, priority) {
        return;
    }
    let prefix = format!("Plugin:{:<15} - ", plugin.name);
    let message = std::fmt::format(args);
    log_msg(&libinput, priority, format_args!("{prefix}{message}"));
}

#[macro_export]
macro_rules! plugin_log_debug {
    ($p:expr, $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_info {
    ($p:expr, $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_error {
    ($p:expr, $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_bug_kernel {
    ($p:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_bug_libinput {
    ($p:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_bug_client {
    ($p:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("client bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! plugin_log_bug {
    ($p:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_plugin::plugin_log_msg(&$p, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("plugin bug: ", $fmt) $($arg)*)) };
}

/// `struct libinput_plugin_interface`
#[allow(unused_variables)]
pub trait LibinputPluginInterface {
    fn run(&self, plugin: &Sp<LibinputPlugin>) {}
    /// Called when the plugin is destroyed.
    fn destroy(&self, plugin: &LibinputPlugin) {}
    /// A new device was detected; called before `device_added`.
    fn device_new(
        &self,
        plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        evdev: &Libevdev,
        udev_device: &hypertk_uevent::Device,
    ) {
    }
    fn device_ignored(&self, plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {}
    fn device_added(&self, plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {}
    fn device_removed(&self, plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {}
    /// Whether this plugin implements `evdev_frame` (upstream: the function pointer is set).
    fn has_evdev_frame(&self) -> bool {
        false
    }
    fn evdev_frame(
        &self,
        plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        frame: &mut EvdevFrame,
    ) {
    }
    fn tool_configured(&self, plugin: &Sp<LibinputPlugin>, tool: &Sp<LibinputTabletTool>) {}
    fn feature_disabled(
        &self,
        plugin: &Sp<LibinputPlugin>,
        device: &EvdevDevice,
        feature: LibinputFeature,
    ) {
    }
}

/// A frame queued by a plugin (`struct plugin_queued_event`).
pub struct PluginQueuedEvent {
    /// owns a ref
    pub frame: EvdevFrameRef,
    /// owns a ref
    pub device: Sp<EvdevDevice>,
}

/// `plugin_queued_event_destroy`
pub(crate) fn plugin_queued_event_destroy(event: PluginQueuedEvent) {
    let PluginQueuedEvent { frame, device } = event;
    evdev_frame_unref(Some(frame));
    drop(device);
}

pub(crate) fn plugin_queued_event_new(
    frame: &EvdevFrameRef,
    device: Sp<EvdevDevice>,
) -> PluginQueuedEvent {
    PluginQueuedEvent {
        frame: evdev_frame_ref(frame),
        device,
    }
}

/// `struct libinput_plugin`
pub struct LibinputPlugin {
    pub self_: Mut<Wp<LibinputPlugin>>,
    pub libinput: Wp<Libinput>,
    /// sequential index of all plugins
    pub index: usize,
    pub name: String,
    pub user_data: Mut<UserData>,
    pub registered: Mut<bool>,
    pub interface: Rc<dyn LibinputPluginInterface>,
    pub timers: Mut<Vec<Sp<LibinputPluginTimer>>>,
    pub event_queue_after: Mut<Option<Vec<PluginQueuedEvent>>>,
    pub event_queue_before: Mut<Option<Vec<PluginQueuedEvent>>>,
    pub mask: Mut<Option<EvdevMask>>,
}

impl Object for LibinputPlugin {
    /// The teardown of `libinput_plugin_unref` at refcount zero.
    fn destructor(&self) {
        let timers = self.timers.take();
        for timer in &timers {
            libinput_plugin_timer_cancel(timer);
        }
        drop(timers);

        self.interface.destroy(self);
        self.mask.set(None);
    }
}

pub fn libinput_plugin_new(
    libinput: &Libinput,
    name: &str,
    interface: Rc<dyn LibinputPluginInterface>,
    user_data: UserData,
) -> Sp<LibinputPlugin> {
    let index = libinput.plugin_system.next_plugin_index.get();
    libinput.plugin_system.next_plugin_index.set(index + 1);
    let plugin = make_shared_cyclic(|this: &Wp<LibinputPlugin>| LibinputPlugin {
        self_: Mut::new(this.clone()),
        libinput: libinput.self_.get(),
        index,
        name: name.to_owned(),
        user_data: Mut::new(user_data),
        registered: Mut::new(true),
        interface,
        timers: Mut::new(Vec::new()),
        event_queue_after: Mut::new(None),
        event_queue_before: Mut::new(None),
        mask: Mut::new(None),
    });

    if plugin.index >= 32 {
        log_bug_libinput!(libinput, "Too many plugins, maximum is 32\n");
    }

    libinput_plugin_system_register_plugin(&libinput.plugin_system, &plugin);

    plugin
}

pub fn libinput_plugin_unregister(plugin: &Sp<LibinputPlugin>) {
    if !plugin.registered.get() {
        return;
    }
    plugin.registered.set(false);
    let libinput = plugin.libinput.pin();
    libinput_plugin_system_unregister_plugin(&libinput.plugin_system, plugin);
}

pub fn libinput_plugin_ref(plugin: &Sp<LibinputPlugin>) -> Sp<LibinputPlugin> {
    plugin.clone()
}

pub fn libinput_plugin_unref(plugin: Sp<LibinputPlugin>) {
    drop(plugin);
}

pub fn libinput_plugin_set_user_data(plugin: &LibinputPlugin, user_data: UserData) {
    plugin.user_data.set(user_data);
}

pub fn libinput_plugin_get_user_data(plugin: &LibinputPlugin) -> UserData {
    plugin.user_data.get()
}

pub fn libinput_plugin_get_name(plugin: &LibinputPlugin) -> &str {
    &plugin.name
}

pub fn libinput_plugin_get_context(plugin: &LibinputPlugin) -> Wp<Libinput> {
    plugin.libinput.clone()
}

pub fn libinput_plugin_enable_device_event_frame(
    plugin: &LibinputPlugin,
    device: &EvdevDevice,
    enable: bool,
) {
    let mut cb = device.base.plugin_frame_callbacks.get();
    if enable {
        bitmask_set_bit(&mut cb, plugin.index as u32);
    } else {
        bitmask_clear_bit(&mut cb, plugin.index as u32);
    }
    device.base.plugin_frame_callbacks.set(cb);
}

pub fn libinput_plugin_enable_evdev_usage(plugin: &LibinputPlugin, usage: u32) {
    let mut mask = plugin.mask.take().unwrap_or_else(evdev_mask_new);
    evdev_mask_set_usage(&mut mask, evdev_usage_from(usage));
    plugin.mask.set(Some(mask));
}

pub fn libinput_plugin_disable_device_feature(
    plugin: &LibinputPlugin,
    device: &EvdevDevice,
    feature: LibinputFeature,
) {
    let libinput = plugin.libinput.pin();
    // During device-added, only some plugins are loaded so this notifies
    // some of the plugins. All plugins are notified once device-added is
    // complete.
    libinput_plugin_system_notify_device_feature_disabled(&libinput.plugin_system, device, feature);
    let mut df = device.base.disabled_features.get();
    bitmask_set_bit(&mut df, feature as u32);
    device.base.disabled_features.set(df);
}

fn libinput_plugin_queue_evdev_frame(
    before: bool,
    func: &str,
    plugin: &Sp<LibinputPlugin>,
    device: &EvdevDevice,
    frame: &EvdevFrame,
) {
    let queue = if before {
        &plugin.event_queue_before
    } else {
        &plugin.event_queue_after
    };
    if queue.is_none() {
        crate::plugin_log_bug!(plugin, "{}() called outside evdev_frame processing\n", func);
        libinput_plugin_unregister(plugin);
        return;
    }

    let clone = evdev_frame_share(evdev_frame_clone(frame));
    let event = plugin_queued_event_new(&clone, device.base.self_.lock());
    evdev_frame_unref(Some(clone));
    if let Some(q) = queue.borrow_mut().as_mut() {
        q.push(event);
    }
}

pub fn libinput_plugin_append_evdev_frame(
    plugin: &Sp<LibinputPlugin>,
    device: &EvdevDevice,
    frame: &EvdevFrame,
) {
    libinput_plugin_queue_evdev_frame(
        false,
        "libinput_plugin_append_evdev_frame",
        plugin,
        device,
        frame,
    );
}

pub fn libinput_plugin_prepend_evdev_frame(
    plugin: &Sp<LibinputPlugin>,
    device: &EvdevDevice,
    frame: &EvdevFrame,
) {
    libinput_plugin_queue_evdev_frame(
        true,
        "libinput_plugin_prepend_evdev_frame",
        plugin,
        device,
        frame,
    );
}

pub fn libinput_plugin_inject_evdev_frame(
    _plugin: &LibinputPlugin,
    device: &EvdevDevice,
    frame: &mut EvdevFrame,
) {
    if let Some(inject) = device.base.inject_evdev_frame.get() {
        inject(device, frame);
    }
}

pub fn libinput_plugin_run(plugin: &Sp<LibinputPlugin>) {
    plugin.interface.run(plugin);
}

pub fn libinput_plugin_notify_device_new(
    plugin: &Sp<LibinputPlugin>,
    device: &EvdevDevice,
    evdev: &Libevdev,
    udev_device: &hypertk_uevent::Device,
) {
    plugin
        .interface
        .device_new(plugin, device, evdev, udev_device);
}

pub fn libinput_plugin_notify_device_added(plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
    plugin.interface.device_added(plugin, device);
}

pub fn libinput_plugin_notify_device_ignored(plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
    plugin.interface.device_ignored(plugin, device);
}

pub fn libinput_plugin_notify_device_removed(plugin: &Sp<LibinputPlugin>, device: &EvdevDevice) {
    plugin.interface.device_removed(plugin, device);
}

/// `libinput_plugin_process_frame`: returns the events for the next plugin.
pub(crate) fn libinput_plugin_process_frame(
    plugin: &Sp<LibinputPlugin>,
    device: &Sp<EvdevDevice>,
    frame: &EvdevFrameRef,
    queued_events: &mut Vec<PluginQueuedEvent>,
) {
    plugin.event_queue_before.set(Some(Vec::new()));
    plugin.event_queue_after.set(Some(Vec::new()));

    if plugin.interface.has_evdev_frame() {
        // The plugin gets the frame itself; the queues it may fill take copies.
        let mut f = frame.borrow_mut(); // leaf
        plugin.interface.evdev_frame(plugin, device, &mut f);
    }

    let before_events = plugin.event_queue_before.take().unwrap_or_default();
    let after_events = plugin.event_queue_after.take().unwrap_or_default();

    queued_events.extend(before_events);

    if !evdev_frame_is_empty(&frame.borrow()) {
        queued_events.push(plugin_queued_event_new(frame, device.clone()));
    }

    queued_events.extend(after_events);
}

pub(crate) fn plugin_has_mask(plugin: &LibinputPlugin, frame: &EvdevFrame) -> bool {
    // A plugin without a mask wants all events
    let mask = plugin.mask.borrow(); // leaf
    let Some(mask) = mask.as_ref() else {
        return true;
    };

    let events = evdev_frame_get_events(frame);
    // nevents - 1 because we don't check the SYN_REPORT
    events[..events.len() - 1]
        .iter()
        .any(|e| evdev_mask_is_set(mask, e.usage))
}

pub type PluginTimerFunc = Rc<dyn Fn(&Sp<LibinputPlugin>, Usec)>;

/// `struct libinput_plugin_timer`
pub struct LibinputPluginTimer {
    pub plugin: Wp<LibinputPlugin>,
    pub timer: Mut<Sp<LibinputTimer>>,
    pub func: Mut<Option<PluginTimerFunc>>,
    pub user_data: Mut<UserData>,
}

impl Object for LibinputPluginTimer {
    fn destructor(&self) {
        let timer = self.timer.get();
        if timer.valid() {
            libinput_timer_cancel(&timer);
            libinput_timer_destroy(&timer);
        }
    }
}

fn plugin_timer_func(timer: &LibinputPluginTimer, now: Usec) {
    let Some(func) = timer.func.get() else { return };
    let plugin = timer.plugin.lock();
    if !plugin.valid() {
        return;
    }
    let libinput = plugin.libinput.pin();

    plugin.event_queue_before.set(Some(Vec::new()));
    plugin.event_queue_after.set(Some(Vec::new()));
    func(&plugin, now);
    let mut before_events = plugin.event_queue_before.take().unwrap_or_default();
    let after_events = plugin.event_queue_after.take().unwrap_or_default();

    before_events.extend(after_events);

    for event in before_events {
        plugin_system_notify_evdev_frame(
            &libinput.plugin_system,
            &event.device,
            &event.frame,
            Some(&plugin),
        );
        plugin_queued_event_destroy(event);
    }
}

/// Creates a plugin timer; the plugin keeps a reference until it is destroyed.
pub fn libinput_plugin_timer_new(
    plugin: &Sp<LibinputPlugin>,
    name: &str,
    func: PluginTimerFunc,
    user_data: UserData,
) -> Sp<LibinputPluginTimer> {
    let timer_name = format!("{}-{}", plugin.name, name);
    let libinput = plugin.libinput.pin();
    let timer = make_shared_cyclic(|this: &Wp<LibinputPluginTimer>| {
        let weak = this.clone();
        LibinputPluginTimer {
            plugin: plugin.downgrade(),
            timer: Mut::new(libinput_timer_init(
                &libinput,
                &timer_name,
                Rc::new(move |now| {
                    if let Some(t) = weak.try_pin() {
                        plugin_timer_func(&t, now);
                    }
                }),
            )),
            func: Mut::new(Some(func)),
            user_data: Mut::new(user_data),
        }
    });

    plugin.timers.push(timer.clone());
    timer
}

pub fn libinput_plugin_timer_set_user_data(timer: &LibinputPluginTimer, user_data: UserData) {
    timer.user_data.set(user_data);
}

pub fn libinput_plugin_timer_get_user_data(timer: &LibinputPluginTimer) -> UserData {
    timer.user_data.get()
}

pub fn libinput_plugin_timer_ref(timer: &Sp<LibinputPluginTimer>) -> Sp<LibinputPluginTimer> {
    timer.clone()
}

/// Drops the caller's reference; the plugin's list reference goes with the plugin.
pub fn libinput_plugin_timer_unref(timer: Sp<LibinputPluginTimer>) {
    drop(timer);
}

pub fn libinput_plugin_timer_set(timer: &LibinputPluginTimer, expire: Usec) {
    libinput_timer_set(&timer.timer.get(), expire);
}

pub fn libinput_plugin_timer_cancel(timer: &LibinputPluginTimer) {
    libinput_timer_cancel(&timer.timer.get());
}
