// HyperTK tests for the clean-room libudev replacement, no upstream
// counterpart: enumeration and device queries on sysfs fixture trees, with
// and without a udev daemon database.

mod common;

use common::*;
use hypertk_uevent::device::makedev;
use hypertk_uevent::{Device, Enumerate};

fn names(e: &Enumerate) -> Vec<String> {
    e.list_entries()
        .iter()
        .map(|l| l.name().rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[test]
fn enumerate_drm_cards_like_aquamarine() {
    let f = machine("enumerate_drm_cards");
    let udev = f.udev();
    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("drm");
    e.add_match_property("DEVTYPE", "drm_minor");
    e.add_match_sysname("card[0-9]*");
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["card0", "card1"]);
    assert!(e.list_entries().iter().all(|l| l.value().is_none()));
    assert_eq!(e.devices().len(), 2);
}

#[test]
fn enumerate_subsystem_and_negations() {
    let f = machine("enumerate_subsystem");
    let udev = f.udev();
    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("drm");
    e.scan_devices().unwrap();
    assert_eq!(
        names(&e),
        vec!["card0", "card0-DP-1", "renderD128", "card1", "renderD129"]
    );

    let mut e = Enumerate::new(&udev);
    e.add_nomatch_subsystem("input");
    e.add_nomatch_subsystem("drm");
    e.add_nomatch_subsystem("serio");
    e.add_nomatch_subsystem("platform");
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["0000:00:02.0", "0000:01:00.0"]);

    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("pci");
    e.add_match_sysattr("boot_vga", Some("1"));
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["0000:00:02.0"]);

    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("pci");
    e.add_nomatch_sysattr("boot_vga", Some("1"));
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["0000:01:00.0"]);
}

#[test]
fn enumerate_match_parent() {
    let f = machine("enumerate_parent");
    let udev = f.udev();
    let gpu = Device::new_from_syspath(&udev, f.path(GPU0)).unwrap();
    let mut e = Enumerate::new(&udev);
    e.add_match_parent(&gpu);
    e.scan_devices().unwrap();
    assert_eq!(
        names(&e),
        vec!["0000:00:02.0", "card0", "card0-DP-1", "renderD128"]
    );
    let mut e = Enumerate::new(&udev);
    e.add_match_parent(&gpu);
    e.add_match_subsystem("drm");
    e.add_match_sysname("render*");
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["renderD128"]);
}

#[test]
fn enumerate_fails_without_sysfs() {
    let f = Fixture::new("enumerate_no_sysfs");
    std::fs::remove_dir_all(&f.sys).unwrap();
    let mut e = Enumerate::new(&f.udev());
    assert!(e.scan_devices().is_err());
}

#[test]
fn device_drm_card_getters() {
    let f = machine("device_getters");
    let udev = f.udev();
    // Through the class symlink, as enumeration hands out canonical paths.
    let card = Device::new_from_syspath(&udev, f.sys.join("class/drm/card0")).unwrap();
    assert_eq!(
        card.syspath(),
        f.path(CARD0).canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(card.devpath(), CARD0);
    assert_eq!(card.sysname(), "card0");
    assert_eq!(card.sysnum(), Some("0"));
    assert_eq!(card.subsystem(), Some("drm"));
    assert_eq!(card.devtype(), Some("drm_minor"));
    let node = f.dev.join("dri/card0");
    assert_eq!(card.devnode(), Some(node.to_str().unwrap()));
    assert_eq!(card.devnum(), makedev(226, 0));
    assert_eq!(card.action(), None);
    assert_eq!(card.property_value("DEVNAME"), Some(node.to_str().unwrap()));
    assert_eq!(card.property_value("SUBSYSTEM"), Some("drm"));
    assert_eq!(card.property_value("DEVPATH"), Some(CARD0));
    assert_eq!(card.property_value("MAJOR"), Some("226"));
    assert!(
        card.properties_list_entry()
            .iter()
            .any(|e| e.name() == "DEVTYPE" && e.value() == Some("drm_minor"))
    );
    assert_eq!(card.seat(), "seat0");
    assert_eq!(card.property_value("ID_SEAT"), None);
    assert!(card.is_initialized());
    assert!(card.tags().is_empty());

    let connector = Device::new_from_syspath(&udev, f.path(CONNECTOR)).unwrap();
    assert_eq!(connector.devnode(), None);
    assert_eq!(connector.devnum(), makedev(0, 0));
    assert_eq!(connector.sysnum(), Some("1"));
    assert_eq!(
        connector.sysattr_value("status").as_deref(),
        Some("connected")
    );
    assert_eq!(connector.parent().unwrap().sysname(), "card0");
}

#[test]
fn device_parent_pci_and_attributes() {
    let f = machine("device_parent_pci");
    let udev = f.udev();
    let card = Device::new_from_syspath(&udev, f.path(CARD0)).unwrap();
    let pci = card.parent_with_subsystem_devtype("pci", None).unwrap();
    assert_eq!(pci.sysname(), "0000:00:02.0");
    assert_eq!(pci.sysattr_value("boot_vga").as_deref(), Some("1"));
    assert_eq!(pci.driver(), Some("i915"));
    assert_eq!(pci.sysattr_value("driver").as_deref(), Some("i915"));
    assert_eq!(pci.sysattr_value("subsystem").as_deref(), Some("pci"));
    assert_eq!(pci.sysattr_value("missing"), None);
    assert_eq!(pci.sysattr_value("../boot_vga"), None);
    assert_eq!(pci.sysattr_value("drm"), None);
    assert_eq!(pci.sysnum(), Some("0"));
    // The host bridge has no subsystem; its parent is none (/sys/devices is not a device).
    let bridge = pci.parent().unwrap();
    assert_eq!(bridge.sysname(), "pci0000:00");
    assert_eq!(bridge.subsystem(), None);
    assert!(bridge.parent().is_none());
    assert!(card.parent_with_subsystem_devtype("usb", None).is_none());
    assert!(
        card.parent_with_subsystem_devtype("pci", Some("nope"))
            .is_none()
    );
}

#[test]
fn device_render_node_shares_parent() {
    // The resolveMatchingRenderNode pattern: a render node whose parent
    // syspath equals the card's parent syspath.
    let f = machine("device_render_node");
    let udev = f.udev();
    let card = Device::new_from_syspath(&udev, f.path(CARD0)).unwrap();
    let parent = card.parent().unwrap();
    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("drm");
    e.scan_devices().unwrap();
    let mut found = Vec::new();
    for entry in e.list_entries() {
        let dev = Device::new_from_syspath(&udev, entry.name()).unwrap();
        let (Some(node), Some(devtype)) = (dev.devnode(), dev.devtype()) else {
            continue;
        };
        if devtype != "drm_minor" || !node.contains("renderD") {
            continue;
        }
        if dev
            .parent()
            .is_some_and(|p| p.syspath() == parent.syspath())
        {
            found.push(dev.sysname().to_owned());
        }
    }
    assert_eq!(found, vec!["renderD128"]);
}

#[test]
fn device_lookup_by_devnum_and_name() {
    let f = machine("device_lookup");
    let udev = f.udev();
    let dev = Device::new_from_devnum(&udev, 'c', makedev(226, 128)).unwrap();
    assert_eq!(dev.sysname(), "renderD128");
    assert!(Device::new_from_devnum(&udev, 'b', makedev(226, 128)).is_err());
    assert!(Device::new_from_devnum(&udev, 'x', makedev(226, 128)).is_err());
    let dev = Device::new_from_subsystem_sysname(&udev, "drm", "card1").unwrap();
    assert_eq!(dev.devpath(), CARD1);
    let dev = Device::new_from_subsystem_sysname(&udev, "pci", "0000:01:00.0").unwrap();
    assert_eq!(dev.driver(), Some("amdgpu"));
    assert!(Device::new_from_subsystem_sysname(&udev, "drm", "card9").is_err());
}

#[test]
fn device_rejects_paths_outside_sysfs() {
    let f = machine("device_outside");
    let udev = f.udev();
    assert!(Device::new_from_syspath(&udev, &f.dev).is_err());
    assert!(Device::new_from_syspath(&udev, &f.sys).is_err());
    assert!(Device::new_from_syspath(&udev, f.sys.join("devices")).is_err());
    assert!(Device::new_from_syspath(&udev, f.sys.join("nonexistent")).is_err());
}

#[test]
fn device_sysattr_cannot_leave_the_device_directory() {
    let f = machine("device_sysattr_escape");
    let udev = f.udev();
    let card = Device::new_from_syspath(&udev, f.sys.join("class/drm/card0")).unwrap();
    let outside = f.dev.join("secret");
    std::fs::write(&outside, "secret\n").unwrap();
    // An absolute name would replace the device path; `..` would climb out of it.
    assert_eq!(card.sysattr_value(outside.to_str().unwrap()), None);
    assert_eq!(card.sysattr_value("../../../uevent"), None);
    assert_eq!(card.sysattr_value(""), None);
}

#[test]
fn device_input_classification_without_daemon() {
    let f = machine("device_input_no_daemon");
    let udev = f.udev();
    assert!(!udev.daemon_running());
    let kbd = Device::new_from_devnum(&udev, 'c', makedev(13, 67)).unwrap();
    assert_eq!(kbd.subsystem(), Some("input"));
    assert_eq!(kbd.property_value("ID_INPUT"), Some("1"));
    assert_eq!(kbd.property_value("ID_INPUT_KEY"), Some("1"));
    assert_eq!(kbd.property_value("ID_INPUT_KEYBOARD"), Some("1"));
    assert_eq!(kbd.property_value("ID_INPUT_MOUSE"), None);
    assert!(kbd.is_initialized());
    assert_eq!(kbd.seat(), "seat0");
    // The inputN device carries the same classification.
    let parent = kbd.parent().unwrap();
    assert_eq!(parent.sysname(), "input3");
    assert_eq!(parent.property_value("ID_INPUT_KEYBOARD"), Some("1"));

    let tp = Device::new_from_syspath(&udev, f.path(TP_EVENT)).unwrap();
    assert_eq!(tp.property_value("ID_INPUT_TOUCHPAD"), Some("1"));
    assert_eq!(tp.property_value("ID_INPUT_KEYBOARD"), None);
    let mouse = Device::new_from_syspath(&udev, f.path(MOUSE_EVENT)).unwrap();
    assert_eq!(mouse.property_value("ID_INPUT_MOUSE"), Some("1"));
    assert_eq!(mouse.property_value("ID_INPUT_TOUCHPAD"), None);

    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("input");
    e.add_match_sysname("event*");
    e.add_match_property("ID_INPUT_KEYBOARD", "1");
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["event3"]);
    // DRM devices get no input properties.
    let card = Device::new_from_syspath(&udev, f.path(CARD0)).unwrap();
    assert_eq!(card.property_value("ID_INPUT"), None);
}

#[test]
fn device_properties_from_daemon_database() {
    let f = machine("device_daemon_db");
    f.start_daemon();
    f.db(
        "c13:67",
        "S:input/by-path/platform-i8042-serio-0-event-kbd\nI:1000\nE:ID_INPUT=1\nE:ID_INPUT_KEY=1\nE:ID_PATH=platform-i8042-serio-0\nE:ID_SEAT=seat1\nG:seat\nG:uaccess\nQ:seat\n",
    );
    f.db("c226:0", "I:1000\nG:seat\nG:master-of-seat\n");
    f.db(
        "+pci:0000:00:02.0",
        "I:1000\nE:ID_PCI_CLASS_FROM_DATABASE=Display controller\n",
    );
    let udev = f.udev();
    assert!(udev.daemon_running());

    let kbd = Device::new_from_devnum(&udev, 'c', makedev(13, 67)).unwrap();
    assert_eq!(kbd.seat(), "seat1");
    assert_eq!(
        kbd.property_value("ID_PATH"),
        Some("platform-i8042-serio-0")
    );
    // With a daemon, properties come from its database only.
    assert_eq!(kbd.property_value("ID_INPUT_KEYBOARD"), None);
    assert_eq!(kbd.tags(), vec!["seat", "uaccess"]);
    assert!(kbd.has_tag("uaccess"));
    assert!(!kbd.has_tag("ua"));
    assert_eq!(kbd.property_value("CURRENT_TAGS"), Some(":seat:"));
    let link = f.dev.join("input/by-path/platform-i8042-serio-0-event-kbd");
    assert_eq!(kbd.devlinks(), vec![link.to_str().unwrap()]);
    assert!(kbd.is_initialized());

    let pci = Device::new_from_syspath(&udev, f.path(GPU0)).unwrap();
    assert_eq!(
        pci.property_value("ID_PCI_CLASS_FROM_DATABASE"),
        Some("Display controller")
    );

    // card1 has no record yet: not initialized, filtered by add_match_is_initialized.
    let card1 = Device::new_from_syspath(&udev, f.path(CARD1)).unwrap();
    assert!(!card1.is_initialized());
    assert_eq!(card1.seat(), "seat0");
    let mut e = Enumerate::new(&udev);
    e.add_match_subsystem("drm");
    e.add_match_sysname("card[0-9]*");
    e.add_match_is_initialized();
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["card0"]);
    let mut e = Enumerate::new(&udev);
    e.add_match_tag("master-of-seat");
    e.scan_devices().unwrap();
    assert_eq!(names(&e), vec!["card0"]);
}

/// Adds an input device with an event node below `/devices/virtual/input` and returns the event node.
fn add_input_device(f: &Fixture, n: u32, bits: [&[usize]; 6]) -> String {
    let input = format!("/devices/virtual/input/input{n}");
    let event = format!("{input}/event{n}");
    f.device(
        &input,
        "input",
        false,
        &format!("NAME=\"test device {n}\"\n"),
    );
    f.capabilities(&input, bits);
    f.device(
        &event,
        "input",
        false,
        &format!("MAJOR=13\nMINOR={}\nDEVNAME=input/event{n}\n", 64 + n),
    );
    event
}

#[test]
fn device_input_classification_of_special_devices() {
    let f = machine("device_input_special");
    let udev = f.udev();
    let classes = |event: &str| -> Vec<String> {
        let dev = Device::new_from_syspath(&udev, f.path(event)).unwrap();
        let mut v: Vec<String> = dev
            .properties()
            .keys()
            .filter(|k| k.starts_with("ID_INPUT"))
            .cloned()
            .collect();
        v.sort();
        v
    };
    // Mouse buttons and a tablet-mode switch, no axes: a button-only pointer device and a switch.
    let sw = add_input_device(&f, 20, [&[0, 1, 5], &[0x110, 0x111], &[], &[], &[1], &[]]);
    assert_eq!(
        classes(&sw),
        vec!["ID_INPUT", "ID_INPUT_MOUSE", "ID_INPUT_SWITCH"]
    );
    // A keyboard's second interface with a numbered button and multitouch axes but no touch: still a keyboard.
    let mut keys: Vec<usize> = (1..=57).collect();
    keys.push(0x100);
    let razer = add_input_device(
        &f,
        21,
        [&[0, 1, 3], &keys, &[], &[0x28, 0x2f, 0x35, 0x36], &[], &[]],
    );
    assert_eq!(
        classes(&razer),
        vec!["ID_INPUT", "ID_INPUT_KEY", "ID_INPUT_KEYBOARD"]
    );
    // A tablet pad: numbered buttons and the stylus marker, position axes, a ring.
    let pad = add_input_device(
        &f,
        22,
        [
            &[0, 1, 3],
            &[0x100, 0x101, 0x102, 0x14b],
            &[],
            &[0, 1, 8, 0x28],
            &[],
            &[],
        ],
    );
    assert_eq!(
        classes(&pad),
        vec!["ID_INPUT", "ID_INPUT_TABLET", "ID_INPUT_TABLET_PAD"]
    );
    // A pen: tools, touch and stylus buttons.
    let pen = add_input_device(
        &f,
        23,
        [
            &[0, 1, 3],
            &[0x140, 0x141, 0x14a, 0x14b, 0x14c],
            &[],
            &[0, 1, 0x18],
            &[],
            &[],
        ],
    );
    assert_eq!(classes(&pen), vec!["ID_INPUT", "ID_INPUT_TABLET"]);
    // A trackball looks like a mouse: nothing in the capabilities says otherwise (ID_INPUT_TRACKBALL comes from data).
    let ball = add_input_device(
        &f,
        24,
        [
            &[0, 1, 2],
            &[0x110, 0x111, 0x112, 0x113, 0x114],
            &[0, 1],
            &[],
            &[],
            &[],
        ],
    );
    assert_eq!(classes(&ball), vec!["ID_INPUT", "ID_INPUT_MOUSE"]);
}

#[test]
fn device_trackball_property_comes_from_the_database() {
    let f = machine("device_trackball_db");
    f.start_daemon();
    // c13:70 is the mouse of the fixture machine; hwdb data tags it as a trackball.
    f.db(
        "c13:70",
        "I:1000\nE:ID_INPUT=1\nE:ID_INPUT_MOUSE=1\nE:ID_INPUT_TRACKBALL=1\n",
    );
    let udev = f.udev();
    let ball = Device::new_from_syspath(&udev, f.path(MOUSE_EVENT)).unwrap();
    assert_eq!(ball.property_value("ID_INPUT_TRACKBALL"), Some("1"));
    // Without the daemon the capabilities alone never say trackball.
    let f = machine("device_trackball_nodb");
    let udev = f.udev();
    let mouse = Device::new_from_syspath(&udev, f.path(MOUSE_EVENT)).unwrap();
    assert_eq!(mouse.property_value("ID_INPUT_MOUSE"), Some("1"));
    assert_eq!(mouse.property_value("ID_INPUT_TRACKBALL"), None);
}
