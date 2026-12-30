// Ported from libinput 1.31.3 (MIT):
//   test/litest.c
//   test/litest.h
//   test/litest-int.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: litest creates uinput devices that udev announces; here a device is a simulated
// PORT: `hypertk_evdev::SimDevice` plus a fixture sysfs tree under CARGO_TARGET_TMPDIR that
// PORT: `hypertk_uevent` reads. `open_restricted` hands libinput a client of the simulated device, so the
// PORT: code under test runs unchanged. No real device, /dev/uinput or udev database is touched.
// PORT: the udev properties come from `hypertk_uevent`'s own ID_INPUT classification plus the device's
// PORT: `udev_properties`; `EVDEV_ABS_xx` properties are applied to the simulated device (upstream: udev's
// PORT: keyboard builtin does that to the real one).
// PORT: the test registry (`litest_add*`, the fork runner) is not ported: tests are `#[test]` functions that loop over
// PORT: the device matrix (`litest_for_each_device` and friends) and over ranges and parameters (`params.rs`).
// PORT: the Lua plugin directory of `litest_create_context_with_plugindir` is not ported (no Lua runtime).
// PORT: a udev context (`litest_create_udev_context`) enumerates the fixture tree and hears about devices that are
// PORT: created and destroyed through a monitor that the fixture feeds (upstream: the netlink socket of udev).
// PORT: the fixture nodes are no device files: `litest_path_add_devnode*` replaces `libinput_path_add_device(path)`.
// PORT: protocol A devices (mtdev) are left out of the device matrix.

//! The litest harness: context, device creation, event injection.

// The signatures follow the upstream C functions (many coordinates) and nested ifs keep upstream's structure.
#![allow(clippy::too_many_arguments, clippy::collapsible_if)]

use super::device_def::*;
use super::libwacom_data::{
    litest_apply_libwacom_dirs, litest_extra_udev_properties, litest_udev_name_omitted,
};
use super::params::{Parameters, Range, TestParams, litest_range_values};
use hypertk_evdev::{
    CodeData, EV_ABS, EV_KEY, EV_REL, EV_SW, EV_SYN, Evdev, GrabMode, INPUT_PROP_MAX,
    INPUT_PROP_SEMI_MT, InputAbsinfo, InputId, KEY_RESERVED, SYN_REPORT, SimDevice,
};
use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::{
    LIBINPUT_PLUGIN_SYSTEM_FLAG_NONE, LibinputInterface, LibinputLogPriority, LibinputSwitch,
    LibinputSwitchState, libinput_device_get_quirks, libinput_dispatch,
};
use hypertk_libinput::libinput_plugin_system::libinput_plugin_system_load_plugins;
use hypertk_libinput::libinput_private::{Libinput, UserData};
use hypertk_libinput::path_seat::{
    PathInput, libinput_path_add_udev_device, libinput_path_create_context_with_udev,
    libinput_path_remove_device,
};
use hypertk_libinput::quirks::{QlogType, Quirks, quirks_init_subsystem_with};
use hypertk_libinput::udev_seat::{MonitorFactory, UdevInput, libinput_udev_create_context};
use hypertk_uevent::input_class::Bitmap;
use hypertk_uevent::{Device, Monitor, MonitorSource, Udev, UdevRoots, wire};
use hyperwm_utils::memory::Sp;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Deref;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static ENV_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// The directory that holds the system quirks: the data files vendored with the crate (`LIBINPUT_QUIRKS_DIR` overrides
/// it, as it does upstream). The tests never read the system's installed copy.
///
/// PORT: upstream's `litest_setup_quirks` picks `LIBINPUT_QUIRKS_SRCDIR` when `builddir_lookup(NULL)` is true and the
/// PORT: installed `LIBINPUT_QUIRKS_DIR` otherwise. The port always takes the vendored directory, so that no run (a
/// PORT: release profile, a relocated test executable) ever reads an installed copy; `builddir_lookup` itself is ported in
/// PORT: `hypertk_libinput::builddir` and tested in test_builddir_lookup.rs.
const SYSTEM_QUIRKS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/quirks");

pub fn msleep(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// `LITEST_VERBOSE` is upstream's `--verbose`.
pub fn litest_verbose() -> bool {
    std::env::var_os("LITEST_VERBOSE").is_some()
}

/// `struct litest_context`: the state the harness keeps per libinput context. It is the context's user data (`struct
/// litest_user_data`).
#[derive(Default)]
pub struct LitestContext {
    /// The paths libinput opened, the most recent first (`ctx->paths`).
    paths: RefCell<Vec<PathFd>>,
    /// `litest_user_data.private`
    private: RefCell<Option<Rc<dyn Any>>>,
}

/// `struct path`
struct PathFd {
    path: String,
    fd: RawFd,
    /// The handle the grab ioctls go through, created on the first grab. It is a second handle on the client that
    /// libinput reads from, as upstream's `ioctl(p->fd, EVIOCGRAB)` addresses the fd libinput holds.
    grabber: Option<Evdev>,
}

/// A device of the fixture tree: the kernel side and the udev side.
#[derive(Clone)]
struct Fixture {
    sim: Rc<SimDevice>,
    udev_device: Device,
}

/// The state shared by contexts and devices: the fixture tree and the simulated devices.
pub struct Env {
    root: PathBuf,
    udev: Udev,
    /// devnode -> simulated device and its fixture device
    devices: RefCell<HashMap<String, Fixture>>,
    /// fds handed to libinput by `open_restricted`
    fds: RefCell<HashMap<RawFd, OwnedFd>>,
    counter: Cell<u32>,
    /// The sending ends of the hotplug monitors of the udev contexts (what the netlink socket is upstream).
    monitors: RefCell<Vec<UnixDatagram>>,
    seqnum: Cell<u64>,
}

/// `LIBINPUT_RUNNING_TEST_SUITE` is set by upstream's litest `main()` before any context exists: the tablet proximity
/// and eraser button timers use 150 ms instead of 50/30 ms (so a slow test machine does not trigger forced proximity
/// outs), and libinput stops ignoring the test devices. It is set once, before the first fixture is created.
fn set_running_test_suite() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: runs inside `Once` before the first context of this process exists, and nothing in the test
        // binaries reads the environment through libc concurrently (everything goes through `std::env`, which locks).
        unsafe { std::env::set_var("LIBINPUT_RUNNING_TEST_SUITE", "1") };
    });
}

impl Env {
    fn new() -> Rc<Env> {
        set_running_test_suite();
        let n = ENV_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("litest-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (sys, dev, run) = (root.join("sys"), root.join("dev"), root.join("run-udev"));
        for d in [&sys, &dev, &run] {
            std::fs::create_dir_all(d).expect("fixture directory");
        }
        let udev = Udev::with_roots(UdevRoots { sys, dev, run });
        Rc::new(Env {
            root,
            udev,
            devices: RefCell::new(HashMap::new()),
            fds: RefCell::new(HashMap::new()),
            counter: Cell::new(0),
            monitors: RefCell::new(Vec::new()),
            seqnum: Cell::new(0),
        })
    }

    /// The udev context on the fixture tree (the `struct udev *` of a test).
    pub fn udev(&self) -> &Udev {
        &self.udev
    }

    /// The directory of the fixture tree.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Sends the hotplug message for `dev` to every udev context (`udev_monitor` events).
    fn broadcast(&self, action: &str, dev: &Device) {
        let mut props: Vec<(String, String)> = dev
            .properties()
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "ACTION" | "DEVPATH" | "SUBSYSTEM" | "DEVNAME" | "SEQNUM"
                )
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.seqnum.set(self.seqnum.get() + 1);
        props.push(("ACTION".to_owned(), action.to_owned()));
        props.push(("DEVPATH".to_owned(), dev.devpath().to_owned()));
        props.push(("SUBSYSTEM".to_owned(), "input".to_owned()));
        props.push(("DEVNAME".to_owned(), format!("input/{}", dev.sysname())));
        props.push(("SEQNUM".to_owned(), self.seqnum.get().to_string()));
        let refs: Vec<(&str, &str)> = props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let message = wire::encode_udev(&refs);
        // a monitor whose context is gone (suspended contexts create a new one when they resume) is dropped
        self.monitors
            .borrow_mut()
            .retain(|monitor| match monitor.send(&message) {
                Ok(_) => true,
                Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
            });
    }

    /// The monitor factory for the udev contexts of this tree.
    fn monitor_factory(self: &Rc<Env>) -> MonitorFactory {
        let env = Rc::downgrade(self);
        Rc::new(move |udev: &Udev| {
            let (tx, rx) = UnixDatagram::pair()?;
            tx.set_nonblocking(true)?;
            rx.set_nonblocking(true)?;
            if let Some(env) = env.upgrade() {
                env.monitors.borrow_mut().push(tx);
            }
            Ok(Monitor::from_fd(
                udev,
                OwnedFd::from(rx),
                MonitorSource::Udev,
            ))
        })
    }

    /// The simulated device behind a device node of the fixture tree.
    pub fn sim_device(&self, devnode: &str) -> Option<Rc<SimDevice>> {
        self.devices.borrow().get(devnode).map(|f| f.sim.clone())
    }

    /// The fixture device behind a device node (what `udev_device_new_from_devnum` finds for a real node).
    pub fn fixture_device(&self, devnode: &str) -> Option<Device> {
        self.devices
            .borrow()
            .get(devnode)
            .map(|f| f.udev_device.clone())
    }
}

/// `litest_env_new`: a fresh fixture tree, for tests that need devices without a context (`litest_create`,
/// `litest_create_uinput_device`, udev contexts).
pub fn litest_env_new() -> Rc<Env> {
    Env::new()
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The `open_restricted` and `close_restricted` of the harness.
struct EnvInterface {
    env: Rc<Env>,
    /// `None` for the plain interfaces of tests that open nodes themselves (no path bookkeeping).
    ctx: Option<Rc<LitestContext>>,
}

impl LibinputInterface for EnvInterface {
    fn open_restricted(&self, path: &str, _flags: i32) -> RawFd {
        let sim = self.env.devices.borrow().get(path).map(|f| f.sim.clone());
        let Some(sim) = sim else {
            // The brightness files of the mode LEDs of a pad (`<sysfs>/inputN::wacom-<group>.<mode>/brightness`), which
            // a test makes up in a directory of its own (`LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH`), are real files.
            if path.contains("::wacom-") {
                return match std::fs::File::open(path) {
                    Ok(file) => {
                        let fd: std::os::fd::OwnedFd = file.into();
                        let raw = fd.as_raw_fd();
                        self.env.fds.borrow_mut().insert(raw, fd);
                        raw
                    }
                    Err(e) => -e
                        .raw_os_error()
                        .unwrap_or(rustix::io::Errno::NOENT.raw_os_error()),
                };
            }
            return -rustix::io::Errno::NOENT.raw_os_error();
        };
        match sim.open() {
            Ok(fd) => {
                let raw = fd.as_raw_fd();
                self.env.fds.borrow_mut().insert(raw, fd);
                if let Some(ctx) = &self.ctx {
                    if path.contains("/input/event") {
                        // We specifically insert here so that the most-recently opened path is the first one in the
                        // list. This helps when we have multiple test devices with the same device path, the fd of
                        // the most recent device is the first one to get grabbed
                        ctx.paths.borrow_mut().insert(
                            0,
                            PathFd {
                                path: path.to_owned(),
                                fd: raw,
                                grabber: None,
                            },
                        );
                    }
                }
                raw
            }
            Err(e) => -e
                .raw_os_error()
                .unwrap_or(rustix::io::Errno::IO.raw_os_error()),
        }
    }

    fn close_restricted(&self, fd: RawFd) {
        if let Some(ctx) = &self.ctx {
            let removed: Vec<PathFd> = {
                let mut paths = ctx.paths.borrow_mut();
                let (gone, kept): (Vec<PathFd>, Vec<PathFd>) = std::mem::take(&mut *paths)
                    .into_iter()
                    .partition(|p| p.fd == fd);
                *paths = kept;
                gone
            };
            drop(removed);
        }
        self.env.fds.borrow_mut().remove(&fd);
    }
}

/// The interface of a test that opens the device nodes itself (`simple_interface` in test-udev.c): it opens the
/// simulated devices of the fixture tree and tracks nothing.
pub fn litest_interface(env: &Rc<Env>) -> Rc<dyn LibinputInterface> {
    Rc::new(EnvInterface {
        env: env.clone(),
        ctx: None,
    })
}

/// `struct libinput *` created by `litest_create_context`; dereferences to the context.
pub struct Ctx {
    pub li: Sp<Libinput>,
    pub env: Rc<Env>,
}

impl Deref for Ctx {
    type Target = Libinput;

    fn deref(&self) -> &Libinput {
        &self.li
    }
}

fn is_bug_message(msg: &str) -> bool {
    msg.contains("client bug: ") || msg.contains("libinput bug: ") || msg.contains("plugin bug: ")
}

/// `litest_log_handler`: bugs and touch jumps fail the test, everything else is printed on request.
fn litest_log_handler(_li: &Libinput, priority: LibinputLogPriority, msg: &str) {
    if litest_verbose() {
        eprint!("litest {priority:?} {msg}");
    }

    if is_bug_message(msg) {
        // The upstream harness tolerates a late timer in a slow environment and event lag.
        if msg.contains("scheduled expiry is in the past")
            || msg.contains("event processing lagging behind")
        {
            return;
        }
        panic!("libinput bug triggered, aborting: {msg}");
    }
    if msg.contains("Touch jump detected and discarded") {
        panic!("libinput touch jump triggered, aborting: {msg}");
    }
}

/// `litest_bug_log_handler`: every error message must be a bug statement.
fn litest_bug_log_handler(_li: &Libinput, priority: LibinputLogPriority, msg: &str) {
    if priority != LibinputLogPriority::Error
        || msg.contains("client bug: ")
        || msg.contains("libinput bug: ")
        || msg.contains("kernel bug: ")
        || msg.contains("plugin bug:")
    {
        return;
    }

    panic!("Expected bug statement in log msg ('{msg}'), aborting.");
}

/// `litest_disable_log_handler`
pub fn litest_disable_log_handler(li: &Libinput) {
    hypertk_libinput::libinput::libinput_log_set_handler(li, None);
}

/// `litest_restore_log_handler`
pub fn litest_restore_log_handler(li: &Libinput) {
    hypertk_libinput::libinput::libinput_log_set_handler(li, Some(Rc::new(litest_log_handler)));
    if litest_verbose() {
        hypertk_libinput::libinput::libinput_log_set_priority(li, LibinputLogPriority::Debug);
    }
}

/// `litest_set_log_handler_bug`
pub fn litest_set_log_handler_bug(li: &Libinput) {
    hypertk_libinput::libinput::libinput_log_set_handler(li, Some(Rc::new(litest_bug_log_handler)));
}

/// `litest_setup_quirks` and `litest_install_device_quirks`: writes the devices' quirk files and loads the quirks.
fn litest_setup_quirks(li: &Libinput, env: &Env) {
    let dir = env.root.join("quirks");
    std::fs::create_dir_all(&dir).expect("quirks directory");

    let data_dir =
        std::env::var("LIBINPUT_QUIRKS_DIR").unwrap_or_else(|_| SYSTEM_QUIRKS_DIR.to_owned());
    let init = |dir: &std::path::Path| {
        let handler: hypertk_libinput::quirks::QuirksLogHandler = Rc::new(|priority, msg| {
            if litest_verbose() || priority == LibinputLogPriority::Error {
                eprint!("litest quirks {priority:?} {msg}");
            }
        });
        // The DMI and device tree strings are the ones of the upstream test suite: the host's must not matter.
        quirks_init_subsystem_with(
            &data_dir,
            None,
            handler,
            QlogType::CustomLogPriorities,
            Some("dmi:".to_owned()),
            Some(String::new()),
            dir,
        )
    };

    let mut files = Vec::new();
    let mut count = 0;
    for def in super::devices::ALL {
        if let Some(quirk) = def.quirk_file {
            count += 1;
            files.push((
                dir.join(format!("99-{count:03}-{}.quirks", def.shortname)),
                quirk,
            ));
        }
    }
    for (path, content) in &files {
        std::fs::write(path, content).expect("quirk file");
    }

    // Upstream installs the device quirk files next to the system ones and a file the parser rejects fails the whole
    // quirks context, which fails the tests of every device that needs a quirk. The port fails right here instead of
    // running the tests without quirks.
    match init(&dir) {
        Some(q) => {
            li.quirks.set(Some(q));
            li.quirks_initialized.set(true);
        }
        None => panic!(
            "litest: failed to load the quirks from {data_dir} and {}",
            dir.display()
        ),
    }
}

fn litest_context_new(env: &Rc<Env>) -> Ctx {
    let state = Rc::new(LitestContext::default());
    let interface = Rc::new(EnvInterface {
        env: env.clone(),
        ctx: Some(state.clone()),
    });
    let user_data: UserData = Some(state);
    let li = libinput_path_create_context_with_udev(interface, user_data, env.udev.clone())
        .expect("libinput context");

    hypertk_libinput::libinput::libinput_log_set_handler(&li, Some(Rc::new(litest_log_handler)));
    if litest_verbose() {
        hypertk_libinput::libinput::libinput_log_set_priority(&li, LibinputLogPriority::Debug);
    }
    litest_apply_libwacom_dirs(&li);
    litest_setup_quirks(&li, env);

    Ctx {
        li,
        env: env.clone(),
    }
}

/// `litest_create_context`
pub fn litest_create_context() -> Ctx {
    let env = Env::new();
    litest_create_context_in(&env)
}

/// A context that sees the devices of `env` (two `litest_create_context` calls upstream see the same uinput devices
/// through the kernel).
pub fn litest_create_context_in(env: &Rc<Env>) -> Ctx {
    let ctx = litest_context_new(env);
    // litest_create_context() loads the plugins right away; the plugin directory of
    // litest_create_context_with_plugindir() is for the Lua plugins, which are not ported.
    libinput_plugin_system_load_plugins(&ctx.li, LIBINPUT_PLUGIN_SYSTEM_FLAG_NONE);
    ctx
}

/// A second context that sees the same simulated devices as `ctx`.
pub fn litest_create_context_sharing(ctx: &Ctx) -> Ctx {
    litest_create_context_in(&ctx.env)
}

/// A libinput context with the udev backend on the fixture tree of `env` (`libinput_udev_create_context(interface,
/// user_data, udev)` in test-udev.c). Hotplug messages for the devices that `litest_create` adds and removes reach it
/// through its monitor. The caller assigns the seat. `interface` is `litest_interface(env)` when `None`.
pub fn litest_create_udev_context(
    env: &Rc<Env>,
    interface: Option<Rc<dyn LibinputInterface>>,
    user_data: UserData,
) -> Sp<Libinput> {
    let interface = interface.unwrap_or_else(|| litest_interface(env));
    let li =
        libinput_udev_create_context(interface, user_data, &env.udev).expect("libinput context");
    let backend = li.interface_backend.get().expect("udev backend");
    backend
        .as_any()
        .downcast_ref::<UdevInput>()
        .expect("udev backend")
        .monitor_factory
        .set(Some(env.monitor_factory()));
    litest_setup_quirks(&li, env);
    li
}

/// The harness state of a context created by `litest_create_context`.
pub fn litest_context_state(li: &Libinput) -> Option<Rc<LitestContext>> {
    li.user_data
        .get()
        .and_then(|data| data.downcast::<LitestContext>().ok())
}

/// `litest_context_set_user_data`: the pointer a test hangs off the context.
pub fn litest_context_set_user_data(li: &Libinput, data: Option<Rc<dyn Any>>) {
    let state = litest_context_state(li).expect("not a litest context");
    *state.private.borrow_mut() = data;
}

/// `litest_context_get_user_data`
pub fn litest_context_get_user_data(li: &Libinput) -> Option<Rc<dyn Any>> {
    let state = litest_context_state(li).expect("not a litest context");
    state.private.borrow().clone()
}

/// A libinput context with the path backend on the fixture tree of `env` that the test sets up itself
/// (`libinput_path_create_context(interface, user_data)` in test-path.c): no litest log handler, no plugin load. The
/// quirks are those of the harness. `interface` is `litest_interface(env)` when `None`; a test that counts the opens
/// wraps that one. Devices are added with `litest_path_add_devnode_in`.
pub fn litest_create_path_context(
    env: &Rc<Env>,
    interface: Option<Rc<dyn LibinputInterface>>,
    user_data: UserData,
) -> Sp<Libinput> {
    let interface = interface.unwrap_or_else(|| litest_interface(env));
    let li = libinput_path_create_context_with_udev(interface, user_data, env.udev.clone())
        .expect("libinput context");
    litest_apply_libwacom_dirs(&li);
    litest_setup_quirks(&li, env);
    li
}

/// `libinput_path_add_device(li, libevdev_uinput_get_devnode(dev->uinput))`: adds the simulated device to `ctx`.
pub fn litest_path_add_device(ctx: &Ctx, dev: &LitestDevice) -> Sp<EvdevDevice> {
    litest_path_add_udev_device(ctx, &dev.udev_device)
}

/// `libinput_path_add_device(li, path)` for a device node of the fixture tree. A node the fixture does not know is
/// handed to libinput as it is, which refuses it as it does a node that does not exist.
/// PORT: the fixture nodes are no device files, so libinput cannot look them up through `stat`; the fixture does it.
pub fn litest_path_add_devnode(ctx: &Ctx, devnode: &str) -> Sp<EvdevDevice> {
    litest_path_add_devnode_in(&ctx.env, &ctx.li, devnode)
}

/// `litest_path_add_devnode` for a context made by `litest_create_path_context`.
pub fn litest_path_add_devnode_in(env: &Env, li: &Libinput, devnode: &str) -> Sp<EvdevDevice> {
    match env.fixture_device(devnode) {
        Some(device) => litest_path_add_udev_device(li, &device),
        None => hypertk_libinput::path_seat::libinput_path_add_device(li, devnode),
    }
}

/// `libinput_path_add_device` for a fixture device of a context made by `litest_create_path_context`.
pub fn litest_path_add_udev_device(li: &Libinput, device: &Device) -> Sp<EvdevDevice> {
    let backend = path_input(li);
    let input = backend
        .as_any()
        .downcast_ref::<PathInput>()
        .expect("path backend");
    libinput_path_add_udev_device(li, input, device)
}

/// `litest_destroy_context`
pub fn litest_destroy_context(ctx: Ctx) {
    libinput_dispatch(&ctx);
    let Ctx { li, env: _env } = ctx;
    let state = litest_context_state(&li);
    let weak = li.downgrade();
    drop(li);
    // The context is gone once the last reference is, which closes the devices it still has. A device of the harness
    // keeps its context alive until the device is destroyed.
    if weak.expired() && !std::thread::panicking() {
        if let Some(state) = state {
            assert!(
                state.paths.borrow().is_empty(),
                "Device paths should be removed by now"
            );
        }
    }
}

/// `litest_dispatch`: returns what `libinput_dispatch` returns (tests assert it is not negative where it matters).
pub fn litest_dispatch(li: &Libinput) -> i32 {
    libinput_dispatch(li)
}

/// `litest_timeout`: dispatch, sleep for `millis`, dispatch.
pub fn litest_timeout(li: &Libinput, millis: u64) {
    litest_dispatch(li);
    msleep(millis);
    litest_dispatch(li);
}

pub fn litest_timeout_tap(li: &Libinput) {
    litest_timeout(li, 300)
}
pub fn litest_timeout_tapndrag(li: &Libinput) {
    litest_timeout(li, 520)
}
pub fn litest_timeout_debounce(li: &Libinput) {
    litest_timeout(li, 30)
}
pub fn litest_timeout_softbuttons(li: &Libinput) {
    litest_timeout(li, 300)
}
pub fn litest_timeout_buttonscroll(li: &Libinput) {
    litest_timeout(li, 300)
}
pub fn litest_timeout_wheel_scroll(li: &Libinput) {
    litest_timeout(li, 600)
}
pub fn litest_timeout_edgescroll(li: &Libinput) {
    litest_timeout(li, 300)
}
pub fn litest_timeout_finger_switch(li: &Libinput) {
    litest_timeout(li, 140)
}
pub fn litest_timeout_middlebutton(li: &Libinput) {
    litest_timeout(li, 70)
}
pub fn litest_timeout_dwt_short(li: &Libinput) {
    litest_timeout(li, 220)
}
pub fn litest_timeout_dwt_long(li: &Libinput) {
    litest_timeout(li, 520)
}
pub fn litest_timeout_gesture(li: &Libinput) {
    litest_timeout(li, 120)
}
pub fn litest_timeout_gesture_scroll(li: &Libinput) {
    litest_timeout(li, 180)
}
pub fn litest_timeout_gesture_hold(li: &Libinput) {
    litest_timeout(li, 300)
}
pub fn litest_timeout_gesture_quick_hold(li: &Libinput) {
    litest_timeout(li, 60)
}
pub fn litest_timeout_trackpoint(li: &Libinput) {
    litest_timeout(li, 320)
}
pub fn litest_timeout_tablet_proxout(li: &Libinput) {
    litest_timeout(li, 170)
}
pub fn litest_timeout_touch_arbitration(li: &Libinput) {
    litest_timeout(li, 100)
}
pub fn litest_timeout_hysteresis(li: &Libinput) {
    litest_timeout(li, 90)
}
pub fn litest_timeout_3fg_drag_or_swipe(li: &Libinput) {
    litest_timeout(li, 90)
}
pub fn litest_timeout_3fg_drag(li: &Libinput) {
    litest_timeout(li, 800)
}
pub fn litest_timeout_eraser_button(li: &Libinput) {
    litest_timeout(li, 50)
}

/// The two touches of a semi-mt device (`struct litest_semi_mt`).
#[derive(Clone, Copy, Default)]
pub struct SemiMt {
    pub is_semi_mt: bool,
    pub tracking_id: i32,
    /// The actual touches requested by the test for the two slots in the 0..100 range used by litest
    pub touches: [(f64, f64); 2],
}

thread_local! {
    /// The `static int tracking_id` of `litest_auto_assign_value`.
    static TRACKING_ID: Cell<i32> = const { Cell::new(0) };
    /// The `static int tracking_id` of `auto_assign_tablet_value`.
    static TABLET_TRACKING_ID: Cell<i32> = const { Cell::new(0) };
}

fn next_tracking_id() -> i32 {
    TRACKING_ID.with(|t| {
        t.set(t.get() + 1);
        t.get()
    })
}

fn next_tablet_tracking_id() -> i32 {
    TABLET_TRACKING_ID.with(|t| {
        t.set(t.get() + 1);
        t.get()
    })
}

/// `struct litest_device`
pub struct LitestDevice {
    pub which: DeviceType,
    pub def: &'static DeviceDef,
    pub sim: Rc<SimDevice>,
    /// `d->evdev`: the description of the device; used for capabilities and axis ranges.
    pub desc: RefCell<Evdev>,
    pub env: Rc<Env>,
    pub libinput: Sp<Libinput>,
    /// `d->libinput_device`: replaceable, as upstream tests swap it (`dev->libinput_device = device`); read it with
    /// `libinput_device()` and replace it with `replace_libinput_device`.
    libinput_device_slot: RefCell<Sp<EvdevDevice>>,
    pub quirks: Option<Rc<Quirks>>,
    /// The context this device created for itself (`owns_context`).
    pub owned_ctx: RefCell<Option<Ctx>>,
    frame: RefCell<Vec<(u16, u16, i32)>>,
    pub ntouches_down: Cell<i32>,
    skip_ev_syn: Cell<i32>,
    pub semi_mt: RefCell<SemiMt>,
    /// `void *private`: device-specific data.
    pub private: RefCell<Option<Box<dyn Any>>>,
    min: Cell<[i32; 2]>,
    max: Cell<[i32; 2]>,
    tool_type: Cell<u16>,
    devnode: String,
    /// The fixture device, for adding the same device to another context (`libinput_path_add_device(devnode)`).
    pub udev_device: Device,
}

fn merge_events(def: &DeviceDef, over: &[(u16, u16)]) -> Vec<(u16, u16)> {
    let mut events = match def.events_fn {
        Some(f) => f(),
        None => def.events.to_vec(),
    };
    events.extend_from_slice(over);
    events
}

/// `EVDEV_ABS_xx=min:max:res:fuzz:flat` as udev's keyboard builtin applies it.
fn apply_evdev_abs_property(desc: &mut Evdev, key: &str, value: &str) {
    let Some(code) = key
        .strip_prefix("EVDEV_ABS_")
        .and_then(|c| u16::from_str_radix(c, 16).ok())
    else {
        return;
    };
    let Some(mut info) = desc.get_abs_info(code).copied() else {
        return;
    };
    for (i, field) in value.split(':').enumerate() {
        let Ok(v) = field.trim().parse::<i32>() else {
            continue;
        };
        match i {
            0 => info.minimum = v,
            1 => info.maximum = v,
            2 => info.resolution = v,
            3 => info.fuzz = v,
            4 => info.flat = v,
            _ => {}
        }
    }
    desc.set_abs_info(code, &info);
}

fn bitmap_for(desc: &Evdev, type_: u16, max: u16) -> String {
    let bits: Vec<usize> = (0..=max)
        .filter(|&c| desc.has_event_code(type_, c))
        .map(usize::from)
        .collect();
    Bitmap::from_bits(&bits).to_sysfs()
}

/// The sysfs half of the device fixture: what the kernel exposes. Returns the `eventN` directory.
fn write_sysfs(env: &Env, desc: &Evdev) -> (u32, PathBuf) {
    let n = env.counter.get();
    env.counter.set(n + 1);
    let sys = env.udev.sys_root().to_path_buf();
    let input_path = sys.join(format!("devices/virtual/input/input{n}"));
    let event_path = input_path.join(format!("event{n}"));
    std::fs::create_dir_all(&event_path).expect("sysfs device");
    let class_input = sys.join("class/input");
    std::fs::create_dir_all(&class_input).expect("sysfs class");
    // /sys/class/input/{inputN,eventN}: what enumeration walks
    let _ = std::os::unix::fs::symlink(
        format!("../../devices/virtual/input/input{n}"),
        class_input.join(format!("input{n}")),
    );
    let _ = std::os::unix::fs::symlink(
        format!("../../devices/virtual/input/input{n}/event{n}"),
        class_input.join(format!("event{n}")),
    );

    let product = format!(
        "{:x}/{:x}/{:x}/{:x}",
        desc.get_id_bustype(),
        desc.get_id_vendor(),
        desc.get_id_product(),
        desc.get_id_version()
    );
    std::fs::write(
        input_path.join("uevent"),
        if litest_udev_name_omitted() {
            // a parent that has no `NAME`, which no real kernel does
            format!("PRODUCT={product}\nPHYS=\"\"\nUNIQ=\"\"\n")
        } else {
            format!(
                "PRODUCT={product}\nNAME=\"{}\"\nPHYS=\"\"\nUNIQ=\"\"\n",
                desc.get_name()
            )
        },
    )
    .unwrap();
    std::fs::write(input_path.join("name"), format!("{}\n", desc.get_name())).unwrap();
    let caps = input_path.join("capabilities");
    std::fs::create_dir_all(&caps).unwrap();
    let ev_bits: Vec<usize> = (0..=hypertk_evdev::EV_MAX)
        .filter(|&t| desc.has_event_type(t))
        .map(usize::from)
        .collect();
    std::fs::write(
        caps.join("ev"),
        format!("{}\n", Bitmap::from_bits(&ev_bits).to_sysfs()),
    )
    .unwrap();
    std::fs::write(
        caps.join("key"),
        format!("{}\n", bitmap_for(desc, EV_KEY, hypertk_evdev::KEY_MAX)),
    )
    .unwrap();
    std::fs::write(
        caps.join("rel"),
        format!("{}\n", bitmap_for(desc, EV_REL, hypertk_evdev::REL_MAX)),
    )
    .unwrap();
    std::fs::write(
        caps.join("abs"),
        format!("{}\n", bitmap_for(desc, EV_ABS, hypertk_evdev::ABS_MAX)),
    )
    .unwrap();
    std::fs::write(
        caps.join("sw"),
        format!("{}\n", bitmap_for(desc, EV_SW, hypertk_evdev::SW_MAX)),
    )
    .unwrap();
    let props: Vec<usize> = (0..=hypertk_evdev::INPUT_PROP_MAX)
        .filter(|&p| desc.has_property(p))
        .map(usize::from)
        .collect();
    std::fs::write(
        input_path.join("properties"),
        format!("{}\n", Bitmap::from_bits(&props).to_sysfs()),
    )
    .unwrap();
    for p in [&input_path, &event_path] {
        let _ = std::os::unix::fs::symlink(&class_input, p.join("subsystem"));
    }
    (n, event_path)
}

/// libinput's `90-libinput-fuzz-override.rules` for touchpads and touchscreens: `libinput-fuzz-extract` stores the
/// fuzz of the position axes (the `EVDEV_ABS_xx` value when the device has one, else the kernel's) as
/// `LIBINPUT_FUZZ_xx` and `libinput-fuzz-to-zero` then zeroes the kernel's fuzz. Returns the properties to set.
fn fuzz_override(
    desc: &mut Evdev,
    udev_properties: &[(&str, &str)],
    event_path: &std::path::Path,
) -> Vec<(String, String)> {
    use hypertk_evdev::{ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_X, ABS_Y};

    let classes = hypertk_uevent::input_class::properties_for(event_path);
    let is_class = |name: &str| {
        classes.iter().any(|(k, _)| *k == name)
            || udev_properties.iter().any(|(k, v)| *k == name && *v == "1")
    };
    if !desc.has_event_type(EV_ABS)
        || !(is_class("ID_INPUT_TOUCHPAD") || is_class("ID_INPUT_TOUCHSCREEN"))
    {
        return Vec::new();
    }

    let mut props = Vec::new();
    for code in [ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y] {
        let key = format!("EVDEV_ABS_{code:02X}");
        let from_property = udev_properties
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v);
        let fuzz = match from_property {
            // parse_evdev_abs_prop: min:max:res:fuzz:flat, empty fields are not set
            Some(v) => v
                .split(':')
                .nth(3)
                .and_then(|f| f.trim().parse::<i32>().ok()),
            None => Some(desc.get_abs_fuzz(code)),
        };
        if let Some(fuzz) = fuzz.filter(|&f| f != 0) {
            props.push((format!("LIBINPUT_FUZZ_{code:02x}"), fuzz.to_string()));
        }
        if desc.has_event_code(EV_ABS, code) {
            desc.set_abs_fuzz(code, 0);
        }
    }
    props
}

/// The udev half of the device fixture: the `eventN` node with the properties udev would have set.
fn write_event_uevent(
    env: &Env,
    n: u32,
    event_path: &std::path::Path,
    udev_properties: &[(&str, &str)],
    extra: &[(String, String)],
) -> Device {
    let mut uevent = format!("MAJOR=13\nMINOR={}\nDEVNAME=input/event{n}\n", 64 + n);
    for (k, v) in udev_properties {
        uevent.push_str(&format!("{k}={v}\n"));
    }
    for (k, v) in extra {
        uevent.push_str(&format!("{k}={v}\n"));
    }
    for (k, v) in litest_extra_udev_properties() {
        uevent.push_str(&format!("{k}={v}\n"));
    }
    // litest_install_model_quirks: `KERNELS=="*input*", ATTRS{name}=="litest *", ENV{LIBINPUT_TEST_DEVICE}="1"`
    let name = event_path
        .parent()
        .and_then(|p| std::fs::read_to_string(p.join("name")).ok())
        .unwrap_or_default();
    if name.starts_with("litest ") {
        uevent.push_str("LIBINPUT_TEST_DEVICE=1\n");
    }
    std::fs::write(event_path.join("uevent"), uevent).unwrap();
    Device::new_from_syspath(&env.udev, event_path).expect("fixture device")
}

/// `litest_create_uinput`: the description of a device from its name, id, axes and events. Returns whether the
/// device has `INPUT_PROP_SEMI_MT`.
fn describe_device(
    name: &str,
    id: Option<InputId>,
    abs: &[AbsDef],
    events: &[(u16, u16)],
) -> (Evdev, bool) {
    let mut desc = Evdev::new();
    desc.set_name(&format!("litest {name}"));
    if let Some(id) = id {
        desc.set_id_bustype(i32::from(id.bustype));
        desc.set_id_vendor(i32::from(id.vendor));
        desc.set_id_product(i32::from(id.product));
        desc.set_id_version(i32::from(id.version));
    }

    for a in abs {
        // abs_info->value is used for the code and may be outside of [min, max]
        let info = InputAbsinfo {
            value: a.minimum,
            minimum: a.minimum,
            maximum: a.maximum,
            fuzz: a.fuzz,
            flat: a.flat,
            resolution: a.resolution,
        };
        desc.enable_event_code(EV_ABS, a.code, Some(CodeData::Abs(info)))
            .expect("enable abs");
    }

    let default_abs = InputAbsinfo {
        value: 0,
        minimum: 0,
        maximum: 100,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    };
    // See kernel commit 206f533a0a7c ("Input: uinput - reject requests with unreasonable number of slots")
    let default_abs_mt_slot = InputAbsinfo {
        value: 0,
        minimum: 0,
        maximum: 64,
        fuzz: 0,
        flat: 0,
        resolution: 100,
    };
    let mut semi_mt = false;
    for &(type_, code) in events {
        if type_ == INPUT_PROP_MAX {
            desc.enable_property(code).expect("enable property");
            if code == INPUT_PROP_SEMI_MT {
                semi_mt = true;
            }
        } else if type_ == EV_ABS {
            let abs = if code == hypertk_evdev::ABS_MT_SLOT {
                default_abs_mt_slot
            } else {
                default_abs
            };
            desc.enable_event_code(type_, code, Some(CodeData::Abs(abs)))
                .expect("enable abs event");
        } else {
            desc.enable_event_code(type_, code, None)
                .expect("enable event");
        }
    }
    (desc, semi_mt)
}

/// What the kernel and udev make of a new device: the sysfs entries, the udev properties and the simulated device.
/// Returns the fixture entry and its device node.
fn create_fixture(
    env: &Rc<Env>,
    desc: &mut Evdev,
    udev_properties: &[(&str, &str)],
) -> (Fixture, String) {
    for (k, v) in udev_properties {
        apply_evdev_abs_property(desc, k, v);
    }
    // input_register_device() clears KEY_RESERVED; upstream's d->evdev is read back from the uinput node.
    if desc.has_event_code(EV_KEY, KEY_RESERVED) {
        desc.disable_event_code(EV_KEY, KEY_RESERVED)
            .expect("disable KEY_RESERVED");
    }

    let (n, event_path) = write_sysfs(env, desc);
    let extra = fuzz_override(desc, udev_properties, &event_path);
    let sim = Rc::new(SimDevice::create_from_device(desc));
    let udev_device = write_event_uevent(env, n, &event_path, udev_properties, &extra);
    let devnode = udev_device.devnode().expect("devnode").to_owned();
    let fixture = Fixture { sim, udev_device };
    env.devices
        .borrow_mut()
        .insert(devnode.clone(), fixture.clone());
    env.broadcast("add", &fixture.udev_device);
    (fixture, devnode)
}

/// The kernel removing a device: the udev context hears about it, the sysfs entries and the node are gone.
fn remove_fixture(env: &Env, udev_device: &Device, devnode: &str) {
    env.broadcast("remove", udev_device);
    env.devices.borrow_mut().remove(devnode);

    let event_path = PathBuf::from(udev_device.syspath());
    if let Some(input_path) = event_path.parent() {
        let class_input = env.udev.sys_root().join("class/input");
        let _ = std::fs::remove_file(class_input.join(udev_device.sysname()));
        if let Some(name) = input_path.file_name() {
            let _ = std::fs::remove_file(class_input.join(name));
        }
        let _ = std::fs::remove_dir_all(input_path);
    }
}

fn path_input(
    li: &Libinput,
) -> Rc<dyn hypertk_libinput::libinput_private::LibinputInterfaceBackend> {
    li.interface_backend.get().expect("path backend")
}

impl LitestDevice {
    /// `d->libinput_device`
    pub fn libinput_device(&self) -> Sp<EvdevDevice> {
        self.libinput_device_slot.borrow().clone()
    }

    /// `d->libinput_device = device`: returns the device that was replaced.
    pub fn replace_libinput_device(&self, device: Sp<EvdevDevice>) -> Sp<EvdevDevice> {
        self.libinput_device_slot.replace(device)
    }

    fn build(
        env: &Rc<Env>,
        li: &Sp<Libinput>,
        which: DeviceType,
        name_override: Option<&str>,
        id_override: Option<InputId>,
        abs_override: &[AbsDef],
        events_override: &[(u16, u16)],
        attach: bool,
    ) -> LitestDevice {
        let def = find(which);
        let name = name_override.unwrap_or(def.name);
        let id = id_override.unwrap_or(def.id);

        // device has custom create method
        if def.create.is_some() {
            assert!(
                abs_override.is_empty() && events_override.is_empty(),
                "Custom create cannot be overridden"
            );
        }

        let abs: Vec<AbsDef> = def.absinfo.iter().chain(abs_override).copied().collect();
        let events = merge_events(def, events_override);
        let (mut desc, is_semi_mt) = describe_device(name, Some(id), &abs, &events);
        let semi_mt = SemiMt {
            is_semi_mt,
            ..SemiMt::default()
        };

        let (fixture, devnode) = create_fixture(env, &mut desc, def.udev_properties);
        let Fixture { sim, udev_device } = fixture;

        let (libinput_device, quirks) = if attach {
            let backend = path_input(li);
            let input = backend
                .as_any()
                .downcast_ref::<PathInput>()
                .expect("path backend");
            let libinput_device = libinput_path_add_udev_device(li, input, &udev_device);
            assert!(
                libinput_device.valid(),
                "libinput refused the device {name}"
            );
            let quirks = libinput_device_get_quirks(&libinput_device);
            (libinput_device, quirks)
        } else {
            (Sp::null(), None)
        };

        let d = LitestDevice {
            which,
            def,
            sim,
            desc: RefCell::new(desc),
            env: env.clone(),
            libinput: li.clone(),
            libinput_device_slot: RefCell::new(libinput_device),
            quirks,
            owned_ctx: RefCell::new(None),
            frame: RefCell::new(Vec::new()),
            ntouches_down: Cell::new(0),
            skip_ev_syn: Cell::new(0),
            semi_mt: RefCell::new(semi_mt),
            private: RefCell::new(None),
            min: Cell::new([0, 0]),
            max: Cell::new([0, 0]),
            tool_type: Cell::new(hypertk_evdev::BTN_TOOL_PEN),
            devnode,
            udev_device,
        };

        if let Some(create) = def.create {
            assert!(
                create(&d),
                "custom create must let litest create the device"
            );
        }

        if def.interface.is_some() {
            let desc = d.desc.borrow();
            let mut min = [0; 2];
            let mut max = [0; 2];
            for (axis, (plain, mt)) in [
                (hypertk_evdev::ABS_X, hypertk_evdev::ABS_MT_POSITION_X),
                (hypertk_evdev::ABS_Y, hypertk_evdev::ABS_MT_POSITION_Y),
            ]
            .into_iter()
            .enumerate()
            {
                let code = if desc.has_event_code(EV_ABS, plain) {
                    plain
                } else {
                    mt
                };
                if desc.has_event_code(EV_ABS, code) {
                    min[axis] = desc.get_abs_minimum(code);
                    max[axis] = desc.get_abs_maximum(code);
                }
            }
            d.min.set(min);
            d.max.set(max);
        }
        d
    }

    // ------------------------------------------------------------------ events

    /// `litest_event_unchecked`
    pub fn event_unchecked(&self, type_: u16, code: u16, value: i32) {
        self.sim.write_event(type_, code, value);
    }

    /// `litest_event`: collects the events of a frame and sends them at `SYN_REPORT`.
    pub fn event(&self, type_: u16, code: u16, value: i32) {
        if !self.desc.borrow().has_event_code(type_, code) {
            return;
        }

        if type_ == EV_SYN && code == SYN_REPORT {
            if self.skip_ev_syn.get() != 0 {
                return;
            }
            let frame = std::mem::take(&mut *self.frame.borrow_mut());
            for (t, c, v) in frame {
                self.sim.write_event(t, c, v);
            }
            self.sim.write_event(EV_SYN, SYN_REPORT, value);
        } else {
            let mut frame = self.frame.borrow_mut();
            let pos = if type_ == EV_SYN || (type_ == EV_ABS && code >= hypertk_evdev::ABS_MT_SLOT)
            {
                frame.len()
            } else {
                frame
                    .iter()
                    .position(|&(t, c, _)| t == type_ && c == code)
                    .unwrap_or(frame.len())
            };
            assert!(pos < 64, "litest event frame overflow");
            if pos >= frame.len() {
                frame.push((type_, code, value));
            } else {
                frame[pos] = (type_, code, value);
            }
        }
    }

    /// `litest_push_event_frame`
    pub fn push_event_frame(&self) {
        assert!(self.skip_ev_syn.get() >= 0);
        self.skip_ev_syn.set(self.skip_ev_syn.get() + 1);
    }

    /// `litest_pop_event_frame`
    pub fn pop_event_frame(&self) {
        assert!(self.skip_ev_syn.get() > 0);
        self.skip_ev_syn.set(self.skip_ev_syn.get() - 1);
        if self.skip_ev_syn.get() == 0 {
            self.event(EV_SYN, SYN_REPORT, 0);
        }
    }

    /// `litest_with_event_frame`
    pub fn with_event_frame<R>(&self, f: impl FnOnce() -> R) -> R {
        self.push_event_frame();
        let r = f();
        self.pop_event_frame();
        r
    }

    /// `litest_filter_event`
    pub fn filter_event(&self, type_: u16, code: u16) {
        let _ = self.desc.borrow_mut().disable_event_code(type_, code);
    }

    /// `litest_unfilter_event`
    pub fn unfilter_event(&self, type_: u16, code: u16) {
        // would need an non-NULL argument for re-enabling, so simply abort until we need to be more sophisticated
        assert_ne!(type_, EV_ABS);
        let _ = self.desc.borrow_mut().enable_event_code(type_, code, None);
    }

    /// `litest_scale`: `val` is a percentage of the axis range.
    pub fn scale(&self, axis: u16, val: f64) -> i32 {
        assert!(val >= 0.0, "value {val} below 0");
        // major/minor must be able to beyond 100% for large fingers
        if axis != hypertk_evdev::ABS_MT_TOUCH_MAJOR && axis != hypertk_evdev::ABS_MT_TOUCH_MINOR {
            assert!(val <= 100.0, "value {val} above 100");
        }

        if axis <= hypertk_evdev::ABS_Y {
            let (min, max) = (
                self.min.get()[usize::from(axis)],
                self.max.get()[usize::from(axis)],
            );
            assert!((0..=100).contains(&(val as i32)));
            ((f64::from(max - min)) * val / 100.0 + f64::from(min)) as i32
        } else {
            let desc = self.desc.borrow();
            let abs = desc
                .get_abs_info(axis)
                .unwrap_or_else(|| panic!("no abs info for axis {axis}"));
            ((f64::from(abs.maximum - abs.minimum)) * val / 100.0 + f64::from(abs.minimum)) as i32
        }
    }

    /// `litest_auto_assign_value`: the value for an event of a touch template. A template value other than
    /// `AUTO`, and a value of a type other than `EV_ABS`, are returned as they are.
    pub fn auto_assign_value(
        &self,
        ev: &EventTemplate,
        slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
    ) -> i32 {
        use hypertk_evdev::*;
        if ev.value != AUTO || ev.type_ != EV_ABS {
            return ev.value;
        }
        match ev.code {
            ABS_X | ABS_MT_POSITION_X => self.scale(ABS_X, x),
            ABS_Y | ABS_MT_POSITION_Y => self.scale(ABS_Y, y),
            ABS_MT_TRACKING_ID => next_tracking_id(),
            ABS_MT_SLOT => slot as i32,
            ABS_MT_DISTANCE => i32::from(!touching),
            ABS_MT_TOOL_TYPE => self
                .axis_replacement_value(axes, ev.code)
                .unwrap_or(MT_TOOL_FINGER),
            code => match self.axis_replacement_value(axes, code) {
                Some(v) => v,
                None => self.axis_default(code, ev.value),
            },
        }
    }

    /// The `get_axis_default` of the device's interface; `value` is what the caller keeps when the device has none.
    fn axis_default(&self, code: u16, value: i32) -> i32 {
        let Some(f) = self.def.interface.and_then(|i| i.get_axis_default) else {
            return value;
        };
        match f(code) {
            Some(v) => v,
            None => {
                panic!(
                    "Failed to get default axis value for {} ({code})",
                    hypertk_evdev::event_code_get_name(EV_ABS, code).unwrap_or("?")
                )
            }
        }
    }

    fn axis_replacement_value(&self, axes: Option<&[AxisReplacement]>, evcode: u16) -> Option<i32> {
        use hypertk_evdev::*;
        let axis = axes?.iter().find(|a| a.evcode == evcode)?;
        Some(match evcode {
            ABS_MISC | ABS_MT_SLOT | ABS_MT_TRACKING_ID | ABS_MT_TOOL_TYPE => axis.value as i32,
            _ => self.scale(evcode, axis.value),
        })
    }

    fn interface(&self) -> &'static Interface {
        self.def.interface.expect("device has no interface")
    }

    // ------------------------------------------------------------------ touch

    fn send_btntool(&self, hover: bool) {
        use hypertk_evdev::*;
        let n = self.ntouches_down.get();
        self.event(EV_KEY, BTN_TOUCH, i32::from(n != 0 && !hover));
        self.event(EV_KEY, BTN_TOOL_FINGER, i32::from(n == 1));
        self.event(EV_KEY, BTN_TOOL_DOUBLETAP, i32::from(n == 2));
        self.event(EV_KEY, BTN_TOOL_TRIPLETAP, i32::from(n == 3));
        self.event(EV_KEY, BTN_TOOL_QUADTAP, i32::from(n == 4));
        self.event(EV_KEY, BTN_TOOL_QUINTTAP, i32::from(n == 5));
    }

    fn send_templates(
        &self,
        templates: &[EventTemplate],
        slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
        filter_abs_xy: bool,
    ) {
        for ev in templates {
            let value = self.auto_assign_value(ev, slot, x, y, axes, touching);
            if value == AUTO {
                continue;
            }
            if filter_abs_xy
                && ev.type_ == EV_ABS
                && (ev.code == hypertk_evdev::ABS_X || ev.code == hypertk_evdev::ABS_Y)
            {
                continue;
            }
            self.event(ev.type_, ev.code, value);
        }
    }

    fn slot_start_raw(
        &self,
        slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
        filter_abs_xy: bool,
    ) {
        assert!(self.ntouches_down.get() >= 0);
        self.ntouches_down.set(self.ntouches_down.get() + 1);

        self.send_btntool(!touching);

        // If the test device overrides touch_down and says it didn't handle the event, let's continue normally
        let iface = self.interface();
        if let Some(touch_down) = iface.touch_down {
            if touch_down(self, slot, x, y) {
                return;
            }
        }
        self.send_templates(
            iface.touch_down_events,
            slot,
            x,
            y,
            axes,
            touching,
            filter_abs_xy,
        );
    }

    fn slot_move_raw(
        &self,
        slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
        filter_abs_xy: bool,
    ) {
        let iface = self.interface();
        if let Some(touch_move) = iface.touch_move {
            if touch_move(self, slot, x, y) {
                return;
            }
        }
        self.send_templates(
            iface.touch_move_events,
            slot,
            x,
            y,
            axes,
            touching,
            filter_abs_xy,
        );
    }

    fn touch_up_raw(&self, slot: u32) {
        use hypertk_evdev::*;
        const UP: &[EventTemplate] = &[
            EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
            EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, -1),
            EventTemplate::new(EV_ABS, ABS_MT_PRESSURE, 0),
            EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MAJOR, 0),
            EventTemplate::new(EV_ABS, ABS_MT_TOUCH_MINOR, 0),
            EventTemplate::new(EV_SYN, SYN_REPORT, 0),
        ];

        assert!(self.ntouches_down.get() > 0);
        self.ntouches_down.set(self.ntouches_down.get() - 1);

        self.send_btntool(false);

        let iface = self.interface();
        let events = if let Some(touch_up) = iface.touch_up {
            if touch_up(self, slot) {
                return;
            }
            iface.touch_up_events.unwrap_or(UP)
        } else {
            iface.touch_up_events.unwrap_or(UP)
        };
        for ev in events {
            let value = self.auto_assign_value(ev, slot, 0.0, 0.0, None, false);
            self.event(ev.type_, ev.code, value);
        }
    }

    fn litest_slot_start(
        &self,
        mut slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
    ) {
        let mut filter_abs_xy = false;

        if !self.semi_mt.borrow().is_semi_mt {
            self.slot_start_raw(slot, x, y, axes, touching, filter_abs_xy);
            return;
        }

        if self.ntouches_down.get() >= 2 || slot > 1 {
            return;
        }

        slot = self.ntouches_down.get() as u32;

        let (l, t, r, b);
        if self.ntouches_down.get() == 0 {
            l = x;
            t = y;
            r = 0.0;
            b = 0.0;
        } else {
            let other = ((slot + 1) % 2) as usize;
            let o = self.semi_mt.borrow().touches[other];
            l = x.min(o.0);
            t = y.min(o.1);
            r = x.max(o.0);
            b = y.max(o.1);
        }

        self.with_event_frame(|| {
            if self.ntouches_down.get() == 0 {
                self.slot_start_raw(0, l, t, axes, touching, filter_abs_xy);
            } else {
                self.slot_move_raw(0, l, t, axes, touching, filter_abs_xy);
            }

            if slot == 1 {
                filter_abs_xy = true;
                self.slot_start_raw(1, r, b, axes, touching, filter_abs_xy);
            }
        });

        self.semi_mt.borrow_mut().touches[slot as usize] = (x, y);
    }

    fn litest_slot_move(
        &self,
        slot: u32,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
        touching: bool,
    ) {
        let mut filter_abs_xy = false;

        if !self.semi_mt.borrow().is_semi_mt {
            self.slot_move_raw(slot, x, y, axes, touching, filter_abs_xy);
            return;
        }

        if self.ntouches_down.get() > 2 || slot > 1 {
            return;
        }

        let (l, t, r, b);
        if self.ntouches_down.get() == 1 {
            l = x;
            t = y;
            r = 0.0;
            b = 0.0;
        } else {
            let other = ((slot + 1) % 2) as usize;
            let o = self.semi_mt.borrow().touches[other];
            l = x.min(o.0);
            t = y.min(o.1);
            r = x.max(o.0);
            b = y.max(o.1);
        }

        self.with_event_frame(|| {
            self.slot_move_raw(0, l, t, axes, touching, filter_abs_xy);

            if self.ntouches_down.get() == 2 {
                filter_abs_xy = true;
                self.slot_move_raw(1, r, b, axes, touching, filter_abs_xy);
            }
        });

        self.semi_mt.borrow_mut().touches[slot as usize] = (x, y);
    }

    /// `litest_touch_sequence`
    pub fn touch_sequence(
        &self,
        slot: u32,
        x_from: f64,
        y_from: f64,
        x_to: f64,
        y_to: f64,
        steps: i32,
    ) {
        self.touch_down(slot, x_from, y_from);
        self.touch_move_to(slot, x_from, y_from, x_to, y_to, steps);
        self.touch_up(slot);
    }

    /// `litest_touch_down`
    pub fn touch_down(&self, slot: u32, x: f64, y: f64) {
        self.litest_slot_start(slot, x, y, None, true);
    }

    /// `litest_touch_down_extended`
    pub fn touch_down_extended(&self, slot: u32, x: f64, y: f64, axes: &[AxisReplacement]) {
        self.litest_slot_start(slot, x, y, Some(axes), true);
    }

    /// `litest_touch_up`
    pub fn touch_up(&self, slot: u32) {
        if !self.semi_mt.borrow().is_semi_mt {
            self.touch_up_raw(slot);
            return;
        }

        if self.ntouches_down.get() > 2 || slot > 1 {
            return;
        }

        self.with_event_frame(|| {
            self.touch_up_raw((self.ntouches_down.get() - 1) as u32);

            // if we have one finger left, send x/y coords for that finger left.
            // this is likely to happen with a real touchpad
            if self.ntouches_down.get() == 1 {
                let other = ((slot + 1) % 2) as usize;
                let o = self.semi_mt.borrow().touches[other];
                self.slot_move_raw(0, o.0, o.1, None, true, false);
            }
        });
    }

    /// `litest_touch_move`
    pub fn touch_move(&self, slot: u32, x: f64, y: f64) {
        self.litest_slot_move(slot, x, y, None, true);
    }

    /// `litest_touch_move_extended`
    pub fn touch_move_extended(&self, slot: u32, x: f64, y: f64, axes: &[AxisReplacement]) {
        self.litest_slot_move(slot, x, y, Some(axes), true);
    }

    /// `litest_touch_move_to`
    pub fn touch_move_to(
        &self,
        slot: u32,
        x_from: f64,
        y_from: f64,
        x_to: f64,
        y_to: f64,
        steps: i32,
    ) {
        self.touch_move_to_extended(slot, x_from, y_from, x_to, y_to, None, steps);
    }

    /// `litest_touch_move_to_extended`
    pub fn touch_move_to_extended(
        &self,
        slot: u32,
        x_from: f64,
        y_from: f64,
        x_to: f64,
        y_to: f64,
        axes: Option<&[AxisReplacement]>,
        steps: i32,
    ) {
        for i in 1..steps {
            let (x, y) = (
                x_from + (x_to - x_from) / f64::from(steps) * f64::from(i),
                y_from + (y_to - y_from) / f64::from(steps) * f64::from(i),
            );
            self.litest_slot_move(slot, x, y, axes, true);
            libinput_dispatch(&self.libinput);
            msleep(10);
            libinput_dispatch(&self.libinput);
        }
        self.litest_slot_move(slot, x_to, y_to, axes, true);
    }

    /// `litest_touch_move_two_touches`
    pub fn touch_move_two_touches(
        &self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        dx: f64,
        dy: f64,
        steps: i32,
    ) {
        for i in 1..steps {
            let (i, steps) = (f64::from(i), f64::from(steps));
            self.with_event_frame(|| {
                self.touch_move(0, x0 + dx / steps * i, y0 + dy / steps * i);
                self.touch_move(1, x1 + dx / steps * i, y1 + dy / steps * i);
            });
            libinput_dispatch(&self.libinput);
            msleep(10);
            libinput_dispatch(&self.libinput);
        }
        self.with_event_frame(|| {
            self.touch_move(0, x0 + dx, y0 + dy);
            self.touch_move(1, x1 + dx, y1 + dy);
        });
    }

    /// `litest_touch_move_three_touches`
    pub fn touch_move_three_touches(
        &self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        dx: f64,
        dy: f64,
        steps: i32,
    ) {
        for i in 1..=steps {
            let step_x = dx / f64::from(steps) * f64::from(i);
            let step_y = dy / f64::from(steps) * f64::from(i);
            self.with_event_frame(|| {
                self.touch_move(0, x0 + step_x, y0 + step_y);
                self.touch_move(1, x1 + step_x, y1 + step_y);
                self.touch_move(2, x2 + step_x, y2 + step_y);
            });
            libinput_dispatch(&self.libinput);
            msleep(10);
        }
        libinput_dispatch(&self.libinput);
    }

    /// `litest_hover_start`
    pub fn hover_start(&self, slot: u32, x: f64, y: f64) {
        use hypertk_evdev::*;
        let axes = [
            AxisReplacement {
                evcode: ABS_MT_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
        ];
        self.litest_slot_start(slot, x, y, Some(&axes), false);
    }

    /// `litest_hover_end`
    pub fn hover_end(&self, slot: u32) {
        use hypertk_evdev::*;
        const UP: &[EventTemplate] = &[
            EventTemplate::new(EV_ABS, ABS_MT_SLOT, AUTO),
            EventTemplate::new(EV_ABS, ABS_MT_DISTANCE, 1),
            EventTemplate::new(EV_ABS, ABS_MT_TRACKING_ID, -1),
            EventTemplate::new(EV_SYN, SYN_REPORT, 0),
        ];

        assert!(self.ntouches_down.get() > 0);
        self.ntouches_down.set(self.ntouches_down.get() - 1);

        self.send_btntool(true);

        let iface = self.interface();
        let events = if let Some(touch_up) = iface.touch_up {
            touch_up(self, slot);
            return;
        } else {
            iface.touch_up_events.unwrap_or(UP)
        };
        for ev in events {
            let value = self.auto_assign_value(ev, slot, 0.0, 0.0, None, false);
            self.event(ev.type_, ev.code, value);
        }
    }

    /// `litest_hover_move`
    pub fn hover_move(&self, slot: u32, x: f64, y: f64) {
        use hypertk_evdev::*;
        let axes = [
            AxisReplacement {
                evcode: ABS_MT_PRESSURE,
                value: 0.0,
            },
            AxisReplacement {
                evcode: ABS_PRESSURE,
                value: 0.0,
            },
        ];
        self.litest_slot_move(slot, x, y, Some(&axes), false);
    }

    /// `litest_hover_move_to`
    pub fn hover_move_to(
        &self,
        slot: u32,
        x_from: f64,
        y_from: f64,
        x_to: f64,
        y_to: f64,
        steps: i32,
    ) {
        for i in 0..steps - 1 {
            self.hover_move(
                slot,
                x_from + (x_to - x_from) / f64::from(steps) * f64::from(i),
                y_from + (y_to - y_from) / f64::from(steps) * f64::from(i),
            );
            libinput_dispatch(&self.libinput);
            msleep(10);
            libinput_dispatch(&self.libinput);
        }
        self.hover_move(slot, x_to, y_to);
    }

    /// `litest_hover_move_two_touches`
    pub fn hover_move_two_touches(
        &self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        dx: f64,
        dy: f64,
        steps: i32,
    ) {
        for i in 0..steps - 1 {
            let (i, steps) = (f64::from(i), f64::from(steps));
            self.with_event_frame(|| {
                self.hover_move(0, x0 + dx / steps * i, y0 + dy / steps * i);
                self.hover_move(1, x1 + dx / steps * i, y1 + dy / steps * i);
            });
            libinput_dispatch(&self.libinput);
            msleep(10);
            libinput_dispatch(&self.libinput);
        }
        self.with_event_frame(|| {
            self.hover_move(0, x0 + dx, y0 + dy);
            self.hover_move(1, x1 + dx, y1 + dy);
        });
    }

    // ------------------------------------------------------------------ tablets

    /// `litest_tablet_set_tool_type`
    pub fn tablet_set_tool_type(&self, code: u16) {
        use hypertk_evdev::*;
        match code {
            BTN_TOOL_PEN | BTN_TOOL_RUBBER | BTN_TOOL_BRUSH | BTN_TOOL_PENCIL
            | BTN_TOOL_AIRBRUSH | BTN_TOOL_MOUSE | BTN_TOOL_LENS => {}
            _ => panic!("invalid tool type {code}"),
        }
        self.tool_type.set(code);
    }

    fn tool_event(&self, value: i32) {
        self.event(EV_KEY, self.tool_type.get(), value);
    }

    fn auto_assign_tablet_value(
        &self,
        ev: &EventTemplate,
        x: f64,
        y: f64,
        axes: Option<&[AxisReplacement]>,
    ) -> i32 {
        use hypertk_evdev::*;
        if ev.type_ != EV_ABS {
            return ev.value;
        }
        // upstream passes the position as `int`
        let (x, y) = (f64::from(x as i32), f64::from(y as i32));
        match ev.code {
            ABS_MT_TRACKING_ID => next_tablet_tracking_id(),
            ABS_X | ABS_MT_POSITION_X => self.scale(ABS_X, x),
            ABS_Y | ABS_MT_POSITION_Y => self.scale(ABS_Y, y),
            code => match self.axis_replacement_value(axes, code) {
                Some(v) => v,
                None if ev.value == AUTO => self.axis_default(code, ev.value),
                None => ev.value,
            },
        }
    }

    fn tablet_ignore_event(ev: &EventTemplate, value: i32) -> bool {
        value == -1
            && (ev.code == hypertk_evdev::ABS_PRESSURE || ev.code == hypertk_evdev::ABS_DISTANCE)
    }

    /// `litest_tablet_proximity_in`
    pub fn tablet_proximity_in(&self, mut x: f64, mut y: f64, axes: Option<&[AxisReplacement]>) {
        let iface = self.interface();
        // If the test device overrides proximity_in and says it didn't handle the event, let's continue normally
        if let Some(f) = iface.tablet_proximity_in {
            if f(self, self.tool_type.get(), &mut x, &mut y, axes) {
                return;
            }
        }
        for ev in iface.tablet_proximity_in_events {
            if ev.type_ == EV_KEY && ev.code == LITEST_BTN_TOOL_AUTO {
                self.tool_event(ev.value);
            } else {
                let value = self.auto_assign_tablet_value(ev, x, y, axes);
                if !Self::tablet_ignore_event(ev, value) {
                    self.event(ev.type_, ev.code, value);
                }
            }
        }
    }

    /// `litest_tablet_proximity_out`
    pub fn tablet_proximity_out(&self) {
        let iface = self.interface();
        // If the test device overrides proximity_out and says it didn't handle the event, let's continue normally
        if let Some(f) = iface.tablet_proximity_out {
            if f(self, self.tool_type.get()) {
                return;
            }
        }
        for ev in iface.tablet_proximity_out_events {
            if ev.type_ == EV_KEY && ev.code == LITEST_BTN_TOOL_AUTO {
                self.tool_event(ev.value);
            } else if ev.type_ == EV_ABS
                && ev.code == hypertk_evdev::ABS_MT_TRACKING_ID
                && ev.value == -1
            {
                self.event(ev.type_, ev.code, ev.value);
            } else {
                let value = self.auto_assign_tablet_value(ev, 0.0, 0.0, None);
                if !Self::tablet_ignore_event(ev, value) {
                    self.event(ev.type_, ev.code, value);
                }
            }
        }
    }

    /// `litest_tablet_motion`
    pub fn tablet_motion(&self, mut x: f64, mut y: f64, axes: Option<&[AxisReplacement]>) {
        let iface = self.interface();
        if let Some(f) = iface.tablet_motion {
            if f(self, &mut x, &mut y, axes) {
                return;
            }
        }
        for ev in iface.tablet_motion_events {
            let value = self.auto_assign_tablet_value(ev, x, y, axes);
            if !Self::tablet_ignore_event(ev, value) {
                self.event(ev.type_, ev.code, value);
            }
        }
    }

    /// `litest_tablet_tip_down`
    pub fn tablet_tip_down(&self, mut x: f64, mut y: f64, axes: Option<&[AxisReplacement]>) {
        if let Some(f) = self.interface().tablet_tip_down {
            if f(self, &mut x, &mut y, axes) {
                return;
            }
        }
        self.event(EV_KEY, hypertk_evdev::BTN_TOUCH, 1);
        self.tablet_motion(x, y, axes);
    }

    /// `litest_tablet_tip_up`
    pub fn tablet_tip_up(&self, mut x: f64, mut y: f64, axes: Option<&[AxisReplacement]>) {
        if let Some(f) = self.interface().tablet_tip_up {
            if f(self, &mut x, &mut y, axes) {
                return;
            }
        }
        self.event(EV_KEY, hypertk_evdev::BTN_TOUCH, 0);
        self.tablet_motion(x, y, axes);
    }

    // ------------------------------------------------------------------ pads

    fn auto_assign_pad_value(&self, ev: &EventTemplate, value: f64) -> i32 {
        use hypertk_evdev::*;
        // PORT: upstream returns the running value, not the event's own, for a template that is not auto-assigned
        // PORT: (the event value is then whatever the previous template in the list was assigned); kept as it is.
        if ev.value != AUTO {
            return value as i32;
        }
        if ev.type_ == EV_REL {
            return match ev.code {
                REL_WHEEL | REL_HWHEEL | REL_DIAL => {
                    assert_eq!(value % 120.0, 0.0, "Fractions not supported yet");
                    (value / 120.0) as i32
                }
                _ => value as i32,
            };
        } else if ev.type_ != EV_ABS {
            return value as i32;
        }

        let desc = self.desc.borrow();
        let abs = desc
            .get_abs_info(ev.code)
            .unwrap_or_else(|| panic!("no abs info for {}", ev.code));
        let scale_range = |min: i32, max: i32, val: f64| {
            assert!((0..=100).contains(&(val as i32)));
            (f64::from(max - min) * val / 100.0 + f64::from(min)) as i32
        };

        if ev.code == ABS_RX || ev.code == ABS_RY {
            let min = if abs.minimum != 0 {
                f64::from(abs.minimum).log2()
            } else {
                0.0
            };
            let max = if abs.maximum != 0 {
                f64::from(abs.maximum).log2()
            } else {
                0.0
            };

            // Value 0 is reserved for finger up, so a value of 0% is actually 1
            if value == 0.0 {
                1
            } else {
                let v = scale_range(min as i32, max as i32, value);
                2f64.powi(v) as i32
            }
        } else {
            scale_range(abs.minimum, abs.maximum, value)
        }
    }

    fn pad_events(&self, evs: &[EventTemplate], mut value: f64) {
        for ev in evs {
            if ev.type_ == EV_SYN && ev.code == SYN_REPORT {
                value = 0.0;
            }
            // PORT: the assigned value is the running value of the next template, as upstream's `value = ...` has it.
            let v = self.auto_assign_pad_value(ev, value);
            value = f64::from(v);
            self.event(ev.type_, ev.code, v);
        }
    }

    fn pad_end_events(&self, evs: &[EventTemplate]) {
        for ev in evs {
            self.event(ev.type_, ev.code, ev.value);
        }
    }

    pub fn pad_ring_start(&self, value: f64) {
        self.pad_events(self.interface().pad_ring_start_events, value);
    }

    pub fn pad_ring_change(&self, value: f64) {
        self.pad_events(self.interface().pad_ring_change_events, value);
    }

    pub fn pad_ring_end(&self) {
        self.pad_end_events(self.interface().pad_ring_end_events);
    }

    pub fn pad_strip_start(&self, value: f64) {
        self.pad_events(self.interface().pad_strip_start_events, value);
    }

    pub fn pad_strip_change(&self, value: f64) {
        self.pad_events(self.interface().pad_strip_change_events, value);
    }

    pub fn pad_strip_end(&self) {
        self.pad_end_events(self.interface().pad_strip_end_events);
    }

    // ------------------------------------------------------------------ buttons, keys, switches

    /// `litest_button_click`
    pub fn button_click(&self, button: u16, is_press: bool) {
        self.event(EV_KEY, button, i32::from(is_press));
        self.event(EV_SYN, SYN_REPORT, 0);
    }

    /// `litest_button_click_debounced`
    pub fn button_click_debounced(&self, li: &Libinput, button: u16, is_press: bool) {
        self.button_click(button, is_press);
        litest_timeout_debounce(li);
    }

    /// `litest_button_scroll`
    pub fn button_scroll(&self, button: u16, dx: f64, dy: f64) {
        let li = &self.libinput;

        self.button_click_debounced(li, button, true);

        litest_timeout_buttonscroll(li);

        self.event(EV_REL, hypertk_evdev::REL_X, dx as i32);
        self.event(EV_REL, hypertk_evdev::REL_Y, dy as i32);
        self.event(EV_SYN, SYN_REPORT, 0);

        self.button_click_debounced(li, button, false);

        libinput_dispatch(li);
    }

    /// `litest_button_scroll_locked`
    pub fn button_scroll_locked(&self, button: u16, dx: f64, dy: f64) {
        let li = &self.libinput;

        self.button_click_debounced(li, button, true);
        self.button_click_debounced(li, button, false);

        litest_timeout_buttonscroll(li);

        self.event(EV_REL, hypertk_evdev::REL_X, dx as i32);
        self.event(EV_REL, hypertk_evdev::REL_Y, dy as i32);
        self.event(EV_SYN, SYN_REPORT, 0);

        libinput_dispatch(li);
    }

    /// `litest_keyboard_key`
    pub fn keyboard_key(&self, key: u16, is_press: bool) {
        self.event(EV_KEY, key, i32::from(is_press));
        self.event(EV_SYN, SYN_REPORT, 0);
    }

    /// `litest_switch_action`
    pub fn switch_action(&self, sw: LibinputSwitch, state: LibinputSwitchState) {
        let code = match sw {
            LibinputSwitch::Lid => hypertk_evdev::SW_LID,
            LibinputSwitch::TabletMode => hypertk_evdev::SW_TABLET_MODE,
            LibinputSwitch::KeypadSlide => hypertk_evdev::SW_KEYPAD_SLIDE,
        };
        self.event(EV_SW, code, state as i32);
        self.event(EV_SYN, SYN_REPORT, 0);
    }

    /// Whether the device's definition has all `features` (`litest_test_has_features`-like helper).
    pub fn has_features(&self, features: u64) -> bool {
        self.def.features & features == features
    }

    /// The quirks fetched for the device.
    pub fn devnode(&self) -> &str {
        &self.devnode
    }
}

impl LitestDevice {
    /// The context the device was added to (a handle on the same context and fixture tree).
    pub fn context(&self) -> Ctx {
        Ctx {
            li: self.libinput.clone(),
            env: self.env.clone(),
        }
    }

    /// `d->evdev`: the description of the device.
    pub fn evdev(&self) -> std::cell::Ref<'_, Evdev> {
        self.desc.borrow()
    }

    /// `litest_slot_count`
    pub fn slot_count(&self) -> i32 {
        if self.which == DeviceType::Alps3fg {
            return 2;
        }
        self.desc.borrow().get_num_slots()
    }

    fn grab_device(&self, mode: bool) {
        let ctx = litest_context_state(&self.libinput).expect("not a litest context");
        let devnode = self.devnode.as_str();
        let mut paths = ctx.paths.borrow_mut();

        // Note: in some tests we create multiple devices for the same path. This will only grab the first device in the
        // list but we're inserting at the front so the first device is the latest that was initialized, so we should
        // be good.
        let Some(p) = paths.iter_mut().find(|p| p.path == devnode) else {
            panic!(
                "Failed to find device {devnode} to {}grab",
                if mode { "" } else { "un" }
            );
        };
        if p.grabber.is_none() {
            assert!(
                self.env.fds.borrow().contains_key(&p.fd),
                "the fd libinput holds"
            );
            // SAFETY: the fd stays open while the path entry exists: `close_restricted` drops the entry (and with it
            // this handle) before it closes the fd.
            p.grabber = Some(unsafe { Evdev::new_from_fd(p.fd) }.expect("handle on the device fd"));
        }
        let grabber = p.grabber.as_mut().expect("grabber");
        grabber
            .grab(if mode {
                GrabMode::Grab
            } else {
                GrabMode::Ungrab
            })
            .unwrap_or_else(|e| panic!("EVIOCGRAB failed: {e}"));
    }
}

/// `litest_grab_device`: libinput's handle on the device grabs it; the events go to libinput only.
pub fn litest_grab_device(d: &LitestDevice) {
    d.grab_device(true);
}

/// `litest_ungrab_device`
pub fn litest_ungrab_device(d: &LitestDevice) {
    d.grab_device(false);
}

impl Drop for LitestDevice {
    /// `litest_device_destroy`
    fn drop(&mut self) {
        // litest_assert_int_eq(d->skip_ev_syn, 0)
        if !std::thread::panicking() {
            assert_eq!(
                self.skip_ev_syn.get(),
                0,
                "event frame still open when the device was destroyed"
            );
        }
        let device = self.libinput_device_slot.replace(Sp::null());
        if device.valid() {
            libinput_path_remove_device(&device);
        }
        let owned = self.owned_ctx.borrow_mut().take();
        if let Some(ctx) = owned {
            libinput_dispatch(&ctx);
            // the device's own reference goes first: the context is gone when the last one is
            self.libinput = Sp::null();
            litest_destroy_context(ctx);
        }
        remove_fixture(&self.env, &self.udev_device, &self.devnode);
    }
}

/// `litest_device_destroy`
pub fn litest_device_destroy(d: LitestDevice) {
    drop(d);
}

thread_local! {
    static CURRENT_DEVICE: RefCell<Option<Rc<LitestDevice>>> = const { RefCell::new(None) };
}

/// `litest_set_current_device`
pub fn litest_set_current_device(device: Option<Rc<LitestDevice>>) {
    CURRENT_DEVICE.with(|c| *c.borrow_mut() = device);
}

/// `litest_current_device`: the device the matrix helpers (`litest_for_each_device` and friends) created for the
/// running test.
pub fn litest_current_device() -> Rc<LitestDevice> {
    CURRENT_DEVICE
        .with(|c| c.borrow().clone())
        .expect("no current litest device")
}

/// Clears the current device when the test body ends or unwinds.
struct CurrentDeviceGuard;

impl Drop for CurrentDeviceGuard {
    fn drop(&mut self) {
        litest_set_current_device(None);
    }
}

/// `litest_add_device_with_overrides`
pub fn litest_add_device_with_overrides(
    ctx: &Ctx,
    which: DeviceType,
    name_override: Option<&str>,
    id_override: Option<InputId>,
    abs_override: &[AbsDef],
    events_override: &[(u16, u16)],
) -> LitestDevice {
    LitestDevice::build(
        &ctx.env,
        &ctx.li,
        which,
        name_override,
        id_override,
        abs_override,
        events_override,
        true,
    )
}

/// A device that exists in the fixture but is not added to the libinput context: for tests of the harness
/// itself and of code that needs only the simulated device.
pub fn litest_add_device_unattached(ctx: &Ctx, which: DeviceType) -> LitestDevice {
    LitestDevice::build(&ctx.env, &ctx.li, which, None, None, &[], &[], false)
}

/// `litest_add_device`
pub fn litest_add_device(ctx: &Ctx, which: DeviceType) -> LitestDevice {
    litest_add_device_with_overrides(ctx, which, None, None, &[], &[])
}

/// `litest_create`: creates the device but adds it to no context. Its `libinput` is null.
pub fn litest_create(
    env: &Rc<Env>,
    which: DeviceType,
    name_override: Option<&str>,
    id_override: Option<InputId>,
    abs_override: &[AbsDef],
    events_override: &[(u16, u16)],
) -> LitestDevice {
    LitestDevice::build(
        env,
        &Sp::null(),
        which,
        name_override,
        id_override,
        abs_override,
        events_override,
        false,
    )
}

/// `litest_create_device_with_overrides`: the device creates its own context and owns it.
pub fn litest_create_device_with_overrides(
    which: DeviceType,
    name_override: Option<&str>,
    id_override: Option<InputId>,
    abs_override: &[AbsDef],
    events_override: &[(u16, u16)],
) -> LitestDevice {
    let ctx = litest_create_context();
    let dev = litest_add_device_with_overrides(
        &ctx,
        which,
        name_override,
        id_override,
        abs_override,
        events_override,
    );
    *dev.owned_ctx.borrow_mut() = Some(ctx);
    dev
}

/// `litest_create_device`
pub fn litest_create_device(which: DeviceType) -> LitestDevice {
    litest_create_device_with_overrides(which, None, None, &[], &[])
}

/// A device made from a description, for tests that build their own (`struct libevdev_uinput *`).
pub struct UinputDevice {
    pub sim: Rc<SimDevice>,
    pub env: Rc<Env>,
    /// The fixture device, for `libinput_path_add_udev_device`-style adds.
    pub udev_device: Device,
    devnode: String,
}

impl UinputDevice {
    /// `libevdev_uinput_get_devnode`
    pub fn devnode(&self) -> &str {
        &self.devnode
    }

    /// `libevdev_uinput_get_syspath`: the sysfs directory of the input device (the parent of the event node).
    pub fn syspath(&self) -> String {
        let event = std::path::Path::new(self.udev_device.syspath());
        event
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// `libevdev_uinput_write_event`
    pub fn write_event(&self, type_: u16, code: u16, value: i32) {
        self.sim.write_event(type_, code, value);
    }
}

impl Drop for UinputDevice {
    /// `libevdev_uinput_destroy`
    fn drop(&mut self) {
        remove_fixture(&self.env, &self.udev_device, &self.devnode);
    }
}

/// `litest_create_uinput_device_from_description`: a device from a name, an id, a list of axes and a list of
/// `(type, code)` events (`INPUT_PROP_MAX` as the type enables a property).
pub fn litest_create_uinput_device_from_description(
    env: &Rc<Env>,
    name: &str,
    id: Option<InputId>,
    abs: &[AbsDef],
    events: &[(u16, u16)],
) -> UinputDevice {
    let (mut desc, _semi_mt) = describe_device(name, id, abs, events);
    let (fixture, devnode) = create_fixture(env, &mut desc, &[]);
    // litest_assert_notnull(udev_device_get_property_value(dev, "ID_INPUT")): udev has tagged the device
    assert!(
        fixture.udev_device.property_value("ID_INPUT").is_some(),
        "the device {name} has no ID_INPUT property"
    );
    UinputDevice {
        sim: fixture.sim,
        env: env.clone(),
        udev_device: fixture.udev_device,
        devnode,
    }
}

/// `litest_create_uinput_abs_device`
pub fn litest_create_uinput_abs_device(
    env: &Rc<Env>,
    name: &str,
    id: Option<InputId>,
    abs: &[AbsDef],
    events: &[(u16, u16)],
) -> UinputDevice {
    litest_create_uinput_device_from_description(env, name, id, abs, events)
}

/// `litest_create_uinput_device`
pub fn litest_create_uinput_device(
    env: &Rc<Env>,
    name: &str,
    id: Option<InputId>,
    events: &[(u16, u16)],
) -> UinputDevice {
    litest_create_uinput_device_from_description(env, name, id, &[], events)
}

/// Devices that the fixture cannot present to libinput correctly. The reason is printed when one is skipped. Empty:
/// hypertk-uevent's `ID_INPUT_*` classification now gives every definition the tags libinput expects (the Razer
/// keyboards are keyboards, a device with mouse buttons and no axes is a mouse).
pub const KNOWN_UNUSABLE_DEVICES: &[(DeviceType, &str)] = &[];

/// PORT: libinput's mtdev support (protocol A devices) is not ported, so the protocol A device is left out of the
/// PORT: device matrix; a test that asks for it by type gets it and decides.
const PROTOCOL_A_REASON: &str = "protocol A (mtdev) devices are not supported";

fn skip_reason(def: &DeviceDef) -> Option<&'static str> {
    if def.features & LITEST_PROTOCOL_A != 0 {
        return Some(PROTOCOL_A_REASON);
    }
    KNOWN_UNUSABLE_DEVICES
        .iter()
        .find(|(t, _)| *t == def.type_)
        .map(|(_, reason)| *reason)
}

/// `fnmatch(3)` for the `*` and `?` wildcards, for `LITEST_FILTER_DEVICE` (upstream's `--filter-device`).
fn glob_matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|i| glob_matches(rest, &text[i..])),
        Some((b'?', rest)) => !text.is_empty() && glob_matches(rest, &text[1..]),
        Some((c, rest)) => text.first() == Some(c) && glob_matches(rest, &text[1..]),
    }
}

fn device_filter_matches(shortname: &str) -> bool {
    match std::env::var("LITEST_FILTER_DEVICE") {
        Ok(pattern) if !pattern.is_empty() => {
            glob_matches(pattern.as_bytes(), shortname.as_bytes())
        }
        _ => true,
    }
}

/// Runs `f` as the test body on `dev`: `dev` is the current device meanwhile.
fn run_on_device(dev: LitestDevice, f: impl FnOnce(&LitestDevice)) {
    let dev = Rc::new(dev);
    litest_set_current_device(Some(dev.clone()));
    let _guard = CurrentDeviceGuard;
    f(&dev);
}

/// The definitions `litest_add(func, required, excluded)` runs a test on: every definition that has all `required`
/// and none of the `excluded` features, except the ignored devices (`LITEST_IGNORED`) and the devices of
/// `LITEST_FILTER_DEVICE`'s glob. Definitions the port cannot run (see `KNOWN_UNUSABLE_DEVICES`) are reported and
/// left out of the returned list. Aborts when no definition matches, as upstream does.
pub fn litest_matching_devices(required: u64, excluded: u64) -> Vec<&'static DeviceDef> {
    let mut out = Vec::new();
    let mut matched = false;
    for def in super::devices::ALL {
        if def.features & LITEST_IGNORED != 0 {
            continue;
        }
        if !device_filter_matches(def.shortname) {
            continue;
        }
        if def.features & required != required || def.features & excluded != 0 {
            continue;
        }
        matched = true;
        if let Some(reason) = skip_reason(def) {
            eprintln!("litest: skipping device {}: {reason}", def.shortname);
            continue;
        }
        out.push(*def);
    }
    assert!(
        matched || std::env::var_os("LITEST_FILTER_DEVICE").is_some(),
        "Test does not match any devices (required {required:#x}, excluded {excluded:#x}). Aborting."
    );
    out
}

/// `litest_add(func, required, excluded)`: runs `f` on a fresh device of every definition that has all
/// `required` and none of the `excluded` features (the test registry's device matrix). `litest_current_device`
/// is the device while `f` runs.
pub fn litest_for_each_device(required: u64, excluded: u64, mut f: impl FnMut(&LitestDevice)) {
    for def in litest_matching_devices(required, excluded) {
        eprintln!("litest: device {}", def.shortname);
        run_on_device(litest_create_device(def.type_), &mut f);
    }
}

/// `litest_add_ranged(func, required, excluded, range)`: the same for every value of `range`, a fresh device for
/// each (`_i` of the upstream test is the second argument).
pub fn litest_for_each_device_ranged(
    required: u64,
    excluded: u64,
    range: &Range,
    mut f: impl FnMut(&LitestDevice, i32),
) {
    for def in litest_matching_devices(required, excluded) {
        for rangeval in litest_range_values(range) {
            eprintln!("litest: device {} range {rangeval}", def.shortname);
            run_on_device(litest_create_device(def.type_), |dev| f(dev, rangeval));
        }
    }
}

/// `litest_add_parametrized(func, required, excluded, params)`: the same for every permutation of `params`.
pub fn litest_for_each_device_params(
    required: u64,
    excluded: u64,
    params: &Parameters,
    mut f: impl FnMut(&LitestDevice, &TestParams),
) {
    for def in litest_matching_devices(required, excluded) {
        params.permutations(|p| {
            eprintln!("litest: device {} {p}", def.shortname);
            run_on_device(litest_create_device(def.type_), |dev| f(dev, p));
        });
    }
}

/// `litest_add_for_device(func, which)`: runs `f` on a fresh device of that type.
pub fn litest_with_device(which: DeviceType, f: impl FnOnce(&LitestDevice)) {
    run_on_device(litest_create_device(which), f);
}

/// `litest_add_ranged_for_device(func, which, range)`
pub fn litest_with_device_ranged(
    which: DeviceType,
    range: &Range,
    mut f: impl FnMut(&LitestDevice, i32),
) {
    for rangeval in litest_range_values(range) {
        run_on_device(litest_create_device(which), |dev| f(dev, rangeval));
    }
}

/// `litest_add_parametrized_for_device(func, which, params)`
pub fn litest_with_device_params(
    which: DeviceType,
    params: &Parameters,
    mut f: impl FnMut(&LitestDevice, &TestParams),
) {
    params.permutations(|p| run_on_device(litest_create_device(which), |dev| f(dev, p)));
}

/// `litest_axis_set_value`
pub fn litest_axis_set_value(axes: &mut [AxisReplacement], code: u16, value: f64) {
    assert!(value >= 0.0, "axis value {value} below 0");
    assert!(value <= 100.0, "axis value {value} above 100");
    litest_axis_set_value_unchecked(axes, code, value);
}

/// `litest_axis_set_value_unchecked`: allows ranges outside 0..100%.
pub fn litest_axis_set_value_unchecked(axes: &mut [AxisReplacement], code: u16, value: f64) {
    let a = axes
        .iter_mut()
        .find(|a| a.evcode == code)
        .unwrap_or_else(|| panic!("Missing axis code {code}"));
    a.value = value;
}

/// `litest_timeout` for a test that has no context (`li` is NULL upstream): only sleeps.
pub fn litest_timeout_no_context(millis: u64) {
    msleep(millis);
}

fn send_abs_xy(d: &LitestDevice, x: f64, y: f64) {
    let mut e = EventTemplate::new(EV_ABS, hypertk_evdev::ABS_X, AUTO);
    let val = d.auto_assign_value(&e, 0, x, y, None, true);
    d.event(EV_ABS, hypertk_evdev::ABS_X, val);

    e.code = hypertk_evdev::ABS_Y;
    let val = d.auto_assign_value(&e, 0, x, y, None, true);
    d.event(EV_ABS, hypertk_evdev::ABS_Y, val);
}

fn send_abs_mt_xy(d: &LitestDevice, x: f64, y: f64) {
    let mut e = EventTemplate::new(EV_ABS, hypertk_evdev::ABS_MT_POSITION_X, AUTO);
    let val = d.auto_assign_value(&e, 0, x, y, None, true);
    d.event(EV_ABS, hypertk_evdev::ABS_MT_POSITION_X, val);

    e.code = hypertk_evdev::ABS_MT_POSITION_Y;
    e.value = AUTO;
    let val = d.auto_assign_value(&e, 0, x, y, None, true);
    d.event(EV_ABS, hypertk_evdev::ABS_MT_POSITION_Y, val);
}

/// `litest_semi_mt_touch_down`: sends the bounding box of the touches of a semi-mt device as the device would.
pub fn litest_semi_mt_touch_down(
    d: &LitestDevice,
    semi_mt: &mut SemiMt,
    slot: u32,
    x: f64,
    y: f64,
) {
    use hypertk_evdev::{ABS_MT_SLOT, ABS_MT_TRACKING_ID};

    if d.ntouches_down.get() > 2 || slot > 1 {
        return;
    }

    let (l, t, mut r, mut b) = (x, y, 0.0, 0.0);
    let (l, t) = if d.ntouches_down.get() == 1 {
        (l, t)
    } else {
        let other = ((slot + 1) % 2) as usize;
        let o = semi_mt.touches[other];
        r = x.max(o.0);
        b = y.max(o.1);
        (x.min(o.0), y.min(o.1))
    };

    send_abs_xy(d, l, t);

    d.event(EV_ABS, ABS_MT_SLOT, 0);

    if d.ntouches_down.get() == 1 {
        semi_mt.tracking_id += 1;
        d.event(EV_ABS, ABS_MT_TRACKING_ID, semi_mt.tracking_id);
    }

    send_abs_mt_xy(d, l, t);

    if d.ntouches_down.get() == 2 {
        d.event(EV_ABS, ABS_MT_SLOT, 1);
        semi_mt.tracking_id += 1;
        d.event(EV_ABS, ABS_MT_TRACKING_ID, semi_mt.tracking_id);

        send_abs_mt_xy(d, r, b);
    }

    d.event(EV_SYN, SYN_REPORT, 0);

    semi_mt.touches[slot as usize] = (x, y);
}

/// `litest_semi_mt_touch_move`
pub fn litest_semi_mt_touch_move(
    d: &LitestDevice,
    semi_mt: &mut SemiMt,
    slot: u32,
    x: f64,
    y: f64,
) {
    use hypertk_evdev::ABS_MT_SLOT;

    if d.ntouches_down.get() > 2 || slot > 1 {
        return;
    }

    let (mut r, mut b) = (0.0, 0.0);
    let (l, t) = if d.ntouches_down.get() == 1 {
        (x, y)
    } else {
        let other = ((slot + 1) % 2) as usize;
        let o = semi_mt.touches[other];
        r = x.max(o.0);
        b = y.max(o.1);
        (x.min(o.0), y.min(o.1))
    };

    send_abs_xy(d, l, t);

    d.event(EV_ABS, ABS_MT_SLOT, 0);
    send_abs_mt_xy(d, l, t);

    if d.ntouches_down.get() == 2 {
        d.event(EV_ABS, ABS_MT_SLOT, 1);
        send_abs_mt_xy(d, r, b);
    }

    d.event(EV_SYN, SYN_REPORT, 0);

    semi_mt.touches[slot as usize] = (x, y);
}

/// `litest_semi_mt_touch_up`
pub fn litest_semi_mt_touch_up(d: &LitestDevice, semi_mt: &mut SemiMt, slot: u32) {
    use hypertk_evdev::{ABS_MT_SLOT, ABS_MT_TRACKING_ID};

    // note: ntouches_down is decreased before we get here
    if d.ntouches_down.get() >= 2 || slot > 1 {
        return;
    }

    d.event(EV_ABS, ABS_MT_SLOT, d.ntouches_down.get());
    d.event(EV_ABS, ABS_MT_TRACKING_ID, -1);

    // if we have one finger left, send x/y coords for that finger left. this is likely to happen with a real touchpad
    if d.ntouches_down.get() == 1 {
        let other = ((slot + 1) % 2) as usize;
        let o = semi_mt.touches[other];
        send_abs_xy(d, o.0, o.1);
        d.event(EV_ABS, ABS_MT_SLOT, 0);
        send_abs_mt_xy(d, o.0, o.1);
    }

    d.event(EV_SYN, SYN_REPORT, 0);
}
