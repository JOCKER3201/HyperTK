// Ported from libevdev 1.13.7 (MIT):
//   test/test-kernel.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: uinput devices are hypertk-evdev SimDevices; ioctl(fd, EVIOCREVOKE, arg) on a simulated client is `simulated::revoke(fd, arg)`.

mod common;

use std::os::fd::AsRawFd;

use common::*;
use hypertk_evdev::simulated::revoke;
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
fn test_revoke() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(MOUSE);

    let fd = uidev.open_devnode();
    // SAFETY: `fd` outlives `dev2`.
    let rc = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) };
    let mut dev2 = rc.unwrap_or_else(|e| panic!("Failed to create second device: {e}"));

    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    for _ in 0..2 {
        let (rc, ev1) = dev.next_event(ReadFlag::NORMAL).expect("event");
        assert_eq!(rc, ReadStatus::Success);

        let (rc, ev2) = dev2.next_event(ReadFlag::NORMAL).expect("event");
        assert_eq!(rc, ReadStatus::Success);

        assert_eq!(ev1.type_, ev2.type_);
        assert_eq!(ev1.code, ev2.code);
        assert_eq!(ev1.value, ev2.value);
    }

    // revoke first device, expect it closed, second device still open
    let dev_fd = dev.get_fd();
    assert!(dev_fd >= 0);
    let rc = revoke(borrow(dev_fd), 0);
    assert!(rc.is_ok(), "Failed to revoke device: {rc:?}");

    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    let rc = dev.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.err(), Some(Errno::NODEV));

    let rc = dev2.next_event(ReadFlag::NORMAL);
    assert_eq!(rc.map(|r| r.0), Ok(ReadStatus::Success));

    drop(uidev);
    drop(dev);
    drop(dev2);
    drop(fd);
}

#[test]
fn test_revoke_invalid() {
    let _guard = lock();

    let (uidev, dev) = test_create_device(MOUSE);

    let dev_fd = dev.get_fd();
    assert!(dev_fd >= 0);
    // ioctl requires 0 as value
    let rc = revoke(borrow(dev_fd), 1);
    assert_eq!(rc, Err(Errno::INVAL));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_revoke_fail_after() {
    let _guard = lock();

    let (uidev, dev) = test_create_device(MOUSE);

    let fd = uidev.open_devnode();

    let rc = revoke(borrow(fd.as_raw_fd()), 0);
    assert!(rc.is_ok(), "Failed to revoke device: {rc:?}");

    // SAFETY: `fd` outlives the call.
    let rc = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) };
    assert_eq!(rc.err(), Some(Errno::NODEV));

    drop(uidev);
    drop(dev);
    drop(fd);
}
