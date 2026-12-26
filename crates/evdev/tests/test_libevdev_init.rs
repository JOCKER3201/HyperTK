// Ported from libevdev 1.13.7 (MIT):
//   test/test-libevdev-init.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: uinput devices are hypertk-evdev SimDevices (see tests/common/mod.rs).
// PORT: log handlers are closures; the userdata pointer is what they capture.

mod common;

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use hypertk_evdev::*;

const MOUSE: &[(u16, u16)] = &[
    (EV_SYN, SYN_REPORT),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_REL, REL_WHEEL),
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_RIGHT),
];

#[test]
fn test_new_device() {
    let _guard = lock();

    let dev = Evdev::new();
    drop(dev);
}

#[test]
fn test_free_device() {
    let _guard = lock();

    // libevdev_free(NULL)
    drop(None::<Evdev>);
}

#[test]
fn test_init_from_invalid_fd() {
    let _guard = lock();

    // SAFETY: -1 is never used as an fd.
    let rc = unsafe { Evdev::new_from_fd(-1) };
    assert_eq!(rc.err(), Some(Errno::BADF));

    // PORT: a pipe stands in for STDIN_FILENO, the non-evdev fd upstream uses.
    let (r, _w) = pipe_nonblock();
    // SAFETY: `r` outlives the call and the failed device.
    let rc = unsafe { Evdev::new_from_fd(r.as_raw_fd()) };
    assert_eq!(rc.err(), Some(Errno::NOTTY));
}

#[test]
fn test_init_and_change_fd() {
    let _guard = lock();

    let mut dev = Evdev::new();
    // SAFETY: a negative fd is rejected before use.
    assert_eq!(unsafe { dev.set_fd(-1) }, Err(Errno::BADF));

    set_log_function(Some(test_logfunc_ignore_error()));
    // SAFETY: the device is not initialized, so the fd is not stored.
    assert_eq!(unsafe { dev.change_fd(-1) }, Err(Errno::INVAL));
    set_log_function(Some(test_logfunc_abort_on_error()));

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, None, MOUSE)
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));
    // SAFETY: `uidev` owns the fd and outlives `dev`'s use of it.
    assert_eq!(unsafe { dev.set_fd(uidev.get_fd()) }, Ok(()));

    set_log_function(Some(test_logfunc_ignore_error()));
    // SAFETY: the device is initialized already, so fd 0 is not used.
    assert_eq!(unsafe { dev.set_fd(0) }, Err(Errno::BADF));
    set_log_function(Some(test_logfunc_abort_on_error()));

    assert_eq!(dev.get_fd(), uidev.get_fd());

    // SAFETY: fd 0 is only stored; the device is dropped without using it.
    assert_eq!(unsafe { dev.change_fd(0) }, Ok(()));
    assert_eq!(dev.get_fd(), 0);

    drop(uidev);
    drop(dev);
}

static LOG_FN_CALLED: AtomicUsize = AtomicUsize::new(0);
const LOGDATA: &str = "test";

fn logfunc(data: Option<&'static str>) -> LogFunc {
    Box::new(move |_priority, _msg| {
        assert_eq!(Some(LOGDATA), data);
        LOG_FN_CALLED.fetch_add(1, Ordering::SeqCst);
    })
}

#[test]
fn test_log_init() {
    let _guard = lock();
    // PORT: check forks every test; the counters are reset here instead.
    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    let old = get_log_priority();

    set_log_priority(LogPriority::Debug);

    set_log_function(Some(logfunc(None)));
    set_log_function(None);

    let mut dev = Evdev::new();

    set_log_function(Some(logfunc(Some(LOGDATA))));
    let _ = dev.next_event(ReadFlag::NORMAL);

    set_log_function(None);
    let _ = dev.next_event(ReadFlag::NORMAL);

    set_log_function(Some(logfunc(Some(LOGDATA))));
    let _ = dev.next_event(ReadFlag::NORMAL);

    // libevdev_next_event(dev, LIBEVDEV_READ_FLAG_NORMAL, NULL) should
    // trigger a log message. We called it three times, but only twice
    // with the logfunc set, thus, ensure we only called the logfunc
    // twice
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 2);

    drop(dev);

    set_log_function(Some(test_logfunc_abort_on_error()));

    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    set_log_priority(old);
}

#[test]
fn test_log_default_priority() {
    let _guard = lock();

    assert_eq!(get_log_priority(), LogPriority::Info);
}

#[test]
fn test_log_set_get_priority() {
    let _guard = lock();

    let old = get_log_priority();

    let pri = LogPriority::Debug;
    set_log_priority(pri);
    assert_eq!(get_log_priority(), pri);

    let pri = LogPriority::Info;
    set_log_priority(pri);
    assert_eq!(get_log_priority(), pri);

    let pri = LogPriority::Error;
    set_log_priority(pri);
    assert_eq!(get_log_priority(), pri);

    // debug and above is clamped
    let pri = LogPriority(LogPriority::Debug.0 + 1);
    set_log_priority(pri);
    assert_eq!(get_log_priority(), LogPriority::Debug);

    //  error and below is not clamped, we need this for another test
    let pri = LogPriority(LogPriority::Error.0 - 1);
    set_log_priority(pri);
    assert_eq!(get_log_priority(), pri);

    set_log_priority(old);
}

#[test]
fn test_log_priority() {
    let _guard = lock();
    // PORT: check forks every test; the counters are reset here instead.
    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    let old = get_log_priority();

    set_log_function(Some(logfunc(Some(LOGDATA))));

    let mut dev = Evdev::new();

    set_log_priority(LogPriority::Debug);
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 1);

    set_log_priority(LogPriority::Info);
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 2);

    set_log_priority(LogPriority::Error);
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 3);

    // we don't have any log msgs > ERROR at the moment, so test it by
    // setting an invalid priority.
    set_log_priority(LogPriority(LogPriority::Error.0 - 1));
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 3);

    drop(dev);

    set_log_function(Some(test_logfunc_abort_on_error()));

    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    set_log_priority(old);
}

const LOGDATA_1: &str = "foo";
const LOGDATA_2: &str = "bar";
static LOG_DATA_FN_CALLED: AtomicUsize = AtomicUsize::new(0);

fn logfunc_data(data: Option<&'static str>) -> LogFunc {
    Box::new(move |_priority, _msg| {
        match LOG_DATA_FN_CALLED.load(Ordering::SeqCst) {
            0 => assert_eq!(data, Some(LOGDATA_1)),
            1 => assert_eq!(data, Some(LOGDATA_2)),
            2 => assert_eq!(data, None),
            _ => panic!("logfunc_data called too often"),
        }
        LOG_DATA_FN_CALLED.fetch_add(1, Ordering::SeqCst);
    })
}

#[test]
fn test_log_data() {
    let _guard = lock();
    // PORT: check forks every test; the counters are reset here instead.
    LOG_DATA_FN_CALLED.store(0, Ordering::SeqCst);

    let mut dev = Evdev::new();

    set_log_function(Some(logfunc_data(Some(LOGDATA_1))));
    let _ = dev.next_event(ReadFlag::NORMAL);

    set_log_function(Some(logfunc_data(Some(LOGDATA_2))));
    let _ = dev.next_event(ReadFlag::NORMAL);

    set_log_function(Some(logfunc_data(None)));
    let _ = dev.next_event(ReadFlag::NORMAL);

    drop(dev);
    set_log_function(Some(test_logfunc_abort_on_error()));
}

static DEV_LOG_FN_CALLED: AtomicUsize = AtomicUsize::new(0);

fn devlogfunc(data: usize) -> DeviceLogFunc {
    Box::new(move |dev, _priority, _msg| {
        assert_eq!(dev as *const Evdev as usize, data);
        DEV_LOG_FN_CALLED.fetch_add(1, Ordering::SeqCst);
    })
}

#[test]
fn test_device_log_init() {
    let _guard = lock();
    // PORT: check forks every test; the counters are reset here instead.
    DEV_LOG_FN_CALLED.store(0, Ordering::SeqCst);

    let old = get_log_priority();
    set_log_priority(LogPriority::Debug);
    set_log_function(Some(logfunc(Some(LOGDATA))));

    // PORT: check forks every test, so the global counter starts at zero.
    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    // error for NULL device
    set_device_log_function(None, None, LogPriority::Error);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 1);

    // error for NULL device
    set_device_log_function(None, Some(devlogfunc(0)), LogPriority::Error);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 2);

    LOG_FN_CALLED.store(0, Ordering::SeqCst);

    let mut dev = Evdev::new();

    dev.set_device_log_function(None, LogPriority::Error);

    // libevdev_next_event(dev, LIBEVDEV_READ_FLAG_NORMAL, NULL) should
    // trigger a log message.

    // expect global handler triggered
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 1);
    assert_eq!(DEV_LOG_FN_CALLED.load(Ordering::SeqCst), 0);

    // expect device handler triggered
    let addr = &dev as *const Evdev as usize;
    dev.set_device_log_function(Some(devlogfunc(addr)), LogPriority::Error);
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 1);
    assert_eq!(DEV_LOG_FN_CALLED.load(Ordering::SeqCst), 1);

    // device handler set, but priority filters. don't expect any log
    // handler to be called.
    // we don't have any log msgs > ERROR at the moment, so test it by
    // setting an invalid priority.
    dev.set_device_log_function(
        Some(devlogfunc(addr)),
        LogPriority(LogPriority::Error.0 - 1),
    );
    let _ = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(LOG_FN_CALLED.load(Ordering::SeqCst), 1);
    assert_eq!(DEV_LOG_FN_CALLED.load(Ordering::SeqCst), 1);

    drop(dev);

    LOG_FN_CALLED.store(0, Ordering::SeqCst);
    set_log_priority(old);
    set_log_function(Some(test_logfunc_abort_on_error()));
}

#[test]
fn test_device_init() {
    let _guard = lock();

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, None, MOUSE)
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));

    let mut dev = Evdev::new();
    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { dev.set_fd(uidev.get_fd()) };
    assert!(rc.is_ok(), "Failed to init device: {rc:?}");

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_init_from_fd() {
    let _guard = lock();

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, None, MOUSE)
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { Evdev::new_from_fd(uidev.get_fd()) };
    assert!(rc.is_ok(), "Failed to init device: {:?}", rc.err());

    drop(rc);
    drop(uidev);
}

#[test]
fn test_device_grab() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(MOUSE);

    set_log_function(Some(test_logfunc_ignore_error()));
    let rc = dev.grab(GrabMode(0));
    assert_eq!(rc, Err(Errno::INVAL));
    let rc = dev.grab(GrabMode(1));
    assert_eq!(rc, Err(Errno::INVAL));
    set_log_function(Some(test_logfunc_abort_on_error()));

    let rc = dev.grab(GrabMode::Ungrab);
    assert_eq!(rc, Ok(()));
    let rc = dev.grab(GrabMode::Grab);
    assert_eq!(rc, Ok(()));
    let rc = dev.grab(GrabMode::Grab);
    assert_eq!(rc, Ok(()));
    let rc = dev.grab(GrabMode::Ungrab);
    assert_eq!(rc, Ok(()));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_grab_invalid_fd() {
    let _guard = lock();

    set_log_function(Some(test_logfunc_ignore_error()));

    let mut dev = Evdev::new();
    let rc = dev.grab(GrabMode(0));
    assert_eq!(rc, Err(Errno::BADF));
    drop(dev);

    let (uidev, mut dev) = test_create_device(MOUSE);
    // SAFETY: a negative fd is only stored.
    let _ = unsafe { dev.change_fd(-2) };
    let rc = dev.grab(GrabMode(0));
    assert_eq!(rc, Err(Errno::BADF));

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_grab_change_fd() {
    let _guard = lock();

    let mut dev = Evdev::new();
    dev.set_name("libevdev test device");
    let _ = dev.enable_event_code(EV_REL, REL_X, None);
    let _ = dev.enable_event_code(EV_REL, REL_Y, None);
    let _ = dev.enable_event_code(EV_KEY, BTN_LEFT, None);

    // PORT: libevdev_uinput_create_from_device is SimDevice::create_from_device, the devnode a new client.
    let uidev = SimDevice::create_from_device(&dev);
    drop(dev);

    let dev_fd = uidev.open().expect("open devnode");
    // SAFETY: `dev_fd` stays open until the device switches to the next fd.
    let rc = unsafe { Evdev::new_from_fd(dev_fd.as_raw_fd()) };
    let mut dev = rc.expect("new_from_fd");

    let other_fd = uidev.open().expect("open devnode");
    // SAFETY: `other_fd` outlives `other`.
    let mut other = unsafe { Evdev::new_from_fd(other_fd.as_raw_fd()) }.expect("new_from_fd");

    // check we're getting the events before the grab
    uidev.write_event(EV_REL, REL_X, -1);
    uidev.write_event(EV_SYN, SYN_REPORT, 0);
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.map(|r| r.0), Ok(ReadStatus::Success));
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.map(|r| r.0), Ok(ReadStatus::Success));
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.err(), Some(Errno::AGAIN));

    // no events after the grab
    let rc = dev.grab(GrabMode::Grab);
    assert_eq!(rc, Ok(()));
    uidev.write_event(EV_REL, REL_X, -1);
    uidev.write_event(EV_SYN, SYN_REPORT, 0);
    let rc = dev.grab(GrabMode::Grab);
    assert_eq!(rc, Ok(()));
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.err(), Some(Errno::AGAIN));

    // swapping the fd removes the grab
    drop(dev_fd);
    let dev_fd = uidev.open().expect("open devnode");
    // SAFETY: `dev_fd` outlives `dev`.
    let rc = unsafe { dev.change_fd(dev_fd.as_raw_fd()) };
    assert_eq!(rc, Ok(()));

    // check we're getting the events again
    uidev.write_event(EV_REL, REL_X, -1);
    uidev.write_event(EV_SYN, SYN_REPORT, 0);
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.map(|r| r.0), Ok(ReadStatus::Success));
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.map(|r| r.0), Ok(ReadStatus::Success));
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.err(), Some(Errno::AGAIN));

    // no events after the grab
    let rc = dev.grab(GrabMode::Grab);
    assert_eq!(rc, Ok(()));
    uidev.write_event(EV_REL, REL_X, -1);
    uidev.write_event(EV_SYN, SYN_REPORT, 0);
    let rc = other.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.err(), Some(Errno::AGAIN));

    drop(uidev);
    drop(dev);
    drop(other);
    drop(dev_fd);
    drop(other_fd);
}

#[test]
fn test_set_clock_id() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(MOUSE);

    let rc = dev.set_clock_id(CLOCK_REALTIME);
    assert_eq!(rc, Ok(()));

    let rc = dev.set_clock_id(CLOCK_MONOTONIC);
    assert_eq!(rc, Ok(()));

    let clockid = CLOCK_MONOTONIC_RAW;

    let rc = dev.set_clock_id(clockid);
    assert_eq!(rc, Err(Errno::INVAL));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_set_clock_id_invalid_fd() {
    let _guard = lock();

    set_log_function(Some(test_logfunc_ignore_error()));

    let mut dev = Evdev::new();
    let rc = dev.set_clock_id(CLOCK_MONOTONIC);
    assert_eq!(rc, Err(Errno::BADF));
    drop(dev);

    let (uidev, mut dev) = test_create_device(MOUSE);
    // SAFETY: a negative fd is only stored.
    let _ = unsafe { dev.change_fd(-2) };
    let rc = dev.set_clock_id(CLOCK_MONOTONIC);
    assert_eq!(rc, Err(Errno::BADF));

    drop(dev);
    drop(uidev);
    set_log_function(Some(test_logfunc_abort_on_error()));
}

fn clock_gettime(id: rustix::time::ClockId) -> rustix::time::Timespec {
    rustix::time::clock_gettime(id)
}

#[test]
fn test_clock_id_events() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(MOUSE);

    let fd = uidev.open_devnode();

    // SAFETY: `fd` outlives `dev2`.
    let rc = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) };
    let mut dev2 = rc.unwrap_or_else(|e| panic!("Failed to create second device: {e}"));

    let rc = dev2.set_clock_id(CLOCK_MONOTONIC);
    assert_eq!(rc, Ok(()));

    let t1_real = clock_gettime(rustix::time::ClockId::Realtime);
    let t1_mono = clock_gettime(rustix::time::ClockId::Monotonic);
    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let t2_real = clock_gettime(rustix::time::ClockId::Realtime);
    let t2_mono = clock_gettime(rustix::time::ClockId::Monotonic);

    let (rc, ev1) = dev.next_event(ReadFlag::NORMAL).expect("event");
    assert_eq!(rc, ReadStatus::Success);

    let (rc, ev2) = dev2.next_event(ReadFlag::NORMAL).expect("event");
    assert_eq!(rc, ReadStatus::Success);

    assert_eq!(ev1.type_, ev2.type_);
    assert_eq!(ev1.code, ev2.code);
    assert_eq!(ev1.value, ev2.value);

    let t1 = ev1.input_event_sec * 1000000 + ev1.input_event_usec;
    let t2 = ev2.input_event_sec * 1000000 + ev2.input_event_usec;
    assert_ne!(t1, t2);

    assert!(ev1.input_event_sec >= t1_real.tv_sec);
    assert!(ev1.input_event_usec >= t1_real.tv_nsec / 1000);
    assert!(ev1.input_event_sec <= t2_real.tv_sec);
    assert!(ev1.input_event_usec <= t2_real.tv_nsec / 1000);

    assert!(ev2.input_event_sec >= t1_mono.tv_sec);
    assert!(ev2.input_event_usec >= t1_mono.tv_nsec / 1000);
    assert!(ev2.input_event_sec <= t2_mono.tv_sec);
    assert!(ev2.input_event_usec <= t2_mono.tv_nsec / 1000);

    drop(dev);
    drop(dev2);
    drop(uidev);
    drop(fd);
}
