// Ported from libevdev 1.13.7 (MIT):
//   test/test-uinput.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: libevdev-uinput is not ported; its in-process counterpart is SimDevice::create_from_device. The tests whose substance is the kernel side of the created device run on it; the tests of the uinput fd, of /dev/uinput and of sysfs paths are exclusions.

mod common;

use std::os::fd::AsRawFd;

use common::*;
use hypertk_evdev::*;

#[test]
fn test_uinput_create_device() {
    let _guard = lock();

    let mut dev = Evdev::new();
    dev.set_name(TEST_DEVICE_NAME);
    let _ = dev.enable_event_type(EV_SYN);
    let _ = dev.enable_event_type(EV_REL);
    let _ = dev.enable_event_code(EV_REL, REL_X, None);
    let _ = dev.enable_event_code(EV_REL, REL_Y, None);
    let _ = dev.enable_event_code(EV_REL, REL_MAX, None);

    let uidev = SimDevice::create_from_device(&dev);

    // PORT: libevdev_uinput_get_fd and libevdev_uinput_get_devnode have no counterpart; the devnode is a new client.
    let fd = uidev.open().expect("open devnode");
    // SAFETY: `fd` outlives `dev2`.
    let dev2 = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) }.expect("new_from_fd");

    for type_ in 0..EV_CNT {
        let max = event_type_get_max(type_);
        if max == -1 {
            continue;
        }

        for code in 0..max as u16 {
            assert_eq!(
                dev.has_event_code(type_, code),
                dev2.has_event_code(type_, code)
            );
        }
    }

    drop(dev);
    drop(dev2);
    drop(uidev);
    drop(fd);

    // PORT: the check that the managed uinput fd got closed has no counterpart.
}

#[test]
#[ignore = "libevdev-uinput is not ported: tests libevdev_uinput_create_from_device's EBADF for an invalid uinput fd"]
fn test_uinput_create_device_invalid() {
    // PORT: excluded, libevdev_uinput_create_from_device(dev, -1, ...) is libevdev-uinput itself.
}

#[test]
#[ignore = "needs /dev/uinput itself: creates the device from a caller-opened /dev/uinput fd"]
fn test_uinput_create_device_from_fd() {
    // PORT: excluded, opens /dev/uinput and checks libevdev_uinput_get_fd.
}

#[test]
#[ignore = "libevdev-uinput is not ported: FreeBSD devnode lookup of libevdev_uinput_get_devnode"]
fn test_uinput_check_devnode_bsd() {
    // PORT: excluded, FreeBSD-only check of the uinput devnode.
}

#[test]
#[ignore = "libevdev-uinput is not ported: FreeBSD syspath of libevdev_uinput_get_syspath"]
fn test_uinput_check_syspath_bsd() {
    // PORT: excluded, FreeBSD-only check of the uinput syspath.
}

#[test]
#[ignore = "needs real kernel behavior: the uinput device's sysfs directory under /sys/devices/virtual/input and its ctime"]
fn test_uinput_check_syspath_time() {
    // PORT: excluded, libevdev_uinput_get_syspath of devices created by the kernel's uinput.
}

#[test]
#[ignore = "needs real kernel behavior: the uinput device's sysfs name file under /sys/devices/virtual/input"]
fn test_uinput_check_syspath_name() {
    // PORT: excluded, libevdev_uinput_get_syspath of devices created by the kernel's uinput.
}

#[test]
fn test_uinput_events() {
    let _guard = lock();

    const NEVENTS: usize = 5;
    let events = [
        InputEvent::new(0, 0, EV_REL, REL_X, 1),
        InputEvent::new(0, 0, EV_REL, REL_Y, -1),
        InputEvent::new(0, 0, EV_SYN, SYN_REPORT, 0),
        InputEvent::new(0, 0, EV_KEY, BTN_LEFT, 1),
        InputEvent::new(0, 0, EV_SYN, SYN_REPORT, 0),
    ];

    let mut dev = Evdev::new();
    dev.set_name(TEST_DEVICE_NAME);
    let _ = dev.enable_event_type(EV_SYN);
    let _ = dev.enable_event_type(EV_REL);
    let _ = dev.enable_event_type(EV_KEY);
    let _ = dev.enable_event_code(EV_REL, REL_X, None);
    let _ = dev.enable_event_code(EV_REL, REL_Y, None);
    let _ = dev.enable_event_code(EV_KEY, BTN_LEFT, None);

    let uidev = SimDevice::create_from_device(&dev);

    let fd2 = uidev.open().expect("open devnode");
    // PORT: a simulated node is read in-process, so the raw read(2) of the events goes through an Evdev, set up
    // PORT: before the writes because libevdev's EVIOCGKEY at set-up would flush pending key events.
    // SAFETY: `fd2` outlives `reader`.
    let mut reader = unsafe { Evdev::new_from_fd(fd2.as_raw_fd()) }.expect("new_from_fd");

    for e in &events {
        uidev.write_event(e.type_, e.code, e.value);
    }

    let mut events_read = Vec::new();
    while let Ok((_, e)) = reader.next_event(ReadFlag::NORMAL) {
        events_read.push(e);
    }
    assert_eq!(events_read.len(), NEVENTS);

    for i in 0..NEVENTS {
        assert_eq!(events[i].type_, events_read[i].type_);
        assert_eq!(events[i].code, events_read[i].code);
        assert_eq!(events[i].value, events_read[i].value);
    }

    drop(reader);
    drop(dev);
    drop(uidev);
    drop(fd2);
}

#[test]
fn test_uinput_properties() {
    let _guard = lock();

    let mut dev = Evdev::new();
    dev.set_name(TEST_DEVICE_NAME);
    let _ = dev.enable_event_type(EV_SYN);
    let _ = dev.enable_event_type(EV_REL);
    let _ = dev.enable_event_type(EV_KEY);
    let _ = dev.enable_event_code(EV_REL, REL_X, None);
    let _ = dev.enable_event_code(EV_REL, REL_Y, None);
    let _ = dev.enable_event_code(EV_KEY, BTN_LEFT, None);
    let _ = dev.enable_property(INPUT_PROP_BUTTONPAD);
    let _ = dev.enable_property(INPUT_PROP_MAX);

    let uidev = SimDevice::create_from_device(&dev);

    let fd = uidev.open().expect("open devnode");
    // SAFETY: `fd` outlives `dev2`.
    let dev2 = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) }.expect("new_from_fd");

    assert!(dev2.has_property(INPUT_PROP_BUTTONPAD));
    assert!(dev2.has_property(INPUT_PROP_MAX));

    drop(dev);
    drop(dev2);
    drop(uidev);
    drop(fd);
}
