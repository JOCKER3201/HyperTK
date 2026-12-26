// Ported from libinput 1.31.3 (MIT):
//   src/path-seat.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct path_input` is `PathInput`, the context's `LibinputInterfaceBackend`; `struct path_seat` adds
// PORT: nothing to `struct libinput_seat` and is a plain `LibinputSeat`.
// PORT: devices are compared by syspath instead of `udev_device` pointer identity.

use crate::evdev::{
    EvdevDevice, EvdevDeviceCreate, evdev_device_create, evdev_device_remove,
    evdev_read_calibration_prop,
};
use crate::libinput::{LibinputInterface, libinput_init, libinput_init_quirks, libinput_seat_init};
use crate::libinput_plugin_system::libinput_plugin_system_autoload;
use crate::libinput_private::{Libinput, LibinputInterfaceBackend, LibinputSeat, UserData};
use hypertk_uevent::{Device, Udev};
use hyperwm_utils::memory::{Mut, Sp};
use std::any::Any;
use std::rc::Rc;

/// `struct path_input` without its embedded `struct libinput`.
pub struct PathInput {
    pub udev: Udev,
    pub path_list: Mut<Vec<Device>>,
}

const DEFAULT_SEAT: &str = "seat0";
const DEFAULT_SEAT_NAME: &str = "default";
const PATH_MAX: usize = 4096;

fn path_input(libinput: &Libinput) -> Option<Rc<dyn LibinputInterfaceBackend>> {
    libinput
        .interface_backend
        .get()
        .filter(|b| b.as_any().is::<PathInput>())
}

fn path_disable_device(device: &EvdevDevice) {
    let seat = device.base.seat.get();
    for dev in seat.devices_list.snapshot() {
        if !std::ptr::eq(&*dev, device) {
            continue;
        }
        evdev_device_remove(device);
        break;
    }
}

fn path_input_disable(libinput: &Libinput) {
    for seat in libinput.seat_list.snapshot() {
        let seat = seat.lock();
        if !seat.valid() {
            continue;
        }
        for device in seat.devices_list.snapshot() {
            path_disable_device(&device);
        }
        drop(seat);
    }
}

fn path_seat_create(
    libinput: &Libinput,
    seat_name: &str,
    seat_logical_name: &str,
) -> Sp<LibinputSeat> {
    libinput_seat_init(libinput, seat_name, seat_logical_name, Rc::new(|_seat| {}))
}

fn path_seat_get_named(
    libinput: &Libinput,
    seat_name_physical: &str,
    seat_name_logical: &str,
) -> Sp<LibinputSeat> {
    for seat in libinput.seat_list.snapshot() {
        let seat = seat.lock();
        if seat.valid()
            && seat.physical_name == seat_name_physical
            && seat.logical_name == seat_name_logical
        {
            return seat;
        }
    }
    Sp::null()
}

fn path_seat_get_for_device(
    libinput: &Libinput,
    udev_device: &Device,
    seat_logical_name_override: Option<&str>,
) -> Sp<LibinputSeat> {
    let seat_name = udev_device
        .property_value("ID_SEAT")
        .unwrap_or(DEFAULT_SEAT)
        .to_owned();

    let seat_logical_name = match seat_logical_name_override {
        Some(n) => n.to_owned(),
        None => udev_device
            .property_value("WL_SEAT")
            .unwrap_or(DEFAULT_SEAT_NAME)
            .to_owned(),
    };

    let mut seat = path_seat_get_named(libinput, &seat_name, &seat_logical_name);

    if !seat.valid() {
        seat = path_seat_create(libinput, &seat_name, &seat_logical_name);
    }
    if !seat.valid() {
        log_info!(
            libinput,
            "{}: failed to create seat for device '{}'.\n",
            udev_device.sysname(),
            udev_device.devnode().unwrap_or("")
        );
    }
    // PORT: the seat name allocation (and its log_error) cannot fail in Rust.
    seat
}

fn path_device_enable(
    libinput: &Libinput,
    udev_device: &Device,
    seat_logical_name_override: Option<&str>,
) -> Sp<EvdevDevice> {
    let devnode = udev_device.devnode().unwrap_or("");
    let sysname = udev_device.sysname();

    let seat = path_seat_get_for_device(libinput, udev_device, seat_logical_name_override);
    if !seat.valid() {
        return Sp::null();
    }

    let device = evdev_device_create(&seat, udev_device);
    drop(seat);

    let device = match device {
        EvdevDeviceCreate::Unhandled => {
            log_info!(
                libinput,
                "{:<7} - not using input device '{}'.\n",
                sysname,
                devnode
            );
            return Sp::null();
        }
        EvdevDeviceCreate::Failed => {
            log_info!(
                libinput,
                "{:<7} - failed to create input device '{}'.\n",
                sysname,
                devnode
            );
            return Sp::null();
        }
        EvdevDeviceCreate::Device(d) => d,
    };

    evdev_read_calibration_prop(&device);
    device
        .output_name
        .set(udev_device.property_value("WL_OUTPUT").map(str::to_owned));

    device
}

fn path_input_enable(libinput: &Libinput, input: &PathInput) -> i32 {
    for dev in input.path_list.snapshot() {
        if !path_device_enable(libinput, &dev, None).valid() {
            path_input_disable(libinput);
            return -1;
        }
    }
    0
}

fn path_create_device(
    libinput: &Libinput,
    input: &PathInput,
    udev_device: &Device,
    seat_name: Option<&str>,
) -> Sp<EvdevDevice> {
    input.path_list.borrow_mut().insert(0, udev_device.clone());

    let device = path_device_enable(libinput, udev_device, seat_name);

    if !device.valid() {
        // path_device_destroy(dev): the entry inserted above, not other entries of the same device node
        input.path_list.remove(0);
    }

    device
}

impl LibinputInterfaceBackend for PathInput {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn resume(&self, libinput: &Libinput) -> i32 {
        path_input_enable(libinput, self)
    }

    fn suspend(&self, libinput: &Libinput) {
        path_input_disable(libinput);
    }

    fn destroy(&self, _libinput: &Libinput) {
        self.path_list.clear();
    }

    fn device_change_seat(&self, device: &Sp<EvdevDevice>, seat_name: &str) -> i32 {
        let libinput = device.base.seat.pin().libinput.pin();
        let udev_device = device.udev_device.clone();
        let mut rc = -1;

        libinput_path_remove_device(device);

        if path_create_device(&libinput, self, &udev_device, Some(seat_name)).valid() {
            rc = 0;
        }
        rc
    }
}

pub fn libinput_path_create_context(
    interface: Rc<dyn LibinputInterface>,
    user_data: UserData,
) -> Option<Sp<Libinput>> {
    let udev = Udev::new();
    let backend = Rc::new(PathInput {
        udev,
        path_list: Mut::new(Vec::new()),
    });
    libinput_init(interface, backend, user_data)
}

// PORT: upstream starts with `if (!interface) return NULL;`; the function above takes an `Rc` that cannot be NULL, so
// PORT: this variant takes the possibly missing interface and returns `None` for it.
pub fn libinput_path_create_context_opt(
    interface: Option<Rc<dyn LibinputInterface>>,
    user_data: UserData,
) -> Option<Sp<Libinput>> {
    let interface = interface?;
    libinput_path_create_context(interface, user_data)
}

/// `libinput_path_create_context` with an explicit udev context (fixture roots in tests).
pub fn libinput_path_create_context_with_udev(
    interface: Rc<dyn LibinputInterface>,
    user_data: UserData,
    udev: Udev,
) -> Option<Sp<Libinput>> {
    let backend = Rc::new(PathInput {
        udev,
        path_list: Mut::new(Vec::new()),
    });
    libinput_init(interface, backend, user_data)
}

fn udev_device_from_devnode(libinput: &Libinput, udev: &Udev, devnode: &str) -> Option<Device> {
    let st = rustix::fs::stat(devnode).ok()?;
    let devnum = st.st_rdev;
    let mut count = 0;

    let mut dev = Device::new_from_devnum(udev, 'c', devnum).ok();
    while let Some(d) = &dev {
        if d.is_initialized() {
            break;
        }
        count += 1;
        if count > 200 {
            log_bug_libinput!(libinput, "udev device never initialized ({})\n", devnode);
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        dev = Device::new_from_devnum(udev, 'c', devnum).ok();
    }
    dev
}

pub fn libinput_path_add_device(libinput: &Libinput, path: &str) -> Sp<EvdevDevice> {
    if path.len() > PATH_MAX {
        log_bug_client!(
            libinput,
            "Unexpected path, limited to {} characters.\n",
            PATH_MAX
        );
        return Sp::null();
    }

    let Some(backend) = path_input(libinput) else {
        log_bug_client!(libinput, "Mismatching backends.\n");
        return Sp::null();
    };
    let input = backend
        .as_any()
        .downcast_ref::<PathInput>()
        .expect("checked by path_input");

    let Some(udev_device) = udev_device_from_devnode(libinput, &input.udev, path) else {
        log_bug_client!(libinput, "Invalid path {}\n", path);
        return Sp::null();
    };

    libinput_path_add_udev_device(libinput, input, &udev_device)
}

/// The part of `libinput_path_add_device` after the device node lookup.
pub fn libinput_path_add_udev_device(
    libinput: &Libinput,
    input: &PathInput,
    udev_device: &Device,
) -> Sp<EvdevDevice> {
    if crate::libinput::ignore_litest_test_suite_device(udev_device) {
        return Sp::null();
    }

    libinput_plugin_system_autoload(libinput);

    // We cannot do this during path_create_context because the log
    // handler isn't set up there; so we do it on the first add_device.
    libinput_init_quirks(libinput);

    path_create_device(libinput, input, udev_device, None)
}

pub fn libinput_path_remove_device(device: &Sp<EvdevDevice>) {
    let libinput = device.base.seat.pin().libinput.pin();
    let Some(backend) = path_input(&libinput) else {
        log_bug_client!(libinput, "Mismatching backends.\n");
        return;
    };
    let input = backend
        .as_any()
        .downcast_ref::<PathInput>()
        .expect("checked by path_input");

    let syspath = device.udev_device.syspath().to_owned();
    if let Some(pos) = input.path_list.position(|d| d.syspath() == syspath) {
        let dev = input.path_list.remove(pos);
        drop(dev);
    }

    let seat = device.base.seat.get();
    path_disable_device(device);
    drop(seat);
}
