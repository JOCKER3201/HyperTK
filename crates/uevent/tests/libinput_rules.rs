// HyperTK tests for the port of libinput's udev/ directory (libinput-device-group, libinput-fuzz-extract,
// libinput-fuzz-to-zero and their two rules files), on sysfs fixture trees and in-process simulated devices.
// libinput 1.31.3 has no tests for these programs; the cases follow the C code and the device group examples in
// its comments.

mod common;

use std::os::fd::OwnedFd;

use common::*;
use hypertk_evdev::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, CodeData,
    EV_ABS, EV_KEY, Evdev, InputAbsinfo, SimDevice,
};
use hypertk_uevent::libinput_rules::{
    device_group, device_group_rule_matches, fuzz_extract, fuzz_override_rule_matches,
    fuzz_to_zero, handle_absfuzz, handle_evdev_abs, reset_absfuzz_to_zero,
};
use hypertk_uevent::wire::encode_kernel;
use hypertk_uevent::{Device, Monitor, MonitorSource};
use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, send, socketpair};

const PEN_CAPS: [&[usize]; 6] = [
    &[0, 1, 3],
    &[0x140, 0x141, 0x14a, 0x14b, 0x14c],
    &[],
    &[0, 1, 0x18],
    &[],
    &[],
];
const PAD_CAPS: [&[usize]; 6] = [
    &[0, 1, 3],
    &[0x100, 0x101, 0x102, 0x14b],
    &[],
    &[0, 1, 8, 0x28],
    &[],
    &[],
];

/// An input device `inputN` with `phys` and `PRODUCT` and its event node below `/devices/virtual/input/<name>`.
/// Returns the syspath of the event node.
fn add_node(
    f: &Fixture,
    parent: &str,
    n: u32,
    phys: Option<&str>,
    product: Option<&str>,
    bits: [&[usize]; 6],
) -> String {
    let input = format!("{parent}/input{n}");
    let event = format!("{input}/event{n}");
    let mut uevent = format!("NAME=\"test device {n}\"\n");
    if let Some(product) = product {
        uevent.push_str(&format!("PRODUCT={product}\n"));
    }
    f.device(&input, "input", false, &uevent);
    f.capabilities(&input, bits);
    if let Some(phys) = phys {
        f.attr(&input, "phys", &format!("{phys}\n"));
    }
    f.device(
        &event,
        "input",
        false,
        &format!("MAJOR=13\nMINOR={}\nDEVNAME=input/event{n}\n", 64 + n),
    );
    event
}

fn open(f: &Fixture, event: &str) -> Device {
    Device::new_from_syspath(&f.udev(), f.path(event)).unwrap()
}

fn group_of(f: &Fixture, event: &str) -> Option<String> {
    open(f, event)
        .property_value("LIBINPUT_DEVICE_GROUP")
        .map(str::to_owned)
}

const USB: &str = "/devices/pci0000:00/0000:00:14.0/usb1/1-1";

#[test]
fn device_group_pairs_the_nodes_of_one_tablet() {
    let f = machine("rules_group_tablet");
    f.plain(USB, "");
    let pen = add_node(
        &f,
        USB,
        10,
        Some("usb-0000:00:14.0-1/input0"),
        Some("3/56a/357/111"),
        PEN_CAPS,
    );
    let pad = add_node(
        &f,
        USB,
        11,
        Some("usb-0000:00:14.0-1/input1"),
        Some("3/56a/357/111"),
        PAD_CAPS,
    );
    assert_eq!(
        group_of(&f, &pen).as_deref(),
        Some("3/56a/357:usb-0000:00:14.0-1")
    );
    assert_eq!(group_of(&f, &pad), group_of(&f, &pen));
    assert_eq!(
        device_group(&open(&f, &pad)).as_deref(),
        Some("3/56a/357:usb-0000:00:14.0-1")
    );

    // Another tablet is another group.
    let other = add_node(
        &f,
        USB,
        12,
        Some("usb-0000:00:14.0-2/input0"),
        Some("3/56a/357/111"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &other).as_deref(),
        Some("3/56a/357:usb-0000:00:14.0-2")
    );
}

#[test]
fn device_group_cuts_the_port_suffix_of_the_cintiq() {
    // Cintiq 22HD Touch has usb-...-6.3.1/input0 for the touch and usb-...-6.3.0/input0 for the pen.
    let f = machine("rules_group_cintiq");
    f.plain(USB, "");
    let touch = add_node(
        &f,
        USB,
        10,
        Some("usb-0000:00:14.0-6.3.1/input0"),
        Some("3/56a/f6/100"),
        PEN_CAPS,
    );
    let pen = add_node(
        &f,
        USB,
        11,
        Some("usb-0000:00:14.0-6.3.0/input0"),
        Some("3/56a/f6/100"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &touch).as_deref(),
        Some("3/56a/f6:usb-0000:00:14.0-6.3")
    );
    assert_eq!(group_of(&f, &pen), group_of(&f, &touch));
    // Without a dash after the bus address the dot of the address itself is cut.
    let tablet = add_node(
        &f,
        USB,
        12,
        Some("usb-0000:00:14.0/input0"),
        Some("3/56a/f6/100"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &tablet).as_deref(),
        Some("3/56a/f6:usb-0000:00:14")
    );
}

#[test]
fn device_group_without_a_usable_product() {
    let f = machine("rules_group_product");
    f.plain(USB, "");
    // No PRODUCT: sscanf of the default "00/00/00/00" converts four fields.
    let none = add_node(&f, USB, 10, Some("isa0060/serio1/input0"), None, PEN_CAPS);
    assert_eq!(group_of(&f, &none).as_deref(), Some("0/0/0:isa0060/serio1"));
    // A PRODUCT sscanf cannot convert is used as it is.
    let bad = add_node(
        &f,
        USB,
        11,
        Some("isa0060/serio2/input0"),
        Some("gibberish"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &bad).as_deref(),
        Some("gibberish:isa0060/serio2")
    );
    let short = add_node(
        &f,
        USB,
        12,
        Some("isa0060/serio3/input0"),
        Some("3/56a/357"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &short).as_deref(),
        Some("3/56a/357:isa0060/serio3")
    );
    // The numbers are printed without leading zeros or the 0x prefix.
    let padded = add_node(
        &f,
        USB,
        13,
        Some("isa0060/serio4/input0"),
        Some("0003/056A/0357/0111"),
        PEN_CAPS,
    );
    assert_eq!(
        group_of(&f, &padded).as_deref(),
        Some("3/56a/357:isa0060/serio4")
    );
}

#[test]
fn device_group_sanitizes_phys() {
    let f = machine("rules_group_sanitize");
    f.plain(USB, "");
    let odd = add_node(
        &f,
        USB,
        10,
        Some("usb-%s\u{1}/input0"),
        Some("3/1/2/3"),
        PEN_CAPS,
    );
    assert_eq!(group_of(&f, &odd).as_deref(), Some("3/1/2:usb-%%s?"));
}

#[test]
fn device_group_needs_a_phys() {
    let f = machine("rules_group_nophys");
    f.plain(USB, "");
    // Neither the node nor an ancestor has a phys: the rule does not run.
    let none = add_node(&f, USB, 10, None, Some("3/1/2/3"), PEN_CAPS);
    assert_eq!(group_of(&f, &none), None);
    assert!(!device_group_rule_matches(&open(&f, &none)));
    assert_eq!(device_group(&open(&f, &none)), None);
    // An empty phys does not match "?*".
    let empty = add_node(&f, USB, 11, Some(""), Some("3/1/2/3"), PEN_CAPS);
    assert_eq!(group_of(&f, &empty), None);
    assert!(!device_group_rule_matches(&open(&f, &empty)));
    // The fixture machine's keyboard has PHYS in its environment but no phys attribute file.
    assert_eq!(group_of(&f, KBD_EVENT), None);
}

#[test]
fn device_group_finds_the_phys_on_an_ancestor() {
    let f = machine("rules_group_ancestor");
    f.plain(USB, "PRODUCT=3/1/2/3\n");
    f.attr(USB, "phys", "usb-ancestor/input0\n");
    // The input node has no phys: the parent's decides, with the parent's PRODUCT.
    let event = add_node(&f, USB, 10, None, Some("9/9/9/9"), PEN_CAPS);
    assert!(device_group_rule_matches(&open(&f, &event)));
    assert_eq!(group_of(&f, &event).as_deref(), Some("3/1/2:usb-ancestor"));
}

#[test]
fn device_group_rule_is_limited_to_event_nodes_and_not_removals() {
    let f = machine("rules_group_gate");
    f.plain(USB, "");
    let event = add_node(
        &f,
        USB,
        10,
        Some("usb-0000:00:14.0-1/input0"),
        Some("3/56a/357/111"),
        PEN_CAPS,
    );
    // The inputN device is not an event node.
    let input = Device::new_from_syspath(&f.udev(), f.path(&event))
        .unwrap()
        .parent()
        .unwrap();
    assert_eq!(input.sysname(), "input10");
    assert!(!device_group_rule_matches(&input));
    assert_eq!(input.property_value("LIBINPUT_DEVICE_GROUP"), None);
    // A node named like mouse0 or js0 is not matched by event[0-9]*.
    let mouse = format!("{USB}/input10/mouse10");
    f.device(
        &mouse,
        "input",
        false,
        "MAJOR=13\nMINOR=34\nDEVNAME=input/mouse10\n",
    );
    assert_eq!(group_of(&f, &mouse), None);

    // A removal is never computed.
    let (rx, tx) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    let udev = f.udev();
    let mut monitor = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    monitor.enable_receiving().unwrap();
    let send_msg = |fd: &OwnedFd, action: &str| {
        let msg = encode_kernel(&[
            ("ACTION", action),
            ("DEVPATH", &event),
            ("SUBSYSTEM", "input"),
            ("MAJOR", "13"),
            ("MINOR", "74"),
            ("DEVNAME", "input/event10"),
            ("SEQNUM", "9"),
        ]);
        assert_eq!(send(fd, &msg, SendFlags::empty()).unwrap(), msg.len());
    };
    send_msg(&tx, "add");
    send_msg(&tx, "remove");
    let added = monitor.receive_device().unwrap();
    assert_eq!(added.action(), Some("add"));
    assert_eq!(
        added.property_value("LIBINPUT_DEVICE_GROUP"),
        Some("3/56a/357:usb-0000:00:14.0-1")
    );
    assert!(device_group_rule_matches(&added));
    let removed = monitor.receive_device().unwrap();
    assert_eq!(removed.action(), Some("remove"));
    assert_eq!(removed.property_value("LIBINPUT_DEVICE_GROUP"), None);
    assert!(!device_group_rule_matches(&removed));
}

#[test]
fn device_group_given_by_the_environment_or_a_daemon_is_kept() {
    let f = machine("rules_group_precedence");
    f.plain(USB, "");
    let event = add_node(
        &f,
        USB,
        10,
        Some("usb-0000:00:14.0-1/input0"),
        Some("3/56a/357/111"),
        PEN_CAPS,
    );
    // A value already in the kernel environment wins over the computed one.
    std::fs::write(
        f.path(&event).join("uevent"),
        "MAJOR=13\nMINOR=74\nDEVNAME=input/event10\nLIBINPUT_DEVICE_GROUP=given\n",
    )
    .unwrap();
    assert_eq!(group_of(&f, &event).as_deref(), Some("given"));

    // With a udev daemon the properties are the daemon's: nothing is computed.
    let f = machine("rules_group_daemon");
    f.plain(USB, "");
    let event = add_node(
        &f,
        USB,
        10,
        Some("usb-0000:00:14.0-1/input0"),
        Some("3/56a/357/111"),
        PEN_CAPS,
    );
    f.start_daemon();
    f.db("c13:74", "I:1000\nE:ID_INPUT=1\n");
    let dev = open(&f, &event);
    assert_eq!(dev.property_value("ID_INPUT"), Some("1"));
    assert_eq!(dev.property_value("LIBINPUT_DEVICE_GROUP"), None);
    f.db(
        "c13:74",
        "I:1000\nE:ID_INPUT=1\nE:LIBINPUT_DEVICE_GROUP=from-the-rules\n",
    );
    assert_eq!(
        open(&f, &event).property_value("LIBINPUT_DEVICE_GROUP"),
        Some("from-the-rules")
    );
}

/// The touchpad event node of the fixture machine with `env` added to its kernel environment.
fn touchpad_with_env(f: &Fixture, env: &str) -> Device {
    let mut uevent = std::fs::read_to_string(f.path(TP_EVENT).join("uevent")).unwrap();
    uevent.push_str(env);
    std::fs::write(f.path(TP_EVENT).join("uevent"), uevent).unwrap();
    open(f, TP_EVENT)
}

#[test]
fn fuzz_from_the_evdev_abs_property() {
    let f = machine("rules_fuzz_property");
    let tp = touchpad_with_env(
        &f,
        "EVDEV_ABS_00=1:2:3:4:5\nEVDEV_ABS_36=:::7\nEVDEV_ABS_01=0:100\nEVDEV_ABS_35=1:2:3\n",
    );
    assert_eq!(tp.property_value("ID_INPUT_TOUCHPAD"), Some("1"));
    assert!(fuzz_override_rule_matches(&tp, tp.properties()));
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_00"), Some("4"));
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_36"), Some("7"));
    // No fuzz element: nothing is published.
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_01"), None);
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_35"), None);
    // The extract program prints the same lines.
    assert_eq!(
        fuzz_extract(&tp),
        vec![
            ("LIBINPUT_FUZZ_00".to_owned(), "4".to_owned()),
            ("LIBINPUT_FUZZ_36".to_owned(), "7".to_owned())
        ]
    );
}

#[test]
fn fuzz_property_of_a_touchscreen_and_a_value_from_the_environment() {
    let f = machine("rules_fuzz_touchscreen");
    f.plain(USB, "");
    // Touchscreen: DIRECT property, multitouch position axes.
    let ts = add_node(
        &f,
        USB,
        10,
        None,
        None,
        [
            &[0, 1, 3],
            &[0x14a],
            &[],
            &[0x2f, 0x35, 0x36, 0x39],
            &[],
            &[1],
        ],
    );
    let mut uevent = std::fs::read_to_string(f.path(&ts).join("uevent")).unwrap();
    uevent.push_str("EVDEV_ABS_35=::::\nEVDEV_ABS_36=:::3\nLIBINPUT_FUZZ_36=9\n");
    std::fs::write(f.path(&ts).join("uevent"), uevent).unwrap();
    let dev = open(&f, &ts);
    assert_eq!(dev.property_value("ID_INPUT_TOUCHSCREEN"), Some("1"));
    assert!(fuzz_override_rule_matches(&dev, dev.properties()));
    // The environment's value is not replaced.
    assert_eq!(dev.property_value("LIBINPUT_FUZZ_36"), Some("9"));
    assert_eq!(dev.property_value("LIBINPUT_FUZZ_35"), None);
}

#[test]
fn fuzz_rule_is_limited_to_touchpads_and_touchscreens_with_axes() {
    let f = machine("rules_fuzz_gate");
    // A mouse never gets the override, whatever its properties say.
    let mouse = {
        let mut uevent = std::fs::read_to_string(f.path(MOUSE_EVENT).join("uevent")).unwrap();
        uevent.push_str("EVDEV_ABS_00=:::5\n");
        std::fs::write(f.path(MOUSE_EVENT).join("uevent"), uevent).unwrap();
        open(&f, MOUSE_EVENT)
    };
    assert!(!fuzz_override_rule_matches(&mouse, mouse.properties()));
    assert_eq!(mouse.property_value("LIBINPUT_FUZZ_00"), None);
    // A touchpad classification set by hand without absolute axes (capabilities/abs is 0) does not match either.
    f.plain(USB, "");
    let no_abs = add_node(
        &f,
        USB,
        10,
        None,
        None,
        [&[0, 1], &[0x110], &[0, 1], &[], &[], &[]],
    );
    let mut uevent = std::fs::read_to_string(f.path(&no_abs).join("uevent")).unwrap();
    uevent.push_str("ID_INPUT_TOUCHPAD=1\nEVDEV_ABS_00=:::5\n");
    std::fs::write(f.path(&no_abs).join("uevent"), uevent).unwrap();
    let dev = open(&f, &no_abs);
    assert_eq!(dev.property_value("ID_INPUT_TOUCHPAD"), Some("1"));
    assert!(!fuzz_override_rule_matches(&dev, dev.properties()));
    assert_eq!(dev.property_value("LIBINPUT_FUZZ_00"), None);
    // The keyboard has no abs either.
    assert!(!fuzz_override_rule_matches(
        &open(&f, KBD_EVENT),
        open(&f, KBD_EVENT).properties()
    ));
}

#[test]
fn fuzz_is_not_computed_when_a_daemon_runs() {
    let f = machine("rules_fuzz_daemon");
    let mut uevent = std::fs::read_to_string(f.path(TP_EVENT).join("uevent")).unwrap();
    uevent.push_str("EVDEV_ABS_00=:::4\n");
    std::fs::write(f.path(TP_EVENT).join("uevent"), uevent).unwrap();
    f.start_daemon();
    f.db(
        "c13:69",
        "I:1000\nE:ID_INPUT=1\nE:ID_INPUT_TOUCHPAD=1\nE:LIBINPUT_FUZZ_00=2\n",
    );
    let tp = open(&f, TP_EVENT);
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_00"), Some("2"));
    assert_eq!(tp.property_value("LIBINPUT_FUZZ_36"), None);
}

#[test]
fn fuzz_of_a_kernel_hotplug_event_and_the_remembered_values() {
    let f = machine("rules_fuzz_monitor");
    let mut uevent = std::fs::read_to_string(f.path(TP_EVENT).join("uevent")).unwrap();
    uevent.push_str("EVDEV_ABS_00=:::4\n");
    std::fs::write(f.path(TP_EVENT).join("uevent"), uevent).unwrap();
    let udev = f.udev();
    let (rx, tx) = socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    let mut monitor = Monitor::from_fd(&udev, rx, MonitorSource::Kernel);
    monitor.enable_receiving().unwrap();
    let post = |action: &str, seq: &str| {
        let msg = encode_kernel(&[
            ("ACTION", action),
            ("DEVPATH", TP_EVENT),
            ("SUBSYSTEM", "input"),
            ("MAJOR", "13"),
            ("MINOR", "69"),
            ("DEVNAME", "input/event5"),
            ("EVDEV_ABS_36", ":::6"),
            ("SEQNUM", seq),
        ]);
        send(&tx, &msg, SendFlags::empty()).unwrap();
    };

    // The message's environment carries the property, as a hwdb match would add it.
    post("add", "1");
    let added = monitor.receive_device().unwrap();
    assert_eq!(added.property_value("ID_INPUT_TOUCHPAD"), Some("1"));
    assert_eq!(added.property_value("LIBINPUT_FUZZ_36"), Some("6"));
    assert_eq!(added.property_value("LIBINPUT_FUZZ_00"), None);

    // What was extracted before the kernel's fuzz went to zero is remembered by the context and reaches every
    // device of the node, like a database entry.
    let syspath = f.path(TP_EVENT).to_string_lossy().into_owned();
    udev.fuzz_remember(
        &syspath,
        vec![("LIBINPUT_FUZZ_00".to_owned(), "3".to_owned())],
    );
    assert_eq!(
        udev.fuzz_recall(&syspath),
        Some(vec![("LIBINPUT_FUZZ_00".to_owned(), "3".to_owned())])
    );
    let again = Device::new_from_syspath(&udev, &syspath).unwrap();
    assert_eq!(again.property_value("LIBINPUT_FUZZ_00"), Some("3"));
    assert_eq!(again.property_value("LIBINPUT_FUZZ_36"), None);

    // A change keeps the memory; an add (a new device) or a remove starts over.
    post("change", "2");
    let changed = monitor.receive_device().unwrap();
    assert_eq!(changed.property_value("LIBINPUT_FUZZ_00"), Some("3"));
    assert_eq!(changed.property_value("LIBINPUT_FUZZ_36"), None);
    assert!(udev.fuzz_recall(&syspath).is_some());
    post("add", "3");
    let _ = monitor.receive_device().unwrap();
    assert_eq!(udev.fuzz_recall(&syspath), None);
    udev.fuzz_remember(&syspath, vec![]);
    post("remove", "4");
    let _ = monitor.receive_device().unwrap();
    assert_eq!(udev.fuzz_recall(&syspath), None);
}

fn abs(min: i32, max: i32, fuzz: i32) -> Option<CodeData> {
    Some(CodeData::Abs(InputAbsinfo {
        value: 0,
        minimum: min,
        maximum: max,
        fuzz,
        flat: 0,
        resolution: 0,
    }))
}

fn simulated_touchpad(x_fuzz: i32, y_fuzz: i32, mt_x_fuzz: i32, mt_y_fuzz: i32) -> SimDevice {
    let mut dev = Evdev::new();
    dev.set_name("simulated touchpad");
    dev.enable_event_code(EV_ABS, ABS_X, abs(0, 1000, x_fuzz))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_Y, abs(0, 800, y_fuzz))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_SLOT, abs(0, 4, 0))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_TRACKING_ID, abs(-1, 0xffff, 0))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_POSITION_X, abs(0, 1000, mt_x_fuzz))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_POSITION_Y, abs(0, 800, mt_y_fuzz))
        .unwrap();
    SimDevice::create_from_device(&dev)
}

#[test]
fn extract_reports_the_kernel_fuzz_of_the_position_axes() {
    let sim = simulated_touchpad(4, 0, 12, 0xff);
    let evdev = sim.new_evdev().unwrap();
    assert_eq!(
        handle_absfuzz(&evdev),
        vec![
            ("LIBINPUT_FUZZ_00".to_owned(), "4".to_owned()),
            ("LIBINPUT_FUZZ_35".to_owned(), "12".to_owned()),
            ("LIBINPUT_FUZZ_36".to_owned(), "255".to_owned()),
        ]
    );
    // No fuzz: no lines.
    let flat = simulated_touchpad(0, 0, 0, 0);
    assert_eq!(handle_absfuzz(&flat.new_evdev().unwrap()), vec![]);
    // A fuzz on an axis that is not a position axis is not published.
    let mut dev = Evdev::new();
    dev.enable_event_code(EV_ABS, ABS_MT_SLOT, abs(0, 4, 3))
        .unwrap();
    assert_eq!(
        handle_absfuzz(&SimDevice::create_from_device(&dev).new_evdev().unwrap()),
        vec![]
    );
    // A device without EV_ABS.
    let mut keys = Evdev::new();
    keys.enable_event_code(EV_KEY, 30, None).unwrap();
    assert_eq!(
        handle_absfuzz(&SimDevice::create_from_device(&keys).new_evdev().unwrap()),
        vec![]
    );
}

#[test]
fn to_zero_resets_only_the_kernel_fuzz_of_the_position_axes() {
    let sim = simulated_touchpad(4, 0, 12, 7);
    let mut evdev = sim.new_evdev().unwrap();
    reset_absfuzz_to_zero(&mut evdev);
    for code in [ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y] {
        assert_eq!(sim.abs_info(code).unwrap().fuzz, 0, "axis {code:#x}");
    }
    // The other values of the axis are kept.
    let x = sim.abs_info(ABS_X).unwrap();
    assert_eq!((x.minimum, x.maximum), (0, 1000));
    // A second client sees the zero, so a second extraction finds nothing: the reason the values are remembered.
    assert_eq!(handle_absfuzz(&sim.new_evdev().unwrap()), vec![]);

    // Axes outside the position axes keep their fuzz.
    let mut dev = Evdev::new();
    dev.enable_event_code(EV_ABS, ABS_X, abs(0, 10, 2)).unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_SLOT, abs(0, 4, 3))
        .unwrap();
    let sim = SimDevice::create_from_device(&dev);
    reset_absfuzz_to_zero(&mut sim.new_evdev().unwrap());
    assert_eq!(sim.abs_info(ABS_X).unwrap().fuzz, 0);
    assert_eq!(sim.abs_info(ABS_MT_SLOT).unwrap().fuzz, 3);

    // A device without EV_ABS is left alone.
    let mut keys = Evdev::new();
    keys.enable_event_code(EV_KEY, 30, None).unwrap();
    reset_absfuzz_to_zero(&mut SimDevice::create_from_device(&keys).new_evdev().unwrap());
}

#[test]
fn evdev_abs_property_lines() {
    let props = |name: &str| -> Option<String> {
        match name {
            "EVDEV_ABS_00" => Some("::::3".to_owned()),
            "EVDEV_ABS_01" => Some("0:1000:12:5:0".to_owned()),
            "EVDEV_ABS_35" => Some("garbage".to_owned()),
            "EVDEV_ABS_36" => Some(":::0".to_owned()),
            _ => None,
        }
    };
    // Axis 00 has no fuzz element, 35 is unparsable, 36 has an explicit zero (still a set element).
    assert_eq!(
        handle_evdev_abs(&props),
        vec![
            ("LIBINPUT_FUZZ_01".to_owned(), "5".to_owned()),
            ("LIBINPUT_FUZZ_36".to_owned(), "0".to_owned()),
        ]
    );
}

#[test]
fn helpers_never_open_what_is_not_a_device_node() {
    let f = machine("rules_fuzz_nodes");
    let tp = touchpad_with_env(&f, "EVDEV_ABS_00=:::4\n");
    // A regular file in the place of the node is ignored.
    std::fs::create_dir_all(f.dev.join("input")).unwrap();
    let node = f.dev.join("input/event5");
    std::fs::write(&node, "").unwrap();
    assert_eq!(tp.devnode(), node.to_str());
    fuzz_to_zero(&tp);
    assert_eq!(
        fuzz_extract(&tp),
        vec![("LIBINPUT_FUZZ_00".to_owned(), "4".to_owned())]
    );
    // A fifo would block `open`: it is not opened.
    std::fs::remove_file(&node).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &node,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    fuzz_to_zero(&tp);
    assert_eq!(
        fuzz_extract(&tp),
        vec![("LIBINPUT_FUZZ_00".to_owned(), "4".to_owned())]
    );
    // Nothing was remembered for a node that could not be read.
    assert_eq!(f.udev().fuzz_recall(tp.syspath()), None);
}
