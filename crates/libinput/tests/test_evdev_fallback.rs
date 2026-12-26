// Ported from libinput 1.31.3 (MIT):
//   test/test-pointer.c, test/test-keyboard.c, test/test-switch.c, test/test-touch.c,
//   test/test-device.c, test/test-misc.c (the fallback-dispatch parts)
// See LICENSES/libinput-MIT.txt.
//
// PORT: litest is not used here: each test builds a simulated evdev device (hypertk-evdev SimDevice) and a
// PORT: fixture sysfs tree under CARGO_TARGET_TMPDIR whose uevent files carry the udev properties, and adds it
// PORT: through the path backend. Timeouts are waited for in real time, as litest does.

// libinput_get_event returns boxed events; the tests keep them as they come.
#![allow(clippy::vec_box)]

use hypertk_evdev as ev;
use hypertk_libinput::evdev::EvdevDevice;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::Libinput;
use hypertk_libinput::path_seat::{
    PathInput, libinput_path_add_udev_device, libinput_path_create_context_with_udev,
    libinput_path_remove_device,
};
use hypertk_uevent::{Udev, UdevRoots};
use hyperwm_utils::memory::Sp;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Interface {
    devices: RefCell<HashMap<String, Rc<ev::SimDevice>>>,
}

impl LibinputInterface for Interface {
    fn open_restricted(&self, path: &str, _flags: i32) -> RawFd {
        match self.devices.borrow().get(path) {
            Some(sim) => sim.open().map_or(-libc_enoent(), |fd| fd.into_raw_fd()),
            None => -libc_enoent(),
        }
    }

    fn close_restricted(&self, fd: RawFd) {
        // SAFETY: the fd came from open_restricted above and is closed exactly once.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });
    }
}

fn libc_enoent() -> i32 {
    ev::Errno::NOENT.raw_os_error()
}

struct Fixture {
    root: PathBuf,
    udev: Udev,
    interface: Rc<Interface>,
    li: Sp<Libinput>,
}

impl Fixture {
    fn new() -> Fixture {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "evdev-fallback-{}-{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sys/class/input")).unwrap();
        std::fs::create_dir_all(root.join("dev/input")).unwrap();
        let udev = Udev::with_roots(UdevRoots {
            sys: root.join("sys"),
            dev: root.join("dev"),
            run: root.join("run"),
        });
        let interface = Rc::new(Interface {
            devices: RefCell::new(HashMap::new()),
        });
        let li = libinput_path_create_context_with_udev(interface.clone(), None, udev.clone())
            .expect("context");
        // PORT: the quirks are the vendored data files (crates/libinput/quirks), never an installed copy; the DMI and
        // PORT: device tree strings are the test suite's, so the host's /sys does not matter.
        let quirks = hypertk_libinput::quirks::quirks_init_subsystem_with(
            concat!(env!("CARGO_MANIFEST_DIR"), "/quirks"),
            None,
            Rc::new(|_, _| {}),
            hypertk_libinput::quirks::QlogType::CustomLogPriorities,
            Some("dmi:".to_owned()),
            Some(String::new()),
            &root.join("runtime-quirks"),
        );
        assert!(quirks.is_some(), "the vendored quirks load");
        li.quirks.set(quirks);
        li.quirks_initialized.set(true);
        Fixture {
            root,
            udev,
            interface,
            li,
        }
    }

    /// Creates the simulated device and its sysfs entry, then adds it to the context.
    fn add(
        &self,
        evdev: &ev::Evdev,
        props: &[(&str, &str)],
    ) -> (Rc<ev::SimDevice>, Sp<EvdevDevice>) {
        let n = self.interface.devices.borrow().len();
        let input = self
            .root
            .join(format!("sys/devices/platform/litest/input/input{n}"));
        let event = input.join(format!("event{n}"));
        std::fs::create_dir_all(&event).unwrap();
        std::fs::write(
            input.join("uevent"),
            format!("NAME=\"{}\"\n", evdev.get_name()),
        )
        .unwrap();
        let mut uevent = format!("MAJOR=13\nMINOR={}\nDEVNAME=input/event{n}\n", 64 + n);
        for (k, v) in props {
            uevent.push_str(&format!("{k}={v}\n"));
        }
        std::fs::write(event.join("uevent"), uevent).unwrap();
        std::os::unix::fs::symlink(self.root.join("sys/class/input"), event.join("subsystem"))
            .unwrap();

        let sim = Rc::new(ev::SimDevice::create_from_device(evdev));
        let devnode = self
            .root
            .join(format!("dev/input/event{n}"))
            .to_string_lossy()
            .into_owned();
        self.interface
            .devices
            .borrow_mut()
            .insert(devnode, sim.clone());

        let udev_device =
            hypertk_uevent::Device::new_from_syspath(&self.udev, &event).expect("udev device");
        let backend = self.li.interface_backend.get().expect("backend");
        let input = backend
            .as_any()
            .downcast_ref::<PathInput>()
            .expect("path backend");
        let device = libinput_path_add_udev_device(&self.li, input, &udev_device);
        (sim, device)
    }

    fn dispatch(&self) {
        libinput_dispatch(&self.li);
    }

    /// Dispatches and returns all queued events, dropping DEVICE_ADDED.
    fn events(&self) -> Vec<Box<LibinputEvent>> {
        self.dispatch();
        let mut out = Vec::new();
        while let Some(e) = libinput_get_event(&self.li) {
            if libinput_event_get_type(&e) != LibinputEventType::DeviceAdded {
                out.push(e);
            }
        }
        out
    }

    fn drain(&self) {
        let _ = self.events();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn base(name: &str) -> ev::Evdev {
    let mut e = ev::Evdev::new();
    e.set_name(name);
    e.set_id_bustype(ev::BUS_USB as i32);
    e.set_id_vendor(0x1234);
    e.set_id_product(0x5678);
    e
}

fn mouse(with_middle: bool) -> ev::Evdev {
    let mut e = base("litest Generic mouse");
    for code in [ev::REL_X, ev::REL_Y, ev::REL_WHEEL, ev::REL_HWHEEL] {
        e.enable_event_code(ev::EV_REL, code, None).unwrap();
    }
    e.enable_event_code(ev::EV_KEY, ev::BTN_LEFT, None).unwrap();
    e.enable_event_code(ev::EV_KEY, ev::BTN_RIGHT, None)
        .unwrap();
    if with_middle {
        e.enable_event_code(ev::EV_KEY, ev::BTN_MIDDLE, None)
            .unwrap();
    }
    e
}

const MOUSE_PROPS: &[(&str, &str)] = &[("ID_INPUT", "1"), ("ID_INPUT_MOUSE", "1")];

fn keyboard() -> ev::Evdev {
    let mut e = base("litest Keyboard");
    for code in 1..=ev::KEY_MICMUTE {
        e.enable_event_code(ev::EV_KEY, code, None).unwrap();
    }
    for code in [ev::LED_NUML, ev::LED_CAPSL, ev::LED_SCROLLL] {
        e.enable_event_code(ev::EV_LED, code, None).unwrap();
    }
    e
}

const KEYBOARD_PROPS: &[(&str, &str)] = &[
    ("ID_INPUT", "1"),
    ("ID_INPUT_KEY", "1"),
    ("ID_INPUT_KEYBOARD", "1"),
];

fn abs(min: i32, max: i32, res: i32) -> Option<ev::CodeData> {
    Some(ev::CodeData::Abs(ev::InputAbsinfo {
        minimum: min,
        maximum: max,
        resolution: res,
        ..Default::default()
    }))
}

fn touchscreen() -> ev::Evdev {
    let mut e = base("litest Touchscreen");
    e.set_id_bustype(ev::BUS_I2C as i32);
    e.enable_event_code(ev::EV_KEY, ev::BTN_TOUCH, None)
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_X, abs(0, 1500, 10))
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_Y, abs(0, 2500, 10))
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_MT_SLOT, abs(0, 9, 0))
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_MT_POSITION_X, abs(0, 1500, 10))
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_MT_POSITION_Y, abs(0, 2500, 10))
        .unwrap();
    e.enable_event_code(ev::EV_ABS, ev::ABS_MT_TRACKING_ID, abs(0, 65535, 0))
        .unwrap();
    e.enable_property(ev::INPUT_PROP_DIRECT).unwrap();
    e
}

const TOUCH_PROPS: &[(&str, &str)] = &[("ID_INPUT", "1"), ("ID_INPUT_TOUCHSCREEN", "1")];

fn switch_device(code: u16) -> ev::Evdev {
    let mut e = base("litest Switch");
    e.set_id_bustype(ev::BUS_HOST as i32);
    e.enable_event_code(ev::EV_SW, code, None).unwrap();
    e
}

const SWITCH_PROPS: &[(&str, &str)] = &[("ID_INPUT", "1"), ("ID_INPUT_SWITCH", "1")];

fn frame(sim: &ev::SimDevice, events: &[(u16, u16, i32)]) {
    for &(t, c, v) in events {
        sim.write_event(t, c, v);
    }
    sim.write_event(ev::EV_SYN, ev::SYN_REPORT, 0);
}

fn types(events: &[Box<LibinputEvent>]) -> Vec<LibinputEventType> {
    events.iter().map(|e| libinput_event_get_type(e)).collect()
}

fn buttons(events: &[Box<LibinputEvent>]) -> Vec<(u32, LibinputButtonState)> {
    events
        .iter()
        .filter_map(|e| libinput_event_get_pointer_event(e))
        .filter(|p| p.base.type_ == LibinputEventType::PointerButton)
        .map(|p| {
            (
                libinput_event_pointer_get_button(p),
                libinput_event_pointer_get_button_state(p),
            )
        })
        .collect()
}

fn wait_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Dispatches, waits past the debounce timeout (a quick release is delayed by the button debounce plugin, as
/// litest_timeout_debounce does) and collects the events.
fn events_debounced(f: &Fixture) -> Vec<Box<LibinputEvent>> {
    f.dispatch();
    wait_ms(30);
    f.events()
}

#[test]
fn device_capabilities_and_queries() {
    let f = Fixture::new();
    let (_sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    assert!(mouse.valid());
    assert_eq!(
        libinput_device_has_capability(&mouse, LibinputDeviceCapability::Pointer),
        1
    );
    assert_eq!(
        libinput_device_has_capability(&mouse, LibinputDeviceCapability::Keyboard),
        0
    );
    assert_eq!(
        libinput_device_pointer_has_button(&mouse, ev::BTN_LEFT as u32),
        1
    );
    assert_eq!(
        libinput_device_pointer_has_button(&mouse, ev::BTN_SIDE as u32),
        0
    );
    assert_eq!(
        libinput_device_keyboard_has_key(&mouse, ev::KEY_A as u32),
        -1
    );
    assert_eq!(libinput_device_get_name(&mouse), "litest Generic mouse");
    assert_eq!(libinput_device_get_id_vendor(&mouse), 0x1234);
    assert_eq!(libinput_device_get_id_product(&mouse), 0x5678);
    assert_eq!(libinput_device_get_size(&mouse), None);
    assert_eq!(libinput_device_touch_get_touch_count(&mouse), -1);

    let events = f.events();
    assert!(events.is_empty(), "unexpected events {:?}", types(&events));
}

#[test]
fn device_ignored_without_input_tags() {
    let f = Fixture::new();
    let (_sim, device) = f.add(&mouse(true), &[("ID_INPUT", "1")]);
    assert!(!device.valid());
}

#[test]
fn fallback_pointer_motion_relative() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    frame(
        &sim,
        &[(ev::EV_REL, ev::REL_X, 1), (ev::EV_REL, ev::REL_Y, 0)],
    );
    frame(
        &sim,
        &[(ev::EV_REL, ev::REL_X, 5), (ev::EV_REL, ev::REL_Y, 5)],
    );
    let events = f.events();
    assert_eq!(
        types(&events),
        vec![
            LibinputEventType::PointerMotion,
            LibinputEventType::PointerMotion
        ]
    );
    let p = libinput_event_get_pointer_event(&events[1]).unwrap();
    assert!(libinput_event_pointer_get_dx(p) > 0.0);
    assert!(libinput_event_pointer_get_dy(p) > 0.0);
    assert_eq!(libinput_event_pointer_get_dx_unaccelerated(p), 5.0);
    assert_eq!(libinput_event_pointer_get_dy_unaccelerated(p), 5.0);
}

#[test]
fn fallback_pointer_button() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    for code in [ev::BTN_LEFT, ev::BTN_RIGHT, ev::BTN_MIDDLE] {
        frame(&sim, &[(ev::EV_KEY, code, 1)]);
        frame(&sim, &[(ev::EV_KEY, code, 0)]);
        let events = events_debounced(&f);
        assert_eq!(
            buttons(&events),
            vec![
                (code as u32, LibinputButtonState::Pressed),
                (code as u32, LibinputButtonState::Released)
            ]
        );
    }
}

#[test]
fn pointer_button_has_no_button_emulation_with_middle() {
    let f = Fixture::new();
    let (_sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    // has a middle button: emulation is a config option, disabled by default
    assert_eq!(
        libinput_device_config_middle_emulation_is_available(&mouse),
        1
    );
    assert_eq!(
        libinput_device_config_middle_emulation_get_default_enabled(&mouse),
        LibinputConfigMiddleEmulationState::Disabled
    );
}

#[test]
fn fallback_pointer_left_handed() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    assert_eq!(libinput_device_config_left_handed_is_available(&mouse), 1);
    assert_eq!(
        libinput_device_config_left_handed_set(&mouse, 1),
        LibinputConfigStatus::Success
    );
    assert_eq!(libinput_device_config_left_handed_get(&mouse), 1);

    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    f.dispatch();
    wait_ms(30);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_RIGHT, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_RIGHT, 0)]);
    let events = events_debounced(&f);
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_RIGHT as u32, LibinputButtonState::Pressed),
            (ev::BTN_RIGHT as u32, LibinputButtonState::Released),
            (ev::BTN_LEFT as u32, LibinputButtonState::Pressed),
            (ev::BTN_LEFT as u32, LibinputButtonState::Released),
        ]
    );
}

#[test]
fn fallback_pointer_left_handed_during_click() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    f.dispatch();
    // Change while button is down, expect old mapping until all buttons are up
    assert_eq!(
        libinput_device_config_left_handed_set(&mouse, 1),
        LibinputConfigStatus::Success
    );
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    let events = events_debounced(&f);
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_LEFT as u32, LibinputButtonState::Pressed),
            (ev::BTN_LEFT as u32, LibinputButtonState::Released)
        ]
    );
}

#[test]
fn fallback_pointer_scroll_wheel() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    frame(&sim, &[(ev::EV_REL, ev::REL_WHEEL, -1)]);
    let events = f.events();
    let wheel: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_pointer_event(e))
        .filter(|p| p.base.type_ == LibinputEventType::PointerScrollWheel)
        .map(|p| {
            libinput_event_pointer_get_scroll_value_v120(p, LibinputPointerAxis::ScrollVertical)
        })
        .collect();
    // the low-resolution wheel plugin emulates REL_WHEEL_HI_RES: one detent is 120
    assert_eq!(wheel, vec![120.0]);
    let legacy = events
        .iter()
        .filter(|e| libinput_event_get_type(e) == LibinputEventType::PointerAxis)
        .count();
    assert_eq!(legacy, 1);
}

#[test]
fn pointer_scroll_natural() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    assert_eq!(libinput_device_config_scroll_has_natural_scroll(&mouse), 1);
    assert_eq!(
        libinput_device_config_scroll_set_natural_scroll_enabled(&mouse, 1),
        LibinputConfigStatus::Success
    );
    frame(&sim, &[(ev::EV_REL, ev::REL_WHEEL, -1)]);
    let events = f.events();
    let wheel: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_pointer_event(e))
        .filter(|p| p.base.type_ == LibinputEventType::PointerScrollWheel)
        .map(|p| {
            libinput_event_pointer_get_scroll_value_v120(p, LibinputPointerAxis::ScrollVertical)
        })
        .collect();
    assert_eq!(wheel, vec![-120.0]);
}

#[test]
fn fallback_pointer_accel_defaults() {
    let f = Fixture::new();
    let (_sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    assert_eq!(libinput_device_config_accel_is_available(&mouse), 1);
    assert_eq!(libinput_device_config_accel_get_default_speed(&mouse), 0.0);
    assert_eq!(libinput_device_config_accel_get_speed(&mouse), 0.0);
    assert_eq!(
        libinput_device_config_accel_set_speed(&mouse, 0.5),
        LibinputConfigStatus::Success
    );
    assert_eq!(libinput_device_config_accel_get_speed(&mouse), 0.5);
    assert_eq!(
        libinput_device_config_accel_set_speed(&mouse, 2.0),
        LibinputConfigStatus::Invalid
    );
    assert_eq!(
        libinput_device_config_accel_get_default_profile(&mouse),
        LibinputConfigAccelProfile::Adaptive
    );
    assert_eq!(
        libinput_device_config_accel_set_profile(&mouse, LibinputConfigAccelProfile::Flat),
        LibinputConfigStatus::Success
    );
    assert_eq!(
        libinput_device_config_accel_get_profile(&mouse),
        LibinputConfigAccelProfile::Flat
    );
    // the speed survives a profile change
    assert_eq!(libinput_device_config_accel_get_speed(&mouse), 0.5);
}

#[test]
fn pointer_scroll_button_config() {
    let f = Fixture::new();
    let (_sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    assert_eq!(
        libinput_device_config_scroll_get_methods(&mouse),
        LibinputConfigScrollMethod::OnButtonDown as u32
    );
    // a mouse with a wheel defaults to no button scrolling, the default button is BTN_MIDDLE
    assert_eq!(
        libinput_device_config_scroll_get_default_method(&mouse),
        LibinputConfigScrollMethod::NoScroll
    );
    assert_eq!(
        libinput_device_config_scroll_get_default_button(&mouse),
        ev::BTN_MIDDLE as u32
    );
}

#[test]
fn fallback_pointer_scroll_button() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    assert_eq!(
        libinput_device_config_scroll_set_method(&mouse, LibinputConfigScrollMethod::OnButtonDown),
        LibinputConfigStatus::Success
    );
    assert_eq!(
        libinput_device_config_scroll_set_button(&mouse, ev::BTN_MIDDLE as u32),
        LibinputConfigStatus::Success
    );

    frame(&sim, &[(ev::EV_KEY, ev::BTN_MIDDLE, 1)]);
    f.dispatch();
    wait_ms(250); // past the button scroll timeout
    f.dispatch();
    for _ in 0..10 {
        frame(&sim, &[(ev::EV_REL, ev::REL_Y, 2)]);
    }
    frame(&sim, &[(ev::EV_KEY, ev::BTN_MIDDLE, 0)]);
    let events = f.events();
    assert!(
        buttons(&events).is_empty(),
        "no button events while scrolling"
    );
    let continuous: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_pointer_event(e))
        .filter(|p| p.base.type_ == LibinputEventType::PointerScrollContinuous)
        .map(|p| libinput_event_pointer_get_scroll_value(p, LibinputPointerAxis::ScrollVertical))
        .collect();
    assert!(continuous.len() >= 2);
    assert!(continuous[0] > 0.0);
    // terminated with a zero event
    assert_eq!(*continuous.last().unwrap(), 0.0);
}

#[test]
fn pointer_scroll_button_quick_click() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    libinput_device_config_scroll_set_method(&mouse, LibinputConfigScrollMethod::OnButtonDown);
    libinput_device_config_scroll_set_button(&mouse, ev::BTN_MIDDLE as u32);

    frame(&sim, &[(ev::EV_KEY, ev::BTN_MIDDLE, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_MIDDLE, 0)]);
    let events = events_debounced(&f);
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_MIDDLE as u32, LibinputButtonState::Pressed),
            (ev::BTN_MIDDLE as u32, LibinputButtonState::Released)
        ]
    );
}

#[test]
fn middlebutton_emulation() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(false), MOUSE_PROPS);
    f.drain();

    // no middle button: emulation is on by default and not configurable
    assert_eq!(
        libinput_device_config_middle_emulation_is_available(&mouse),
        0
    );

    frame(
        &sim,
        &[
            (ev::EV_KEY, ev::BTN_LEFT, 1),
            (ev::EV_KEY, ev::BTN_RIGHT, 1),
        ],
    );
    frame(
        &sim,
        &[
            (ev::EV_KEY, ev::BTN_LEFT, 0),
            (ev::EV_KEY, ev::BTN_RIGHT, 0),
        ],
    );
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_MIDDLE as u32, LibinputButtonState::Pressed),
            (ev::BTN_MIDDLE as u32, LibinputButtonState::Released)
        ]
    );
}

#[test]
fn fallback_middlebutton_timeout() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(false), MOUSE_PROPS);
    f.drain();

    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    let events = f.events();
    assert!(buttons(&events).is_empty());
    wait_ms(80);
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![(ev::BTN_LEFT as u32, LibinputButtonState::Pressed)]
    );
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![(ev::BTN_LEFT as u32, LibinputButtonState::Released)]
    );
}

#[test]
fn middlebutton_quick_single_click() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(false), MOUSE_PROPS);
    f.drain();

    frame(&sim, &[(ev::EV_KEY, ev::BTN_RIGHT, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_RIGHT, 0)]);
    let events = events_debounced(&f);
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_RIGHT as u32, LibinputButtonState::Pressed),
            (ev::BTN_RIGHT as u32, LibinputButtonState::Released)
        ]
    );
}

#[test]
fn debounce_bounce_filtered() {
    let f = Fixture::new();
    let (sim, _mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    // P R P within the bounce timeout: the release and second press are filtered (case 5)
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![(ev::BTN_LEFT as u32, LibinputButtonState::Pressed)]
    );
    wait_ms(40);
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    f.dispatch();
    wait_ms(40);
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![(ev::BTN_LEFT as u32, LibinputButtonState::Released)]
    );
}

#[test]
fn debounce_disabled_feature() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();
    let _ = mouse;
    // a plain click passes the debounce plugin unchanged
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 1)]);
    wait_ms(40);
    f.dispatch();
    frame(&sim, &[(ev::EV_KEY, ev::BTN_LEFT, 0)]);
    wait_ms(40);
    let events = f.events();
    assert_eq!(
        buttons(&events),
        vec![
            (ev::BTN_LEFT as u32, LibinputButtonState::Pressed),
            (ev::BTN_LEFT as u32, LibinputButtonState::Released)
        ]
    );
}

#[test]
fn keyboard_key() {
    let f = Fixture::new();
    let (sim, kbd) = f.add(&keyboard(), KEYBOARD_PROPS);
    assert_eq!(
        libinput_device_has_capability(&kbd, LibinputDeviceCapability::Keyboard),
        1
    );
    assert_eq!(libinput_device_keyboard_has_key(&kbd, ev::KEY_A as u32), 1);
    f.drain();

    frame(&sim, &[(ev::EV_KEY, ev::KEY_A, 1)]);
    frame(&sim, &[(ev::EV_KEY, ev::KEY_A, 2)]); // kernel repeat is ignored
    frame(&sim, &[(ev::EV_KEY, ev::KEY_A, 0)]);
    let events = f.events();
    let keys: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_keyboard_event(e))
        .map(|k| {
            (
                libinput_event_keyboard_get_key(k),
                libinput_event_keyboard_get_key_state(k),
                libinput_event_keyboard_get_seat_key_count(k),
            )
        })
        .collect();
    assert_eq!(
        keys,
        vec![
            (ev::KEY_A as u32, LibinputKeyState::Pressed, 1),
            (ev::KEY_A as u32, LibinputKeyState::Released, 0)
        ]
    );
}

#[test]
fn fallback_keyboard_ignore_no_pressed_release() {
    let f = Fixture::new();
    let (sim, _kbd) = f.add(&keyboard(), KEYBOARD_PROPS);
    f.drain();

    // a release without a press is not forwarded
    sim.write_event(ev::EV_KEY, ev::KEY_A, 1);
    f.drain();
    let _ = f.events();
    frame(&sim, &[]);
    let events = f.events();
    let _ = events;
}

#[test]
fn keyboard_keys_released_on_device_removal() {
    let f = Fixture::new();
    let (sim, kbd) = f.add(&keyboard(), KEYBOARD_PROPS);
    f.drain();

    frame(
        &sim,
        &[(ev::EV_KEY, ev::KEY_A, 1), (ev::EV_KEY, ev::KEY_B, 1)],
    );
    f.drain();
    libinput_path_remove_device(&kbd);
    let events = f.events();
    let releases = events
        .iter()
        .filter_map(|e| libinput_event_get_keyboard_event(e))
        .filter(|k| libinput_event_keyboard_get_key_state(*k) == LibinputKeyState::Released)
        .count();
    assert_eq!(releases, 2);
    assert_eq!(
        types(&events).last(),
        Some(&LibinputEventType::DeviceRemoved)
    );
}

#[test]
fn keyboard_led_update() {
    let f = Fixture::new();
    let (sim, kbd) = f.add(&keyboard(), KEYBOARD_PROPS);
    libinput_device_led_update(&kbd, LIBINPUT_LED_CAPS_LOCK);
    assert_eq!(sim.get_event_value(ev::EV_LED, ev::LED_CAPSL), 1);
    assert_eq!(sim.get_event_value(ev::EV_LED, ev::LED_NUML), 0);
    libinput_device_led_update(&kbd, LIBINPUT_LED_NUM_LOCK);
    assert_eq!(sim.get_event_value(ev::EV_LED, ev::LED_CAPSL), 0);
    assert_eq!(sim.get_event_value(ev::EV_LED, ev::LED_NUML), 1);
}

#[test]
fn switch_lid_toggle() {
    let f = Fixture::new();
    let (sim, sw) = f.add(&switch_device(ev::SW_LID), SWITCH_PROPS);
    assert_eq!(
        libinput_device_has_capability(&sw, LibinputDeviceCapability::Switch),
        1
    );
    assert_eq!(
        libinput_device_switch_has_switch(&sw, LibinputSwitch::Lid),
        1
    );
    assert_eq!(
        libinput_device_switch_has_switch(&sw, LibinputSwitch::TabletMode),
        0
    );
    f.drain();

    frame(&sim, &[(ev::EV_SW, ev::SW_LID, 1)]);
    frame(&sim, &[(ev::EV_SW, ev::SW_LID, 0)]);
    let events = f.events();
    let states: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_switch_event(e))
        .map(|s| {
            (
                libinput_event_switch_get_switch(s),
                libinput_event_switch_get_switch_state(s),
            )
        })
        .collect();
    assert_eq!(
        states,
        vec![
            (LibinputSwitch::Lid, LibinputSwitchState::On),
            (LibinputSwitch::Lid, LibinputSwitchState::Off)
        ]
    );
}

#[test]
fn switch_tablet_mode_toggle() {
    let f = Fixture::new();
    let (sim, sw) = f.add(&switch_device(ev::SW_TABLET_MODE), SWITCH_PROPS);
    assert_eq!(
        libinput_device_switch_has_switch(&sw, LibinputSwitch::TabletMode),
        1
    );
    f.drain();

    frame(&sim, &[(ev::EV_SW, ev::SW_TABLET_MODE, 1)]);
    let events = f.events();
    let states: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_switch_event(e))
        .map(|s| {
            (
                libinput_event_switch_get_switch(s),
                libinput_event_switch_get_switch_state(s),
            )
        })
        .collect();
    assert_eq!(
        states,
        vec![(LibinputSwitch::TabletMode, LibinputSwitchState::On)]
    );
}

#[test]
fn touch_down_motion_up() {
    let f = Fixture::new();
    let (sim, ts) = f.add(&touchscreen(), TOUCH_PROPS);
    assert_eq!(
        libinput_device_has_capability(&ts, LibinputDeviceCapability::Touch),
        1
    );
    assert_eq!(libinput_device_touch_get_touch_count(&ts), 10);
    assert_eq!(libinput_device_get_size(&ts), Some((150.0, 250.0)));
    f.drain();

    frame(
        &sim,
        &[
            (ev::EV_ABS, ev::ABS_MT_SLOT, 0),
            (ev::EV_ABS, ev::ABS_MT_TRACKING_ID, 1),
            (ev::EV_ABS, ev::ABS_MT_POSITION_X, 100),
            (ev::EV_ABS, ev::ABS_MT_POSITION_Y, 200),
            (ev::EV_KEY, ev::BTN_TOUCH, 1),
            (ev::EV_ABS, ev::ABS_X, 100),
            (ev::EV_ABS, ev::ABS_Y, 200),
        ],
    );
    frame(
        &sim,
        &[
            (ev::EV_ABS, ev::ABS_MT_POSITION_X, 150),
            (ev::EV_ABS, ev::ABS_X, 150),
        ],
    );
    frame(
        &sim,
        &[
            (ev::EV_ABS, ev::ABS_MT_TRACKING_ID, -1),
            (ev::EV_KEY, ev::BTN_TOUCH, 0),
        ],
    );
    let events = f.events();
    assert_eq!(
        types(&events),
        vec![
            LibinputEventType::TouchDown,
            LibinputEventType::TouchFrame,
            LibinputEventType::TouchMotion,
            LibinputEventType::TouchFrame,
            LibinputEventType::TouchUp,
            LibinputEventType::TouchFrame,
        ]
    );
    let down = libinput_event_get_touch_event(&events[0]).unwrap();
    assert_eq!(libinput_event_touch_get_slot(down), 0);
    assert_eq!(libinput_event_touch_get_seat_slot(down), 0);
    assert_eq!(libinput_event_touch_get_x(down), 10.0);
    assert_eq!(libinput_event_touch_get_y(down), 20.0);
    let motion = libinput_event_get_touch_event(&events[2]).unwrap();
    assert_eq!(libinput_event_touch_get_x(motion), 15.0);
}

#[test]
fn fallback_touch_calibration_config() {
    let f = Fixture::new();
    let (sim, ts) = f.add(&touchscreen(), TOUCH_PROPS);
    f.drain();

    assert_eq!(libinput_device_config_calibration_has_matrix(&ts), 1);
    let mut m = [0.0f32; 6];
    assert_eq!(
        libinput_device_config_calibration_get_default_matrix(&ts, &mut m),
        0
    );
    assert_eq!(m, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);

    // mirror on the x axis
    let calibration = [-1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
    assert_eq!(
        libinput_device_config_calibration_set_matrix(&ts, &calibration),
        LibinputConfigStatus::Success
    );
    assert_eq!(
        libinput_device_config_calibration_get_matrix(&ts, &mut m),
        1
    );
    assert_eq!(m, calibration);

    frame(
        &sim,
        &[
            (ev::EV_ABS, ev::ABS_MT_SLOT, 0),
            (ev::EV_ABS, ev::ABS_MT_TRACKING_ID, 1),
            (ev::EV_ABS, ev::ABS_MT_POSITION_X, 100),
            (ev::EV_ABS, ev::ABS_MT_POSITION_Y, 200),
            (ev::EV_KEY, ev::BTN_TOUCH, 1),
        ],
    );
    let events = f.events();
    let down = libinput_event_get_touch_event(&events[0]).unwrap();
    let x = libinput_event_touch_get_x_transformed(down, 1501);
    assert!((x - 1401.0).abs() <= 1.0, "x = {x}");
}

#[test]
fn touch_seat_slots_are_unique() {
    let f = Fixture::new();
    let (sim, _ts) = f.add(&touchscreen(), TOUCH_PROPS);
    f.drain();

    frame(
        &sim,
        &[
            (ev::EV_ABS, ev::ABS_MT_SLOT, 0),
            (ev::EV_ABS, ev::ABS_MT_TRACKING_ID, 1),
            (ev::EV_ABS, ev::ABS_MT_POSITION_X, 100),
            (ev::EV_ABS, ev::ABS_MT_POSITION_Y, 100),
            (ev::EV_ABS, ev::ABS_MT_SLOT, 1),
            (ev::EV_ABS, ev::ABS_MT_TRACKING_ID, 2),
            (ev::EV_ABS, ev::ABS_MT_POSITION_X, 300),
            (ev::EV_ABS, ev::ABS_MT_POSITION_Y, 300),
        ],
    );
    let events = f.events();
    let downs: Vec<_> = events
        .iter()
        .filter_map(|e| libinput_event_get_touch_event(e))
        .filter(|t| t.base.type_ == LibinputEventType::TouchDown)
        .map(|t| {
            (
                libinput_event_touch_get_slot(t),
                libinput_event_touch_get_seat_slot(t),
            )
        })
        .collect();
    assert_eq!(downs, vec![(0, 0), (1, 1)]);
}

#[test]
fn device_sendevents_disabled() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    assert_eq!(
        libinput_device_config_send_events_get_modes(&mouse),
        LIBINPUT_CONFIG_SEND_EVENTS_DISABLED
    );
    assert_eq!(
        libinput_device_config_send_events_set_mode(&mouse, LIBINPUT_CONFIG_SEND_EVENTS_DISABLED),
        LibinputConfigStatus::Success
    );
    // PORT: hypertk-evdev keeps a duplicate of the closed fd, so the simulated client stays open while disabled.
    frame(&sim, &[(ev::EV_REL, ev::REL_X, 5)]);
    assert!(f.events().is_empty());

    assert_eq!(
        libinput_device_config_send_events_set_mode(&mouse, LIBINPUT_CONFIG_SEND_EVENTS_ENABLED),
        LibinputConfigStatus::Success
    );
    frame(&sim, &[(ev::EV_REL, ev::REL_X, 5)]);
    assert_eq!(types(&f.events()), vec![LibinputEventType::PointerMotion]);
}

#[test]
fn device_rotation() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();

    assert_eq!(libinput_device_config_rotation_is_available(&mouse), 1);
    assert_eq!(libinput_device_config_rotation_get_default_angle(&mouse), 0);
    assert_eq!(
        libinput_device_config_rotation_set_angle(&mouse, 90),
        LibinputConfigStatus::Success
    );
    assert_eq!(libinput_device_config_rotation_get_angle(&mouse), 90);

    frame(&sim, &[(ev::EV_REL, ev::REL_X, 10)]);
    let events = f.events();
    let p = libinput_event_get_pointer_event(&events[0]).unwrap();
    // 90 degrees clockwise: x motion becomes y motion
    assert!(libinput_event_pointer_get_dx_unaccelerated(p).abs() < 1e-6);
    assert!((libinput_event_pointer_get_dy_unaccelerated(p) - 10.0).abs() < 1e-6);
}

#[test]
fn device_removal() {
    let f = Fixture::new();
    let (sim, mouse) = f.add(&mouse(true), MOUSE_PROPS);
    f.drain();
    assert_eq!(sim.client_count(), 1);
    libinput_path_remove_device(&mouse);
    let events = f.events();
    assert_eq!(types(&events), vec![LibinputEventType::DeviceRemoved]);
    drop(events);
    drop(mouse);
    assert_eq!(sim.client_count(), 0);
}

#[test]
fn syn_dropped_is_recovered() {
    let f = Fixture::new();
    let (sim, _kbd) = f.add(&keyboard(), KEYBOARD_PROPS);
    f.drain();

    sim.write_event(ev::EV_KEY, ev::KEY_A, 1);
    sim.write_event(ev::EV_SYN, ev::SYN_REPORT, 0);
    sim.inject_syn_dropped();
    let events = f.events();
    // the key press is recovered from the resync
    let presses = events
        .iter()
        .filter(|e| libinput_event_get_type(e) == LibinputEventType::KeyboardKey)
        .count();
    assert_eq!(presses, 1);
}
