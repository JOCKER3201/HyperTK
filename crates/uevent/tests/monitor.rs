// HyperTK tests for the clean-room libudev replacement, no upstream
// counterpart: the hotplug monitor fed with synthetic kernel and udev daemon
// messages over a socketpair.

mod common;

use std::os::fd::OwnedFd;

use common::*;
use hypertk_uevent::device::makedev;
use hypertk_uevent::wire::{encode_kernel, encode_udev};
use hypertk_uevent::{Monitor, MonitorSource};
use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, send, socketpair};

fn pair() -> (OwnedFd, OwnedFd) {
    socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap()
}

fn push(fd: &OwnedFd, msg: &[u8]) {
    assert_eq!(send(fd, msg, SendFlags::empty()).unwrap(), msg.len());
}

#[test]
fn monitor_kernel_drm_hotplug() {
    let f = machine("monitor_kernel_drm");
    let udev = f.udev();
    let (rx, tx) = pair();
    let mut mon = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    mon.filter_add_match_subsystem_devtype("drm", None);
    mon.enable_receiving().unwrap();
    assert!(mon.receive_device().is_none());

    // Filtered out: input subsystem.
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", KBD_EVENT),
            ("SUBSYSTEM", "input"),
            ("MAJOR", "13"),
            ("MINOR", "67"),
            ("DEVNAME", "input/event3"),
            ("SEQNUM", "1"),
        ]),
    );
    // Dropped: garbage and a udev-format message on a kernel monitor.
    push(&tx, b"garbage");
    push(
        &tx,
        &encode_udev(&[("ACTION", "add"), ("DEVPATH", CARD0), ("SUBSYSTEM", "drm")]),
    );
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "change"),
            ("DEVPATH", CARD0),
            ("SUBSYSTEM", "drm"),
            ("HOTPLUG", "1"),
            ("CONNECTOR", "77"),
            ("PROPERTY", "5"),
            ("DEVNAME", "dri/card0"),
            ("DEVTYPE", "drm_minor"),
            ("SEQNUM", "4242"),
            ("MAJOR", "226"),
            ("MINOR", "0"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.action(), Some("change"));
    assert_eq!(dev.sysname(), "card0");
    assert_eq!(dev.subsystem(), Some("drm"));
    assert_eq!(dev.devtype(), Some("drm_minor"));
    assert_eq!(dev.devnum(), makedev(226, 0));
    assert_eq!(dev.seqnum(), 4242);
    assert_eq!(
        dev.devnode(),
        Some(f.dev.join("dri/card0").to_str().unwrap())
    );
    assert_eq!(dev.property_value("HOTPLUG"), Some("1"));
    assert_eq!(
        dev.property_value("CONNECTOR")
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        77
    );
    assert_eq!(dev.property_value("PROPERTY"), Some("5"));
    assert_eq!(dev.property_value("LEASE"), None);
    assert!(dev.is_initialized());
    assert_eq!(
        dev.parent_with_subsystem_devtype("pci", None)
            .unwrap()
            .sysattr_value("boot_vga")
            .as_deref(),
        Some("1")
    );
    assert!(mon.receive_device().is_none());

    // A removal of a device that no longer exists in sysfs.
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "remove"),
            ("DEVPATH", "/devices/virtual/drm/card7"),
            ("SUBSYSTEM", "drm"),
            ("DEVNAME", "dri/card7"),
            ("MAJOR", "226"),
            ("MINOR", "7"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.action(), Some("remove"));
    assert_eq!(dev.sysname(), "card7");
    assert_eq!(dev.devnum(), makedev(226, 7));
    assert!(dev.parent().is_none());
}

#[test]
fn monitor_kernel_input_gets_classification_without_daemon() {
    let f = machine("monitor_kernel_input");
    let udev = f.udev();
    let (rx, tx) = pair();
    let mut mon = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    mon.filter_add_match_subsystem_devtype("input", None);
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", TP_EVENT),
            ("SUBSYSTEM", "input"),
            ("MAJOR", "13"),
            ("MINOR", "69"),
            ("DEVNAME", "input/event5"),
            ("SEQNUM", "9"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.property_value("ID_INPUT"), Some("1"));
    assert_eq!(dev.property_value("ID_INPUT_TOUCHPAD"), Some("1"));
    assert_eq!(dev.seat(), "seat0");
    // Kernel properties win over computed ones.
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", MOUSE_EVENT),
            ("SUBSYSTEM", "input"),
            ("ID_INPUT_MOUSE", "0"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.property_value("ID_INPUT_MOUSE"), Some("0"));
    mon.filter_remove();
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "bind"),
            ("DEVPATH", GPU0),
            ("SUBSYSTEM", "pci"),
            ("DRIVER", "i915"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.action(), Some("bind"));
    assert_eq!(dev.driver(), Some("i915"));
    assert_eq!(dev.property_value("ID_INPUT"), None);
}

#[test]
fn monitor_udev_messages() {
    let f = machine("monitor_udev");
    f.start_daemon();
    let udev = f.udev();
    let (rx, tx) = pair();
    let mut mon = Monitor::from_fd(&udev, rx, MonitorSource::Udev);
    mon.filter_add_match_subsystem_devtype("input", None);
    mon.filter_add_match_tag("seat");
    let node = f.dev.join("input/event3");
    let node = node.to_str().unwrap();
    // Kernel-format messages are ignored on a udev monitor.
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", KBD_EVENT),
            ("SUBSYSTEM", "input"),
        ]),
    );
    // Untagged: filtered out by the tag filter.
    push(
        &tx,
        &encode_udev(&[
            ("ACTION", "add"),
            ("DEVPATH", KBD_INPUT),
            ("SUBSYSTEM", "input"),
            ("ID_INPUT", "1"),
        ]),
    );
    push(
        &tx,
        &encode_udev(&[
            ("ACTION", "add"),
            ("DEVPATH", KBD_EVENT),
            ("SUBSYSTEM", "input"),
            ("DEVNAME", node),
            ("MAJOR", "13"),
            ("MINOR", "67"),
            ("SEQNUM", "77"),
            ("ID_INPUT", "1"),
            ("ID_INPUT_KEYBOARD", "1"),
            ("ID_PATH", "platform-i8042-serio-0"),
            ("ID_SEAT", "seat2"),
            ("TAGS", ":seat:uaccess:"),
            ("USEC_INITIALIZED", "1000"),
        ]),
    );
    let dev = mon.receive_device().unwrap();
    assert_eq!(dev.action(), Some("add"));
    assert_eq!(dev.devnode(), Some(node));
    assert_eq!(dev.seat(), "seat2");
    assert_eq!(
        dev.property_value("ID_PATH"),
        Some("platform-i8042-serio-0")
    );
    assert_eq!(dev.tags(), vec!["seat", "uaccess"]);
    assert!(dev.is_initialized());
    assert_eq!(dev.seqnum(), 77);
    assert!(mon.receive_device().is_none());
}

#[test]
fn monitor_rejects_bad_devpaths() {
    let f = machine("monitor_bad_devpath");
    let udev = f.udev();
    let (rx, tx) = pair();
    let mon = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", "/devices/../../etc"),
            ("SUBSYSTEM", "drm"),
        ]),
    );
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", "devices/x"),
            ("SUBSYSTEM", "drm"),
        ]),
    );
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", "/devices/x/"),
            ("SUBSYSTEM", "drm"),
        ]),
    );
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", "/devices//x"),
            ("SUBSYSTEM", "drm"),
        ]),
    );
    push(
        &tx,
        &encode_kernel(&[
            ("ACTION", "add"),
            ("DEVPATH", "/devices/x/.."),
            ("SUBSYSTEM", "drm"),
        ]),
    );
    assert!(mon.receive_device().is_none());
}

#[test]
fn monitor_survives_hostile_messages() {
    let f = machine("monitor_hostile");
    let udev = f.udev();

    // Daemon format: truncated headers, offsets and lengths that point outside
    // the message or into the header, no payload at all.
    let (rx, tx) = pair();
    let mon = Monitor::from_fd(&udev, rx, MonitorSource::Udev);
    let msg = encode_udev(&[("ACTION", "add"), ("DEVPATH", CARD0), ("SUBSYSTEM", "drm")]);
    push(&tx, &msg[..39]);
    let mut bad_len = msg.clone();
    bad_len[20..24].copy_from_slice(&u32::MAX.to_ne_bytes());
    push(&tx, &bad_len);
    let mut bad_offset = msg.clone();
    bad_offset[16..20].copy_from_slice(&u32::MAX.to_ne_bytes());
    push(&tx, &bad_offset);
    let mut before_header = msg.clone();
    before_header[16..20].copy_from_slice(&4u32.to_ne_bytes());
    push(&tx, &before_header);
    push(&tx, &[0u8; 64]);
    assert!(mon.receive_device().is_none());
    // A good message after the junk still arrives.
    push(&tx, &msg);
    assert_eq!(mon.receive_device().unwrap().sysname(), "card0");

    // Kernel format: no terminator, no payload, bad UTF-8, empty key.
    let (rx, tx) = pair();
    let mon = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    push(&tx, b"add@");
    push(&tx, b"add@/devices/x");
    push(
        &tx,
        b"@/devices/x\0ACTION=\0DEVPATH=/devices/x\0SUBSYSTEM=drm\0",
    );
    push(
        &tx,
        b"add@/devices/\xff\xfe\0ACTION=add\0DEVPATH=/devices/\xff\xfe\0SUBSYSTEM=drm\0",
    );
    push(&tx, b"add@/devices/x\0=1\0ACTION=add\0DEVPATH=/devices/x\0");
    assert!(mon.receive_device().is_none());
}

#[test]
fn monitor_closed_peer_returns_none() {
    let f = Fixture::new("monitor_closed");
    let (rx, tx) = pair();
    let mon = Monitor::from_fd(&f.udev(), rx, MonitorSource::Kernel);
    drop(tx);
    assert!(mon.receive_device().is_none());
}

#[test]
fn monitor_rejects_unknown_netlink_name() {
    let f = Fixture::new("monitor_name");
    assert!(Monitor::new_from_netlink(&f.udev(), "bogus").is_err());
}
