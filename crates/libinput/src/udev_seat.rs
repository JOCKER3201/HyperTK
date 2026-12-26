// Ported from libinput 1.31.3 (MIT):
//   src/udev-seat.h
//   src/udev-seat.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: libudev is replaced by hypertk-uevent. `struct udev_input` is `UdevInput`, the context's
// PORT: `LibinputInterfaceBackend`; `struct udev_seat` adds nothing to `struct libinput_seat`.

use crate::evdev::EvdevDevice;
use crate::evdev::{
    EvdevDeviceCreate, evdev_device_create, evdev_device_remove, evdev_read_calibration_prop,
};
use crate::libinput::{
    LibinputInterface, ignore_litest_test_suite_device, libinput_add_fd,
    libinput_device_get_udev_device, libinput_init, libinput_init_quirks, libinput_remove_source,
    libinput_seat_init,
};
use crate::libinput_plugin_system::libinput_plugin_system_autoload;
use crate::libinput_private::{
    Libinput, LibinputInterfaceBackend, LibinputSeat, LibinputSource, UserData,
};
use crate::util_strings::strstartswith;
use hypertk_uevent::{Device, Enumerate, Monitor, Udev};
use hyperwm_utils::memory::{Mut, Sp};
use std::any::Any;
use std::os::fd::AsRawFd;
use std::rc::Rc;

const DEFAULT_SEAT: &str = "seat0";
const DEFAULT_SEAT_NAME: &str = "default";

/// Creates the hotplug monitor of a context.
/// PORT: no upstream counterpart; the test harness installs one that is fed from its fixture sysfs tree
/// PORT: instead of a netlink socket, so hotplug tests need no udev daemon and no real device.
pub type MonitorFactory = Rc<dyn Fn(&Udev) -> std::io::Result<Monitor>>;

/// `struct udev_input` without its embedded `struct libinput`.
pub struct UdevInput {
    pub udev: Udev,
    /// PORT: see [`MonitorFactory`]; `None` uses the netlink monitor, as upstream does.
    pub monitor_factory: Mut<Option<MonitorFactory>>,
    pub udev_monitor: Mut<Option<Rc<std::cell::RefCell<Monitor>>>>,
    pub udev_monitor_source: Mut<Option<Rc<LibinputSource>>>,
    pub seat_id: Mut<Option<String>>,
}

fn udev_input(libinput: &Libinput) -> Option<Rc<dyn LibinputInterfaceBackend>> {
    libinput
        .interface_backend
        .get()
        .filter(|b| b.as_any().is::<UdevInput>())
}

fn filter_duplicates(udev_seat: &Sp<LibinputSeat>, udev_device: &Device) -> bool {
    if !udev_seat.valid() {
        return false;
    }
    let new_syspath = udev_device.syspath();
    for device in udev_seat.devices_list.snapshot() {
        let Some(ud) = libinput_device_get_udev_device(&device) else {
            continue;
        };
        if ud.syspath() == new_syspath {
            return true;
        }
    }
    false
}

fn device_added(
    libinput: &Libinput,
    input: &UdevInput,
    udev_device: &Device,
    seat_name: Option<&str>,
) -> i32 {
    let device_seat = udev_device
        .property_value("ID_SEAT")
        .unwrap_or(DEFAULT_SEAT)
        .to_owned();

    if Some(device_seat.as_str()) != input.seat_id.get().as_deref() {
        return 0;
    }

    if ignore_litest_test_suite_device(udev_device) {
        return 0;
    }

    let devnode = udev_device.devnode().unwrap_or("").to_owned();
    let sysname = udev_device.sysname().to_owned();

    // Search for matching logical seat
    let seat_name = seat_name
        .map(str::to_owned)
        .or_else(|| udev_device.property_value("WL_SEAT").map(str::to_owned))
        .unwrap_or_else(|| DEFAULT_SEAT_NAME.to_owned());

    let mut seat = udev_seat_get_named(libinput, &seat_name);

    // There is a race at startup: a device added between setting
    // up the udev monitor and enumerating all current devices may show
    // up in both lists. Filter those out.
    if filter_duplicates(&seat, udev_device) {
        return 0;
    }

    if !seat.valid() {
        seat = udev_seat_create(libinput, &device_seat, &seat_name);
    }

    let device = evdev_device_create(&seat, udev_device);
    drop(seat);

    let device = match device {
        EvdevDeviceCreate::Unhandled => {
            log_info!(
                libinput,
                "{:<7} - not using input device '{}'\n",
                sysname,
                devnode
            );
            return 0;
        }
        EvdevDeviceCreate::Failed => {
            log_info!(
                libinput,
                "{:<7} - failed to create input device '{}'\n",
                sysname,
                devnode
            );
            return 0;
        }
        EvdevDeviceCreate::Device(d) => d,
    };

    evdev_read_calibration_prop(&device);
    device
        .output_name
        .set(udev_device.property_value("WL_OUTPUT").map(str::to_owned));

    0
}

fn device_removed(libinput: &Libinput, udev_device: &Device) {
    let syspath = udev_device.syspath();
    for seat in libinput.seat_list.snapshot() {
        let Some(seat) = seat.try_pin() else { continue };
        for device in seat.devices_list.snapshot() {
            if syspath == device.udev_device.syspath() {
                evdev_device_remove(&device);
                break;
            }
        }
    }
}

fn udev_input_add_devices(libinput: &Libinput, input: &UdevInput) -> i32 {
    let mut e = Enumerate::new(&input.udev);
    e.add_match_subsystem("input");
    let _ = e.scan_devices();
    for entry in e.list_entries().to_vec() {
        let path = entry.name();
        let Ok(device) = Device::new_from_syspath(&input.udev, path) else {
            continue;
        };

        let sysname = device.sysname();
        if !strstartswith(sysname, "event") {
            continue;
        }

        // Skip unconfigured device. udev will send an event
        // when device is fully configured
        if !device.is_initialized() {
            log_debug!(
                libinput,
                "{:<7} - skip unconfigured input device '{}'\n",
                sysname,
                device.devnode().unwrap_or("")
            );
            continue;
        }

        if device_added(libinput, input, &device, None) < 0 {
            return -1;
        }
    }
    0
}

fn evdev_udev_handler(libinput: &Libinput, input: &UdevInput) {
    let Some(monitor) = input.udev_monitor.get() else {
        return;
    };
    let udev_device = monitor.borrow().receive_device();
    let Some(udev_device) = udev_device else {
        return;
    };

    let Some(action) = udev_device.action() else {
        return;
    };
    if !strstartswith(udev_device.sysname(), "event") {
        return;
    }

    if action == "add" {
        device_added(libinput, input, &udev_device, None);
    } else if action == "remove" {
        device_removed(libinput, &udev_device);
    }
}

fn udev_input_remove_devices(libinput: &Libinput) {
    for seat in libinput.seat_list.snapshot() {
        let seat = seat.lock();
        if !seat.valid() {
            continue;
        }
        for device in seat.devices_list.snapshot() {
            evdev_device_remove(&device);
        }
        drop(seat);
    }
}

fn udev_input_disable(libinput: &Libinput, input: &UdevInput) {
    if input.udev_monitor.is_none() {
        return;
    }

    input.udev_monitor.set(None);
    if let Some(source) = input.udev_monitor_source.take() {
        libinput_remove_source(libinput, &source);
    }

    udev_input_remove_devices(libinput);
}

fn udev_input_enable(libinput: &Libinput, input: &UdevInput) -> i32 {
    if input.udev_monitor.is_some() || input.seat_id.is_none() {
        return 0;
    }

    // PORT: a monitor factory installed by the test harness replaces the netlink monitor.
    let monitor = match input.monitor_factory.get() {
        Some(factory) => factory(&input.udev),
        None => Monitor::new_from_netlink(&input.udev, "udev"),
    };
    let mut monitor = match monitor {
        Ok(m) => m,
        Err(_) => {
            log_info!(libinput, "udev: failed to create the udev monitor\n");
            return -1;
        }
    };

    monitor.filter_add_match_subsystem_devtype("input", None);

    if monitor.enable_receiving().is_err() {
        log_info!(libinput, "udev: failed to bind the udev monitor\n");
        return -1;
    }

    let fd = monitor.fd().as_raw_fd();
    let monitor = Rc::new(std::cell::RefCell::new(monitor));
    input.udev_monitor.set(Some(monitor));

    let this = libinput.self_.get();
    let source = libinput_add_fd(
        libinput,
        fd,
        Rc::new(move || {
            let Some(li) = this.try_pin() else { return };
            let Some(backend) = udev_input(&li) else {
                return;
            };
            if let Some(input) = backend.as_any().downcast_ref::<UdevInput>() {
                evdev_udev_handler(&li, input);
            }
        }),
    );
    let Some(source) = source else {
        input.udev_monitor.set(None);
        return -1;
    };
    input.udev_monitor_source.set(Some(source));

    if udev_input_add_devices(libinput, input) < 0 {
        udev_input_disable(libinput, input);
        return -1;
    }

    0
}

fn udev_seat_create(libinput: &Libinput, device_seat: &str, seat_name: &str) -> Sp<LibinputSeat> {
    libinput_seat_init(libinput, device_seat, seat_name, Rc::new(|_seat| {}))
}

fn udev_seat_get_named(libinput: &Libinput, seat_name: &str) -> Sp<LibinputSeat> {
    for seat in libinput.seat_list.snapshot() {
        let seat = seat.lock();
        if seat.valid() && seat.logical_name == seat_name {
            return seat;
        }
    }
    Sp::null()
}

impl LibinputInterfaceBackend for UdevInput {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn resume(&self, libinput: &Libinput) -> i32 {
        udev_input_enable(libinput, self)
    }

    fn suspend(&self, libinput: &Libinput) {
        udev_input_disable(libinput, self);
    }

    fn destroy(&self, _libinput: &Libinput) {
        self.seat_id.set(None);
    }

    fn device_change_seat(&self, device: &Sp<EvdevDevice>, seat_name: &str) -> i32 {
        let libinput = device.base.seat.pin().libinput.pin();
        let udev_device = device.udev_device.clone();
        device_removed(&libinput, &udev_device);
        device_added(&libinput, self, &udev_device, Some(seat_name))
    }
}

pub fn libinput_udev_create_context(
    interface: Rc<dyn LibinputInterface>,
    user_data: UserData,
    udev: &Udev,
) -> Option<Sp<Libinput>> {
    let backend = Rc::new(UdevInput {
        udev: udev.clone(),
        monitor_factory: Mut::new(None),
        udev_monitor: Mut::new(None),
        udev_monitor_source: Mut::new(None),
        seat_id: Mut::new(None),
    });
    libinput_init(interface, backend, user_data)
}

// PORT: upstream starts with `if (!interface || !udev) return NULL;`; the function above takes an `Rc` and a reference
// PORT: that cannot be NULL, so this variant takes the possibly missing arguments and returns `None` for them.
pub fn libinput_udev_create_context_opt(
    interface: Option<Rc<dyn LibinputInterface>>,
    user_data: UserData,
    udev: Option<&Udev>,
) -> Option<Sp<Libinput>> {
    let (interface, udev) = (interface?, udev?);
    libinput_udev_create_context(interface, user_data, udev)
}

// PORT: upstream starts with `if (!seat_id) return -1;`; `&str` cannot be NULL, so this variant takes the possibly
// PORT: missing seat id.
pub fn libinput_udev_assign_seat_opt(libinput: &Libinput, seat_id: Option<&str>) -> i32 {
    let Some(seat_id) = seat_id else {
        return -1;
    };
    libinput_udev_assign_seat(libinput, seat_id)
}

pub fn libinput_udev_assign_seat(libinput: &Libinput, seat_id: &str) -> i32 {
    if seat_id.len() > 256 {
        log_bug_client!(libinput, "Unexpected seat id, limited to 256 characters.\n");
        return -1;
    }

    let Some(backend) = udev_input(libinput) else {
        log_bug_client!(libinput, "Mismatching backends.\n");
        return -1;
    };
    let input = backend
        .as_any()
        .downcast_ref::<UdevInput>()
        .expect("checked by udev_input");

    if input.seat_id.is_some() {
        return -1;
    }

    libinput_plugin_system_autoload(libinput);

    // We cannot do this during udev_create_context because the log
    // handler isn't set up there; we can expect it to be set up by now.
    libinput_init_quirks(libinput);

    input.seat_id.set(Some(seat_id.to_owned()));

    if udev_input_enable(libinput, input) < 0 {
        return -1;
    }

    0
}
