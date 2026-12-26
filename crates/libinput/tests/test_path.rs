// Ported from libinput 1.31.3 (MIT):
//   test/test-path.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `litest_add(func, required, excluded)` is `litest_for_each_device(required, excluded, ...)`,
// PORT: `litest_add_for_device(func, which)` is `litest_with_device(which, ...)` and `litest_add_no_device` is a
// PORT: plain test. `libevdev_uinput_destroy` is the drop of the `UinputDevice` (the simulated device and its
// PORT: fixture node go away).
// PORT: the C tests open the real device nodes of the uinput devices; here the nodes are those of the fixture tree
// PORT: and `simple_interface` is `litest_interface(env)`, which opens the simulated devices of the fixture.
// PORT: `libinput_path_add_device(li, libevdev_uinput_get_devnode(uinput))` is `litest_path_add_devnode_in`: the
// PORT: fixture nodes are no device files, so the harness resolves them.
// PORT: path_create_NULL: a Rust `Rc<dyn LibinputInterface>` cannot be NULL, so the NULL interface goes through
// PORT: `libinput_path_create_context_opt`, which takes `Option<Rc<dyn LibinputInterface>>` and checks it as upstream does.
// PORT: path_create_invalid_kerneldev opens `/dev/uinput`, a kernel device node that is no evdev device. The
// PORT: node of a fixture device stands in for it and the interface hands libinput an fd of a plain file (a kernel
// PORT: node that is no evdev device has the same effect: the libevdev initialization fails).
// PORT: path_create_invalid_file and path_create_invalid use a file and a directory below CARGO_TARGET_TMPDIR
// PORT: instead of `/tmp`.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{Libinput, UserData};
use hypertk_libinput::path_seat::{
    libinput_path_add_device, libinput_path_create_context_opt, libinput_path_remove_device,
};
use hypertk_libinput::udev_seat::libinput_udev_assign_seat;
use hyperwm_utils::memory::Sp;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::rc::Rc;
use support::*;

#[derive(Default)]
struct Counter {
    open_func_count: Cell<i32>,
    close_func_count: Cell<i32>,
}

/// `counting_interface`: counts the calls, then does what `simple_interface` does.
struct CountingInterface {
    counter: Rc<Counter>,
    inner: Rc<dyn LibinputInterface>,
}

impl LibinputInterface for CountingInterface {
    fn open_restricted(&self, path: &str, flags: i32) -> RawFd {
        self.counter
            .open_func_count
            .set(self.counter.open_func_count.get() + 1);
        self.inner.open_restricted(path, flags)
    }

    fn close_restricted(&self, fd: RawFd) {
        self.counter
            .close_func_count
            .set(self.counter.close_func_count.get() + 1);
        self.inner.close_restricted(fd);
    }
}

fn counting_interface(env: &Rc<Env>, counter: &Rc<Counter>) -> Rc<dyn LibinputInterface> {
    Rc::new(CountingInterface {
        counter: counter.clone(),
        inner: litest_interface(env),
    })
}

fn counter_data(counter: &Rc<Counter>) -> UserData {
    Some(counter.clone() as Rc<dyn Any>)
}

/// The `fd == &counter` style identity check of user data pointers.
fn is_same_data(data: &UserData, expected: &Rc<impl Any>) -> bool {
    data.as_ref()
        .is_some_and(|d| std::ptr::addr_eq(Rc::as_ptr(d), Rc::as_ptr(expected)))
}

/// A directory of this test run below the target directory.
fn test_dir(env: &Env) -> PathBuf {
    env.root().to_path_buf()
}

/// The four events of the plain pointer device that the uinput tests create.
fn pointer_events() -> [(u16, u16); 4] {
    [
        (EV_KEY, BTN_LEFT),
        (EV_KEY, BTN_RIGHT),
        (EV_REL, REL_X),
        (EV_REL, REL_Y),
    ]
}

fn create_test_device(env: &Rc<Env>, name: &str) -> UinputDevice {
    litest_create_uinput_device(env, name, None, &pointer_events())
}

fn path_add(env: &Env, li: &Libinput, uinput: &UinputDevice) -> Sp<EvdevDevice> {
    litest_path_add_devnode_in(env, li, uinput.devnode())
}

#[test]
#[allow(non_snake_case)]
fn path_create_NULL() {
    let env = litest_env_new();
    let counter = Rc::new(Counter::default());

    let li = libinput_path_create_context_opt(None, None);
    litest_assert!(li.is_none());
    let li = litest_create_path_context(
        &env,
        Some(counting_interface(&env, &counter)),
        counter_data(&counter),
    );
    drop(li);

    litest_assert_int_eq!(counter.open_func_count.get(), 0);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);
}

#[test]
fn path_create_invalid() {
    let env = litest_env_new();
    let path = test_dir(&env);
    let path = path.to_str().expect("path");
    let counter = Rc::new(Counter::default());

    let li = litest_create_path_context(
        &env,
        Some(counting_interface(&env, &counter)),
        counter_data(&counter),
    );

    litest_disable_log_handler(&li);

    let device = libinput_path_add_device(&li, path);
    litest_assert!(!device.valid());

    litest_assert_int_eq!(counter.open_func_count.get(), 0);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);

    litest_restore_log_handler(&li);
    drop(li);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);
}

/// The interface of path_create_invalid_kerneldev: every open hands libinput a plain file instead of an evdev
/// device, as opening a kernel device node that is no evdev device does.
struct NotEvdevInterface {
    file: PathBuf,
    fds: RefCell<HashMap<RawFd, OwnedFd>>,
}

impl LibinputInterface for NotEvdevInterface {
    fn open_restricted(&self, _path: &str, _flags: i32) -> RawFd {
        match std::fs::File::open(&self.file) {
            Ok(file) => {
                let fd = OwnedFd::from(file);
                let raw = fd.as_raw_fd();
                self.fds.borrow_mut().insert(raw, fd);
                raw
            }
            Err(e) => -e.raw_os_error().unwrap_or(5),
        }
    }

    fn close_restricted(&self, fd: RawFd) {
        self.fds.borrow_mut().remove(&fd);
    }
}

#[test]
fn path_create_invalid_kerneldev() {
    let env = litest_env_new();
    let counter = Rc::new(Counter::default());

    // the device node of a kernel device that is not an evdev device
    let kerneldev = create_test_device(&env, "uinput");
    let file = test_dir(&env).join("not-an-evdev-device");
    std::fs::write(&file, b"not an input device").expect("file");
    let inner: Rc<dyn LibinputInterface> = Rc::new(NotEvdevInterface {
        file,
        fds: RefCell::new(HashMap::new()),
    });
    let interface: Rc<dyn LibinputInterface> = Rc::new(CountingInterface {
        counter: counter.clone(),
        inner,
    });

    let li = litest_create_path_context(&env, Some(interface), counter_data(&counter));

    litest_disable_log_handler(&li);

    let device = path_add(&env, &li, &kerneldev);
    litest_assert!(!device.valid());

    litest_assert_int_eq!(counter.open_func_count.get(), 1);
    litest_assert_int_eq!(counter.close_func_count.get(), 1);

    litest_restore_log_handler(&li);
    drop(li);
    litest_assert_int_eq!(counter.close_func_count.get(), 1);
}

#[test]
fn path_create_invalid_file() {
    let env = litest_env_new();
    let counter = Rc::new(Counter::default());

    let path = test_dir(&env).join("litest_path_invalid_file");
    std::fs::write(&path, b"").expect("file");

    let li = litest_create_path_context(
        &env,
        Some(counting_interface(&env, &counter)),
        counter_data(&counter),
    );
    std::fs::remove_file(&path).expect("unlink");

    litest_disable_log_handler(&li);

    let device = libinput_path_add_device(&li, path.to_str().expect("path"));
    litest_assert!(!device.valid());

    litest_assert_int_eq!(counter.open_func_count.get(), 0);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);

    litest_restore_log_handler(&li);
    drop(li);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);
}

#[test]
fn path_create_pathmax_file() {
    const PATH_MAX: usize = 4096;
    let env = litest_env_new();
    let counter = Rc::new(Counter::default());

    let path = "a".repeat(PATH_MAX * 2 - 1);

    let li = litest_create_path_context(
        &env,
        Some(counting_interface(&env, &counter)),
        counter_data(&counter),
    );

    litest_set_log_handler_bug(&li);
    let device = libinput_path_add_device(&li, &path);
    litest_assert!(!device.valid());

    litest_assert_int_eq!(counter.open_func_count.get(), 0);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);

    litest_restore_log_handler(&li);
    drop(li);
    litest_assert_int_eq!(counter.close_func_count.get(), 0);
}

#[test]
fn path_create_destroy() {
    let env = litest_env_new();
    let counter = Rc::new(Counter::default());

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(
        &env,
        Some(counting_interface(&env, &counter)),
        counter_data(&counter),
    );

    litest_disable_log_handler(&li);

    litest_assert!(is_same_data(&libinput_get_user_data(&li), &counter));

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    litest_assert_int_eq!(counter.open_func_count.get(), 1);

    drop(device);
    drop(uinput);
    drop(li);
    litest_assert_int_eq!(counter.close_func_count.get(), 1);
}

#[test]
fn path_force_destroy() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let li = litest_create_path_context(&dev.env, None, None);
        let device = litest_path_add_devnode_in(&dev.env, &li, dev.devnode());
        litest_assert!(device.valid());
        drop(device);

        // `libinput_ref(li)` and then `while (libinput_unref(li) != NULL)`
        let mut refs = vec![libinput_ref(&li), li];
        while let Some(r) = refs.pop() {
            if libinput_unref(r).expired() {
                break;
            }
        }
        litest_assert!(refs.is_empty());
    });
}

#[test]
fn path_set_user_data() {
    let env = litest_env_new();
    let data1 = Rc::new(0i32);
    let data2 = Rc::new(0i32);

    let li = litest_create_path_context(&env, None, Some(data1.clone() as Rc<dyn Any>));
    litest_assert!(is_same_data(&libinput_get_user_data(&li), &data1));
    libinput_set_user_data(&li, Some(data2.clone() as Rc<dyn Any>));
    litest_assert!(is_same_data(&libinput_get_user_data(&li), &data2));

    libinput_unref(li);
}

#[test]
fn path_suspend() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    libinput_suspend(&li);
    libinput_resume(&li);

    drop(device);
    drop(uinput);
    libinput_unref(li);
}

#[test]
fn path_double_suspend() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    libinput_suspend(&li);
    libinput_suspend(&li);
    libinput_resume(&li);

    drop(device);
    drop(uinput);
    libinput_unref(li);
}

#[test]
fn path_double_resume() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    libinput_suspend(&li);
    libinput_resume(&li);
    libinput_resume(&li);

    drop(device);
    drop(uinput);
    libinput_unref(li);
}

/// Dispatches and counts the queued events, each of which must be of type `expected`.
fn count_events_of_type(li: &Libinput, expected: LibinputEventType) -> i32 {
    let mut nevents = 0;
    while let Some(event) = libinput_get_event(li) {
        litest_assert_event_type(&event, expected);
        drop(event);
        nevents += 1;
    }
    nevents
}

#[test]
fn path_add_device_suspend_resume() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput1 = create_test_device(&env, "test device");
    let uinput2 = create_test_device(&env, "test device 2");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput1);
    litest_assert!(device.valid());
    path_add(&env, &li, &uinput2);

    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceAdded);
    litest_assert_int_eq!(nevents, 2);

    libinput_suspend(&li);
    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceRemoved);
    litest_assert_int_eq!(nevents, 2);

    libinput_resume(&li);
    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceAdded);
    litest_assert_int_eq!(nevents, 2);

    drop(device);
    drop(uinput1);
    drop(uinput2);
    libinput_unref(li);
}

#[test]
fn path_add_device_suspend_resume_fail() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput1 = create_test_device(&env, "test device");
    let uinput2 = create_test_device(&env, "test device 2");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput1);
    litest_assert!(device.valid());
    let device = path_add(&env, &li, &uinput2);
    litest_assert!(device.valid());

    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceAdded);
    litest_assert_int_eq!(nevents, 2);

    libinput_suspend(&li);
    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceRemoved);
    litest_assert_int_eq!(nevents, 2);

    // now drop one of the devices
    drop(uinput1);
    let rc = libinput_resume(&li);
    litest_assert_int_eq!(rc, -1);

    litest_dispatch(&li);

    let mut nevents = 0;
    while let Some(event) = libinput_get_event(&li) {
        let type_ = libinput_event_get_type(&event);
        // We expect one device being added, second one fails, causing a removed event for the first one
        if type_ != LibinputEventType::DeviceAdded && type_ != LibinputEventType::DeviceRemoved {
            litest_abort_msg!("Unexpected event type");
        }
        drop(event);
        nevents += 1;
    }

    litest_assert_int_eq!(nevents, 2);

    drop(device);
    drop(uinput2);
    libinput_unref(li);
}

#[test]
fn path_add_device_suspend_resume_remove_device() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);

    let uinput1 = create_test_device(&env, "test device");
    let uinput2 = create_test_device(&env, "test device 2");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput1);
    litest_assert!(device.valid());
    let device = path_add(&env, &li, &uinput2);

    let device = libinput_device_ref(&device);
    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceAdded);
    litest_assert_int_eq!(nevents, 2);

    libinput_suspend(&li);
    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceRemoved);
    litest_assert_int_eq!(nevents, 2);

    // now drop and remove one of the devices
    drop(uinput2);
    libinput_path_remove_device(&device);
    libinput_device_unref(device);

    let rc = libinput_resume(&li);
    litest_assert_int_eq!(rc, 0);

    litest_dispatch(&li);

    let nevents = count_events_of_type(&li, LibinputEventType::DeviceAdded);
    litest_assert_int_eq!(nevents, 1);

    drop(uinput1);
    libinput_unref(li);
}

#[test]
fn path_device_gone() {
    let env = litest_env_new();

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(&env, None, None);

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    litest_drain_events(&li);

    drop(uinput);

    litest_dispatch(&li);

    let event = litest_assert_notnull!(libinput_get_event(&li));
    litest_assert_event_type(&event, LibinputEventType::DeviceRemoved);
    drop(event);

    drop(device);
    libinput_unref(li);
}

#[test]
fn path_seat_recycle() {
    let env = litest_env_new();
    let userdata: UserData = Some(Rc::new(0i32) as Rc<dyn Any>);
    let data = Rc::new(0i32);

    let uinput = create_test_device(&env, "test device");

    let li = litest_create_path_context(&env, None, userdata);

    let device = path_add(&env, &li, &uinput);
    litest_assert!(device.valid());

    litest_dispatch(&li);

    let ev = litest_assert_notnull!(libinput_get_event(&li));
    litest_assert_event_type(&ev, LibinputEventType::DeviceAdded);
    let device = libinput_event_get_device(&ev);
    litest_assert!(device.valid());
    let saved_seat = libinput_device_get_seat(&device);
    libinput_seat_set_user_data(&saved_seat, Some(data.clone() as Rc<dyn Any>));
    let saved_seat = libinput_seat_ref(&saved_seat);
    drop(ev);
    litest_assert!(saved_seat.valid());

    litest_assert_empty_queue(&li);

    libinput_suspend(&li);

    litest_drain_events(&li);

    libinput_resume(&li);

    litest_dispatch(&li);
    let ev = litest_assert_notnull!(libinput_get_event(&li));
    litest_assert_event_type(&ev, LibinputEventType::DeviceAdded);
    let device = libinput_event_get_device(&ev);
    litest_assert!(device.valid());

    let seat = libinput_device_get_seat(&device);
    let user_data = libinput_seat_get_user_data(&seat);
    let mut found = 0;
    if is_same_data(&user_data, &data) {
        found = 1;
        litest_assert!(seat == saved_seat);
    }

    drop(ev);
    litest_assert!(found == 1);

    drop(saved_seat);
    drop(seat);
    drop(device);
    libinput_unref(li);

    drop(uinput);
}

#[test]
fn path_added_seat() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));

        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);

        let device = libinput_event_get_device(&event);
        let seat = libinput_device_get_seat(&device);
        litest_assert!(seat.valid());

        let seat_name = libinput_seat_get_logical_name(&seat);
        litest_assert_str_eq!(seat_name, "default");

        drop(event);
    });
}

#[test]
fn path_seat_change() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;
        let seat2_name = "new seat";

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);

        let device = libinput_event_get_device(&event);
        let device = libinput_device_ref(&device);

        let seat1 = libinput_device_get_seat(&device);
        let seat1 = libinput_seat_ref(&seat1);

        let seat1_name = libinput_seat_get_logical_name(&seat1).to_owned();
        drop(event);

        litest_drain_events(li);

        let rc = libinput_device_set_seat_logical_name(&device, seat2_name);
        litest_assert_int_eq!(rc, 0);

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));

        litest_assert_event_type(&event, LibinputEventType::DeviceRemoved);

        litest_assert!(libinput_event_get_device(&event) == device);
        drop(event);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        litest_assert!(libinput_event_get_device(&event) != device);
        libinput_device_unref(device);

        let device = libinput_event_get_device(&event);
        let seat2 = libinput_device_get_seat(&device);

        litest_assert_str_ne!(libinput_seat_get_logical_name(&seat2), seat1_name);
        litest_assert_str_eq!(libinput_seat_get_logical_name(&seat2), seat2_name);
        drop(event);

        libinput_seat_unref(seat1);

        // litest: the new device is removed here instead of being swapped in for `dev.libinput_device()`
        libinput_path_remove_device(&device);
    });
}

#[test]
fn path_added_device() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        let li = &dev.libinput;

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        let device = libinput_event_get_device(&event);
        litest_assert!(device.valid());

        drop(event);
    });
}

#[test]
fn path_add_device() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        let device = libinput_event_get_device(&event);
        litest_assert!(device.valid());
        let sysname1 = libinput_device_get_sysname(&device);
        drop(event);

        litest_assert_empty_queue(li);

        let device = litest_path_add_devnode(&dev.context(), dev.devnode());
        litest_assert!(device.valid());

        litest_dispatch(li);

        let event = litest_assert_notnull!(libinput_get_event(li));
        litest_assert_event_type(&event, LibinputEventType::DeviceAdded);
        let device = libinput_event_get_device(&event);
        litest_assert!(device.valid());
        let sysname2 = libinput_device_get_sysname(&device);
        drop(event);

        litest_assert_str_eq!(sysname1, sysname2);
    });
}

#[test]
fn path_add_invalid_path() {
    let li = litest_create_context();

    litest_disable_log_handler(&li);
    // PORT: upstream passes "/tmp/", a directory that is no device; CARGO_TARGET_TMPDIR stands in for it.
    let device = libinput_path_add_device(&li, concat!(env!("CARGO_TARGET_TMPDIR"), "/"));
    litest_restore_log_handler(&li);
    litest_assert!(!device.valid());

    litest_dispatch(&li);

    litest_assert_empty_queue(&li);
    litest_destroy_context(li);
}

#[test]
fn path_device_sysname() {
    litest_for_each_device(LITEST_ANY, LITEST_ANY, |dev| {
        litest_dispatch(&dev.libinput);

        let ev = litest_assert_notnull!(libinput_get_event(&dev.libinput));
        litest_assert_event_type(&ev, LibinputEventType::DeviceAdded);
        let device = libinput_event_get_device(&ev);
        litest_assert!(device.valid());
        let sysname = libinput_device_get_sysname(&device);

        litest_assert_int_gt!(sysname.len(), 1);
        litest_assert!(!sysname.contains('/'));
        litest_assert!(sysname.starts_with("event"));

        drop(ev);
    });
}

/// Counts the removed events after a device was removed from the context. Shared by path_remove_device and
/// path_double_remove_device, which differ in how often they remove it.
fn count_remove_events(li: &Libinput) -> i32 {
    let mut remove_event = 0;
    while let Some(event) = libinput_get_event(li) {
        let type_ = libinput_event_get_type(&event);

        if type_ == LibinputEventType::DeviceRemoved {
            remove_event += 1;
        }

        drop(event);
    }
    remove_event
}

#[test]
fn path_remove_device() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        let device = litest_path_add_devnode(&dev.context(), dev.devnode());
        litest_assert!(device.valid());
        litest_drain_events(li);

        libinput_path_remove_device(&device);
        litest_dispatch(li);

        let remove_event = count_remove_events(li);

        litest_assert_int_eq!(remove_event, 1);
    });
}

#[test]
fn path_double_remove_device() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        let device = litest_path_add_devnode(&dev.context(), dev.devnode());
        litest_assert!(device.valid());
        litest_drain_events(li);

        libinput_path_remove_device(&device);
        libinput_path_remove_device(&device);
        litest_dispatch(li);

        let remove_event = count_remove_events(li);

        litest_assert_int_eq!(remove_event, 1);
    });
}

#[test]
fn path_udev_assign_seat() {
    litest_with_device(DeviceType::SynapticsClickpadX220, |dev| {
        let li = &dev.libinput;

        litest_set_log_handler_bug(li);
        let rc = libinput_udev_assign_seat(li, "foo");
        litest_assert_int_eq!(rc, -1);
        litest_restore_log_handler(li);
    });
}

#[test]
fn path_ignore_device() {
    let env = litest_env_new();
    let dev = litest_create(&env, DeviceType::IgnoredMouse, None, None, &[], &[]);

    let li = litest_create_context_in(&env);
    let device = litest_path_add_devnode(&li, dev.devnode());
    litest_assert!(!device.valid());

    litest_destroy_context(li);
    litest_device_destroy(dev);
}
