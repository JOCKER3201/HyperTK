// Ported from libevdev 1.13.7 (MIT):
//   test/test-common.h, test/test-common.c, test/test-common-uinput.h,
//   test/test-common-uinput.c and the log handler set-up of test/test-main.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: `struct uinput_device` is backed by hypertk-evdev's SimDevice instead of /dev/uinput; its "devnode" is `open_devnode()`, a new client of the same device.
// PORT: check runs every test in its own process; the tests of one binary share a process here, so each test holds `lock()`, which also installs test-main.c's abort-on-error log handler.
// PORT: the variadic -1 terminated event lists are slices.

#![allow(dead_code)]

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Mutex, MutexGuard, PoisonError};

use hypertk_evdev::*;

pub const TEST_DEVICE_NAME: &str = "libevdev test device";

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Serializes the tests of one binary (libevdev's global log state is
/// process-wide) and installs the abort-on-error handler, as test-main.c
/// does before running the suites.
pub fn lock() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    set_log_priority(LogPriority::Info);
    set_log_function(Some(test_logfunc_abort_on_error()));
    guard
}

/// `test_logfunc_abort_on_error`.
pub fn test_logfunc_abort_on_error() -> LogFunc {
    Box::new(|_priority, msg| {
        print!("{msg}");
        panic!("libevdev logged a message: {msg}");
    })
}

/// `test_logfunc_ignore_error`.
pub fn test_logfunc_ignore_error() -> LogFunc {
    Box::new(|_priority, _msg| {})
}

/// `assert_event`.
#[track_caller]
pub fn assert_event(e: &InputEvent, t: u16, c: u16, v: i32) {
    assert_eq!(e.type_, t, "type of {e:?}");
    assert_eq!(e.code, c, "code of {e:?}");
    assert_eq!(e.value, v, "value of {e:?}");
}

/// `struct uinput_device`.
pub struct UinputDevice {
    /// lazy, it has all the accessors
    pub d: Evdev,
    pub sim: Option<SimDevice>,
    /// open fd to the devnode
    dev_fd: Option<OwnedFd>,
}

impl UinputDevice {
    /// `uinput_device_new`.
    pub fn new(name: Option<&str>) -> UinputDevice {
        let mut d = Evdev::new();
        if let Some(name) = name {
            d.set_name(name);
        }
        UinputDevice {
            d,
            sim: None,
            dev_fd: None,
        }
    }

    /// `uinput_device_new_with_events`.
    pub fn new_with_events(
        name: &str,
        ids: Option<&InputId>,
        events: &[(u16, u16)],
    ) -> Result<UinputDevice, Errno> {
        let mut dev = UinputDevice::new(Some(name));
        if let Some(id) = ids {
            dev.set_ids(id);
        }

        let mut rc = dev.set_event_bits(events);

        if rc.is_ok() {
            rc = dev.create();
        }

        rc.map(|()| dev)
    }

    /// `uinput_device_get_fd`.
    pub fn get_fd(&self) -> RawFd {
        self.dev_fd.as_ref().map_or(-1, |fd| fd.as_raw_fd())
    }

    /// `open(uinput_device_get_devnode(uidev), ...)`: a new client of the
    /// device.
    pub fn open_devnode(&self) -> OwnedFd {
        self.sim
            .as_ref()
            .expect("device created")
            .open()
            .expect("open simulated devnode")
    }

    /// The simulated device.
    pub fn sim(&self) -> &SimDevice {
        self.sim.as_ref().expect("device created")
    }

    /// `uinput_device_create`.
    pub fn create(&mut self) -> Result<(), Errno> {
        let sim = SimDevice::create_from_device(&self.d);
        let fd = sim
            .open()
            .map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;

        // write abs resolution now
        if self.d.has_event_type(EV_ABS) {
            // SAFETY: `fd` outlives `kernel`, which only issues ioctls on it.
            let mut kernel = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) }?;
            for code in 0..ABS_CNT {
                // can't change slots
                if code == ABS_MT_SLOT {
                    continue;
                }

                let Some(abs) = self.d.get_abs_info(code).copied() else {
                    continue;
                };

                kernel.kernel_set_abs_info(code, &abs)?;
            }
        }

        self.sim = Some(sim);
        self.dev_fd = Some(fd);
        Ok(())
    }

    pub fn set_name(&mut self, name: &str) {
        self.d.set_name(name);
    }

    pub fn set_ids(&mut self, ids: &InputId) {
        self.d.set_id_product(i32::from(ids.product));
        self.d.set_id_vendor(i32::from(ids.vendor));
        self.d.set_id_bustype(i32::from(ids.bustype));
        self.d.set_id_version(i32::from(ids.version));
    }

    /// `uinput_device_set_bit`.
    pub fn set_bit(&mut self, bit: u16) -> Result<(), Errno> {
        self.d.enable_event_type(bit)
    }

    /// `uinput_device_set_prop`.
    pub fn set_prop(&mut self, prop: u16) -> Result<(), Errno> {
        self.d.enable_property(prop)
    }

    /// `uinput_device_set_event_bit`.
    pub fn set_event_bit(&mut self, type_: u16, code: u16) -> Result<(), Errno> {
        self.d.enable_event_code(type_, code, None)
    }

    /// `uinput_device_set_event_bits`.
    pub fn set_event_bits(&mut self, events: &[(u16, u16)]) -> Result<(), Errno> {
        for &(type_, code) in events {
            self.d.enable_event_code(type_, code, None)?;
        }
        Ok(())
    }

    /// `uinput_device_set_abs_bit`.
    pub fn set_abs_bit(&mut self, code: u16, absinfo: &InputAbsinfo) -> Result<(), Errno> {
        self.d
            .enable_event_code(EV_ABS, code, Some(CodeData::Abs(*absinfo)))
    }

    /// `uinput_device_event`.
    pub fn event(&self, type_: u16, code: u16, value: i32) {
        self.sim().write_event(type_, code, value);
    }

    /// `uinput_device_event_multiple`.
    pub fn event_multiple(&self, events: &[(u16, u16, i32)]) {
        for &(t, c, v) in events {
            self.event(t, c, v);
        }
    }
}

/// `test_create_device`.
pub fn test_create_device(events: &[(u16, u16)]) -> (UinputDevice, Evdev) {
    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, None, events)
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));

    let fd = uidev.get_fd();

    // SAFETY: the fd belongs to `uidev`, which the tests drop after the device.
    let dev = unsafe { Evdev::new_from_fd(fd) }
        .unwrap_or_else(|e| panic!("Failed to init device device: {e}"));
    // PORT: the simulated fd is non-blocking already (fcntl(fd, F_SETFL, O_NONBLOCK)).

    (uidev, dev)
}

/// `test_create_abs_device`: each absinfo's `value` is the axis code.
pub fn test_create_abs_device(
    abs: &[InputAbsinfo],
    events: &[(u16, u16)],
) -> (UinputDevice, Evdev) {
    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));

    uidev
        .set_event_bits(events)
        .expect("Failed to set uinput bits");

    for (nabs, a) in abs.iter().enumerate().rev() {
        let code = a.value as u16;
        let mut a = *a;
        a.value = 0;

        uidev
            .set_abs_bit(code, &a)
            .unwrap_or_else(|_| panic!("for abs field {nabs}"));
    }

    uidev
        .create()
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));

    let fd = uidev.get_fd();

    // SAFETY: the fd belongs to `uidev`, which the tests drop after the device.
    let dev = unsafe { Evdev::new_from_fd(fd) }
        .unwrap_or_else(|e| panic!("Failed to init device device: {e}"));

    (uidev, dev)
}

/// An absinfo with the axis code in `value`, as the tests' initializers
/// `{ .value = ABS_X, .minimum = 0, .maximum = 1000 }` write it.
pub const fn abs(code: u16, minimum: i32, maximum: i32) -> InputAbsinfo {
    InputAbsinfo {
        value: code as i32,
        minimum,
        maximum,
        fuzz: 0,
        flat: 0,
        resolution: 0,
    }
}

/// A readable copy of a raw fd for one call.
pub fn borrow(fd: RawFd) -> std::os::fd::BorrowedFd<'static> {
    // SAFETY: the tests pass fds they keep open across the call.
    unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }
}

/// `pipe2(pipefd, O_NONBLOCK)`.
pub fn pipe_nonblock() -> (OwnedFd, OwnedFd) {
    let (r, w) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK).expect("pipe2");
    (r, w)
}

/// `write(pipefd[1], events, sizeof(events))`: the number of bytes written.
pub fn write_events(fd: &OwnedFd, events: &[InputEvent]) -> usize {
    let bytes: Vec<u8> = events.iter().flat_map(|e| e.to_raw_bytes()).collect();
    rustix::io::write(fd, &bytes).expect("write")
}

/// `sizeof(struct input_event)`.
pub fn input_event_size() -> usize {
    InputEvent::default().to_raw_bytes().len()
}
