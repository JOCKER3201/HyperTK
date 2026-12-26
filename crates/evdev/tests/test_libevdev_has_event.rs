// Ported from libevdev 1.13.7 (MIT):
//   test/test-libevdev-has-event.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: uinput devices are hypertk-evdev SimDevices (see tests/common/mod.rs).
// PORT: types and codes are u16, so INT_MAX and UINT_MAX become u16::MAX, the largest value that can be passed.

mod common;

use common::*;
use hypertk_evdev::*;

const EVBITS: &[u16] = &[
    EV_SYN, EV_KEY, EV_REL, EV_ABS, EV_MSC, EV_SW, EV_LED, EV_SND,
    EV_FF,
    // Intentionally skipping these, they're different
    // EV_PWR, EV_FF_STATUS, EV_REP,
];

#[test]
fn test_has_ev_bit() {
    let _guard = lock();

    for &evbit in EVBITS {
        let (uidev, dev) = if evbit == EV_ABS {
            let abs = [abs(ABS_X, 0, 2)];
            test_create_abs_device(&abs, &[])
        } else {
            test_create_device(&[(evbit, 0)])
        };

        assert!(dev.has_event_type(EV_SYN), "for event type {evbit}");
        assert!(dev.has_event_type(evbit), "for event type {evbit}");

        for i in 0..=EV_MAX {
            if i == EV_SYN || i == evbit {
                continue;
            }

            assert!(!dev.has_event_type(i), "for event type {i}");
        }

        drop(dev);
        drop(uidev);
    }
}

#[test]
fn test_ev_bit_limits() {
    let _guard = lock();

    for &evbit in EVBITS {
        let (uidev, dev) = if evbit == EV_ABS {
            let abs = [abs(ABS_X, 0, 2)];
            test_create_abs_device(&abs, &[])
        } else {
            test_create_device(&[(evbit, 0)])
        };

        assert!(!dev.has_event_type(EV_MAX + 1));
        assert!(!dev.has_event_type(u16::MAX));
        assert!(!dev.has_event_type(u16::MAX));

        drop(dev);
        drop(uidev);
    }
}

#[test]
fn test_event_codes() {
    let _guard = lock();

    for &evbit in EVBITS {
        if evbit == EV_SYN {
            continue;
        }

        let max = event_type_get_max(evbit);

        let mut code = 1;
        while code < max {
            let code16 = code as u16;
            let (uidev, dev) = if evbit == EV_ABS {
                let abs = [abs(code16, 0, 2)];
                test_create_abs_device(&abs, &[])
            } else {
                test_create_device(&[(evbit, code16)])
            };

            assert!(dev.has_event_type(evbit), "for event type {evbit}");
            assert!(
                dev.has_event_code(evbit, code16),
                "for type {evbit} code {code}"
            );
            assert!(dev.has_event_code(EV_SYN, SYN_REPORT), "for EV_SYN");
            // always false
            assert!(!dev.has_event_code(EV_PWR, 0), "for EV_PWR");

            drop(dev);
            drop(uidev);
            code += 10;
        }
    }
}

#[test]
fn test_event_code_limits() {
    let _guard = lock();

    for &evbit in EVBITS {
        if evbit == EV_SYN {
            continue;
        }

        let max = event_type_get_max(evbit);
        assert_ne!(max, -1);

        let (uidev, dev) = if evbit == EV_ABS {
            let abs = [abs(ABS_X, 0, 2)];
            test_create_abs_device(&abs, &[])
        } else {
            test_create_device(&[(evbit, 1)])
        };

        assert!(
            !dev.has_event_code(evbit, max as u16),
            "for type {evbit} code {max}"
        );
        assert!(
            !dev.has_event_code(evbit, u16::MAX),
            "for type {evbit} code INT_MAX"
        );
        assert!(
            !dev.has_event_code(evbit, u16::MAX),
            "for type {evbit} code UINT_MAX"
        );

        drop(dev);
        drop(uidev);
    }
}

#[test]
fn test_ev_rep() {
    let _guard = lock();

    const KERNEL_DEFAULT_REP: i32 = 250;
    const KERNEL_DEFAULT_DELAY: i32 = 33;

    // EV_REP is special, it's always fully set if set at all,
    // can't test this through uinput though
    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));
    let rc = uidev.set_bit(EV_REP);
    assert_eq!(rc, Ok(()));

    let rc = uidev.create();
    assert_eq!(rc, Ok(()));

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let dev = unsafe { Evdev::new_from_fd(uidev.get_fd()) }.expect("new_from_fd");

    assert!(dev.has_event_type(EV_REP));
    assert!(dev.has_event_code(EV_REP, REP_DELAY));
    assert!(dev.has_event_code(EV_REP, REP_PERIOD));

    let (rep, delay) = dev.get_repeat().expect("repeat");
    // default values as set by the kernel,
    // see drivers/input/input.c:input_register_device()
    assert_eq!(rep, KERNEL_DEFAULT_REP);
    assert_eq!(delay, KERNEL_DEFAULT_DELAY);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_ev_rep_values() {
    let _guard = lock();

    let delay = 0xab;
    let period = 0xbc;

    // EV_REP is special, it's always fully set if set at all, can't set
    // it through uinput though.
    let (uidev, dev) = test_create_device(&[]);

    assert_eq!(dev.get_repeat(), None);
    assert_eq!(dev.get_repeat(), None);
    assert_eq!(dev.get_repeat(), None);
    assert_eq!(dev.get_repeat(), None);

    assert_eq!(delay, 0xab);
    assert_eq!(period, 0xbc);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_input_props() {
    let _guard = lock();

    let abs = InputAbsinfo {
        value: 0,
        minimum: 0,
        maximum: 2,
        ..Default::default()
    };

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));
    let rc = uidev.set_abs_bit(ABS_X, &abs);
    assert_eq!(rc, Ok(()));
    let _ = uidev.set_prop(INPUT_PROP_DIRECT);
    let _ = uidev.set_prop(INPUT_PROP_BUTTONPAD);
    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create uinput device: {rc:?}");

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let dev = unsafe { Evdev::new_from_fd(uidev.get_fd()) }.expect("Failed to create device");

    for i in 0..INPUT_PROP_CNT {
        if i == INPUT_PROP_DIRECT || i == INPUT_PROP_BUTTONPAD {
            assert!(dev.has_property(i));
        } else {
            assert!(!dev.has_property(i));
        }
    }

    assert!(!dev.has_property(INPUT_PROP_MAX + 1));
    assert!(!dev.has_property(INPUT_PROP_MAX));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_set_input_props() {
    let _guard = lock();

    let abs = InputAbsinfo {
        value: 0,
        minimum: 0,
        maximum: 2,
        ..Default::default()
    };

    let mut dev = Evdev::new();
    assert_eq!(dev.enable_property(INPUT_PROP_MAX + 1), Err(Errno::INVAL));
    assert_eq!(dev.enable_property(INPUT_PROP_DIRECT), Ok(()));
    assert_eq!(dev.enable_property(INPUT_PROP_BUTTONPAD), Ok(()));
    assert!(dev.has_property(INPUT_PROP_DIRECT));
    assert!(dev.has_property(INPUT_PROP_BUTTONPAD));

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));
    let rc = uidev.set_abs_bit(ABS_X, &abs);
    assert_eq!(rc, Ok(()));
    let _ = uidev.set_prop(INPUT_PROP_BUTTONPAD);
    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create uinput device: {rc:?}");

    let fd = uidev.get_fd();
    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { dev.set_fd(fd) };
    assert!(rc.is_ok(), "Failed to create device: {rc:?}");

    assert!(!dev.has_property(INPUT_PROP_DIRECT));
    assert!(dev.has_property(INPUT_PROP_BUTTONPAD));

    // Test disabling the properties too
    assert_eq!(dev.disable_property(INPUT_PROP_MAX + 1), Err(Errno::INVAL));
    assert_eq!(dev.disable_property(INPUT_PROP_DIRECT), Ok(()));
    assert_eq!(dev.disable_property(INPUT_PROP_BUTTONPAD), Ok(()));
    assert!(!dev.has_property(INPUT_PROP_DIRECT));
    assert!(!dev.has_property(INPUT_PROP_BUTTONPAD));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_slot_init_value() {
    let _guard = lock();

    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_TRACKING_ID, -1, 2),
        abs(ABS_MT_SLOT, 0, 1),
    ];

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));

    for a in &abs {
        let rc = uidev.set_abs_bit(a.value as u16, a);
        assert_eq!(rc, Ok(()));
    }

    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create uinput device: {rc:?}");

    let fd = uidev.get_fd();
    // PORT: the simulated fd is non-blocking already (fcntl(fd, F_SETFL, O_NONBLOCK)).

    uidev.event(EV_ABS, ABS_MT_SLOT, 0);
    uidev.event(EV_ABS, ABS_X, 100);
    uidev.event(EV_ABS, ABS_Y, 500);
    uidev.event(EV_ABS, ABS_MT_POSITION_X, 100);
    uidev.event(EV_ABS, ABS_MT_POSITION_Y, 500);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
    uidev.event(EV_ABS, ABS_MT_SLOT, 1);
    uidev.event(EV_ABS, ABS_X, 1);
    uidev.event(EV_ABS, ABS_Y, 5);
    uidev.event(EV_ABS, ABS_MT_POSITION_X, 1);
    uidev.event(EV_ABS, ABS_MT_POSITION_Y, 5);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, 2);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let dev = unsafe { Evdev::new_from_fd(fd) }.expect("new_from_fd");

    assert_eq!(dev.get_current_slot(), 1);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_X), 100);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_Y), 500);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_X), 1);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_Y), 5);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_no_slots() {
    let _guard = lock();

    let abs = [
        abs(ABS_X, 0, 2),
        abs(ABS_Y, 0, 2),
        abs(ABS_MT_POSITION_X, 0, 2),
        abs(ABS_MT_POSITION_Y, 0, 2),
    ];

    let (uidev, dev) = test_create_abs_device(&abs, &[]);

    assert_eq!(dev.get_num_slots(), -1);
    assert_eq!(dev.get_current_slot(), -1);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_slot_number() {
    let _guard = lock();

    const NSLOTS: i32 = 4;
    let abs = [
        abs(ABS_X, 0, 2),
        abs(ABS_Y, 0, 2),
        abs(ABS_MT_POSITION_X, 0, 2),
        abs(ABS_MT_POSITION_Y, 0, 2),
        abs(ABS_MT_SLOT, 0, NSLOTS - 1),
    ];

    let (uidev, dev) = test_create_abs_device(&abs, &[]);

    assert_eq!(dev.get_num_slots(), NSLOTS);
    assert_eq!(dev.get_current_slot(), 0);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_invalid_mt_device() {
    let _guard = lock();

    const NSLOTS: i32 = 4;
    let abs = [
        abs(ABS_X, 0, 2),
        abs(ABS_Y, 0, 2),
        abs(ABS_MT_POSITION_X, 0, 2),
        abs(ABS_MT_POSITION_Y, 0, 2),
        abs(ABS_MT_SLOT - 1, 0, 2),
        abs(ABS_MT_SLOT, 0, NSLOTS - 1),
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[]);

    assert_eq!(dev.get_num_slots(), -1);
    assert_eq!(dev.get_current_slot(), -1);
    assert_eq!(
        dev.set_slot_value(0, ABS_MT_POSITION_X, 0),
        Err(Errno::INVAL)
    );
    assert_eq!(dev.fetch_slot_value(0, ABS_MT_POSITION_X), None);

    assert!(dev.has_event_code(EV_ABS, ABS_MT_SLOT - 1));
    assert!(dev.has_event_code(EV_ABS, ABS_MT_SLOT));

    assert_eq!(dev.set_event_value(EV_ABS, ABS_MT_SLOT, 1), Ok(()));
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_SLOT), 1);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_name() {
    let _guard = lock();

    let ids = InputId {
        bustype: 1,
        vendor: 2,
        product: 3,
        version: 4,
    };

    let mut dev = Evdev::new();

    let s = dev.get_name();
    assert_eq!(s.len(), 0);

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, Some(&ids), &[(EV_REL, REL_X)])
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));
    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { dev.set_fd(uidev.get_fd()) };
    assert!(rc.is_ok(), "Failed to init device: {rc:?}");

    assert_eq!(dev.get_name(), TEST_DEVICE_NAME);

    assert_eq!(dev.get_phys(), None);

    assert_eq!(dev.get_uniq(), None);

    assert_eq!(dev.get_id_bustype(), i32::from(ids.bustype));
    assert_eq!(dev.get_id_vendor(), i32::from(ids.vendor));
    assert_eq!(dev.get_id_product(), i32::from(ids.product));
    assert_eq!(dev.get_id_version(), i32::from(ids.version));
    assert_eq!(dev.get_driver_version(), EV_VERSION);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_set_name() {
    let _guard = lock();

    let ids = InputId {
        bustype: 1,
        vendor: 2,
        product: 3,
        version: 4,
    };

    let mut dev = Evdev::new();

    dev.set_name("the name");
    dev.set_phys(Some("the phys"));
    dev.set_uniq(Some("the uniq"));

    assert_eq!(dev.get_name(), "the name");

    assert_eq!(dev.get_phys(), Some("the phys"));

    assert_eq!(dev.get_uniq(), Some("the uniq"));

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, Some(&ids), &[(EV_REL, REL_X)])
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));
    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { dev.set_fd(uidev.get_fd()) };
    assert!(rc.is_ok(), "Failed to init device: {rc:?}");

    assert_eq!(dev.get_name(), TEST_DEVICE_NAME);

    assert_eq!(dev.get_phys(), None);

    assert_eq!(dev.get_uniq(), None);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_set_ids() {
    let _guard = lock();

    let ids = InputId {
        bustype: 1,
        vendor: 2,
        product: 3,
        version: 4,
    };

    let mut dev = Evdev::new();

    dev.set_id_product(10);
    dev.set_id_vendor(20);
    dev.set_id_bustype(30);
    dev.set_id_version(40);

    assert_eq!(dev.get_id_product(), 10);
    assert_eq!(dev.get_id_vendor(), 20);
    assert_eq!(dev.get_id_bustype(), 30);
    assert_eq!(dev.get_id_version(), 40);

    let uidev = UinputDevice::new_with_events(TEST_DEVICE_NAME, Some(&ids), &[(EV_REL, REL_X)])
        .unwrap_or_else(|e| panic!("Failed to create uinput device: {e}"));
    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let rc = unsafe { dev.set_fd(uidev.get_fd()) };
    assert!(rc.is_ok(), "Failed to init device: {rc:?}");

    assert_eq!(dev.get_id_bustype(), i32::from(ids.bustype));
    assert_eq!(dev.get_id_vendor(), i32::from(ids.vendor));
    assert_eq!(dev.get_id_product(), i32::from(ids.product));
    assert_eq!(dev.get_id_version(), i32::from(ids.version));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_get_abs_info() {
    let _guard = lock();

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));

    let mut abs = InputAbsinfo {
        minimum: 0,
        maximum: 1000,
        fuzz: 1,
        flat: 2,
        resolution: 3,
        value: 0,
    };

    let _ = uidev.set_abs_bit(ABS_X, &abs);
    let _ = uidev.set_abs_bit(ABS_MT_POSITION_X, &abs);

    abs.minimum = -500;
    abs.maximum = 500;
    abs.fuzz = 10;
    abs.flat = 20;
    abs.resolution = 30;
    abs.value = 0;

    let _ = uidev.set_abs_bit(ABS_Y, &abs);
    let _ = uidev.set_abs_bit(ABS_MT_POSITION_Y, &abs);

    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create device: {rc:?}");

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let dev = unsafe { Evdev::new_from_fd(uidev.get_fd()) }.expect("Failed to init device");

    assert_eq!(dev.get_abs_minimum(ABS_MAX + 1), 0);
    assert_eq!(dev.get_abs_maximum(ABS_MAX + 1), 0);
    assert_eq!(dev.get_abs_fuzz(ABS_MAX + 1), 0);
    assert_eq!(dev.get_abs_flat(ABS_MAX + 1), 0);
    assert_eq!(dev.get_abs_resolution(ABS_MAX + 1), 0);
    assert!(dev.get_abs_info(ABS_MAX + 1).is_none());

    assert_eq!(dev.get_abs_minimum(ABS_X), 0);
    assert_eq!(dev.get_abs_maximum(ABS_X), 1000);
    assert_eq!(dev.get_abs_fuzz(ABS_X), 1);
    assert_eq!(dev.get_abs_flat(ABS_X), 2);
    assert_eq!(dev.get_abs_resolution(ABS_X), 3);
    let a = dev.get_abs_info(ABS_X).expect("ABS_X");
    assert_eq!(a.minimum, 0);
    assert_eq!(a.maximum, 1000);
    assert_eq!(a.fuzz, 1);
    assert_eq!(a.flat, 2);
    assert_eq!(a.resolution, 3);

    assert_eq!(dev.get_abs_minimum(ABS_MT_POSITION_X), 0);
    assert_eq!(dev.get_abs_maximum(ABS_MT_POSITION_X), 1000);
    assert_eq!(dev.get_abs_fuzz(ABS_MT_POSITION_X), 1);
    assert_eq!(dev.get_abs_flat(ABS_MT_POSITION_X), 2);
    assert_eq!(dev.get_abs_resolution(ABS_MT_POSITION_X), 3);
    let a = dev
        .get_abs_info(ABS_MT_POSITION_X)
        .expect("ABS_MT_POSITION_X");
    assert_eq!(a.minimum, 0);
    assert_eq!(a.maximum, 1000);
    assert_eq!(a.fuzz, 1);
    assert_eq!(a.flat, 2);
    assert_eq!(a.resolution, 3);

    assert_eq!(dev.get_abs_minimum(ABS_Y), -500);
    assert_eq!(dev.get_abs_maximum(ABS_Y), 500);
    assert_eq!(dev.get_abs_fuzz(ABS_Y), 10);
    assert_eq!(dev.get_abs_flat(ABS_Y), 20);
    assert_eq!(dev.get_abs_resolution(ABS_Y), 30);
    let a = dev.get_abs_info(ABS_Y).expect("ABS_Y");
    assert_eq!(a.minimum, -500);
    assert_eq!(a.maximum, 500);
    assert_eq!(a.fuzz, 10);
    assert_eq!(a.flat, 20);
    assert_eq!(a.resolution, 30);

    assert_eq!(dev.get_abs_minimum(ABS_MT_POSITION_Y), -500);
    assert_eq!(dev.get_abs_maximum(ABS_MT_POSITION_Y), 500);
    assert_eq!(dev.get_abs_fuzz(ABS_MT_POSITION_Y), 10);
    assert_eq!(dev.get_abs_flat(ABS_MT_POSITION_Y), 20);
    assert_eq!(dev.get_abs_resolution(ABS_MT_POSITION_Y), 30);
    let a = dev
        .get_abs_info(ABS_MT_POSITION_Y)
        .expect("ABS_MT_POSITION_Y");
    assert_eq!(a.minimum, -500);
    assert_eq!(a.maximum, 500);
    assert_eq!(a.fuzz, 10);
    assert_eq!(a.flat, 20);
    assert_eq!(a.resolution, 30);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_device_set_abs() {
    let _guard = lock();

    let abs = [
        InputAbsinfo {
            value: ABS_X as i32,
            maximum: 1000,
            ..Default::default()
        },
        InputAbsinfo {
            value: ABS_Y as i32,
            maximum: 1000,
            ..Default::default()
        },
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[]);

    dev.set_abs_minimum(ABS_X, 1);
    dev.set_abs_minimum(ABS_Y, 5);
    assert_eq!(dev.get_abs_minimum(ABS_X), 1);
    assert_eq!(dev.get_abs_minimum(ABS_Y), 5);

    dev.set_abs_maximum(ABS_X, 3000);
    dev.set_abs_maximum(ABS_Y, 5000);
    assert_eq!(dev.get_abs_maximum(ABS_X), 3000);
    assert_eq!(dev.get_abs_maximum(ABS_Y), 5000);

    dev.set_abs_fuzz(ABS_X, 3);
    dev.set_abs_fuzz(ABS_Y, 5);
    assert_eq!(dev.get_abs_fuzz(ABS_X), 3);
    assert_eq!(dev.get_abs_fuzz(ABS_Y), 5);

    dev.set_abs_flat(ABS_X, 8);
    dev.set_abs_flat(ABS_Y, 15);
    assert_eq!(dev.get_abs_flat(ABS_X), 8);
    assert_eq!(dev.get_abs_flat(ABS_Y), 15);

    dev.set_abs_resolution(ABS_X, 80);
    dev.set_abs_resolution(ABS_Y, 150);
    assert_eq!(dev.get_abs_resolution(ABS_X), 80);
    assert_eq!(dev.get_abs_resolution(ABS_Y), 150);

    let a = InputAbsinfo {
        value: 0,
        minimum: 10,
        maximum: 100,
        fuzz: 13,
        flat: 1,
        resolution: 16,
    };

    dev.set_abs_info(ABS_X, &a);
    assert_eq!(dev.get_abs_info(ABS_X), Some(&a));

    dev.set_abs_minimum(ABS_Z, 10);
    assert!(!dev.has_event_code(EV_ABS, ABS_Z));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_device_enable_bit() {
    let _guard = lock();

    let mut abs = InputAbsinfo {
        value: ABS_X as i32,
        minimum: 0,
        maximum: 2,
        ..Default::default()
    };

    let (uidev, mut dev) = test_create_abs_device(&[abs], &[]);

    assert!(!dev.has_event_code(EV_ABS, ABS_Y));
    assert!(!dev.has_event_type(EV_REL));
    assert!(!dev.has_event_code(EV_REL, REL_X));

    abs.minimum = 0;
    abs.maximum = 100;
    abs.fuzz = 1;
    abs.flat = 2;
    abs.resolution = 3;

    assert_eq!(
        dev.enable_event_code(EV_ABS, ABS_Y, Some(CodeData::Abs(abs))),
        Ok(())
    );
    assert!(dev.has_event_code(EV_ABS, ABS_Y));

    assert_eq!(dev.enable_event_type(EV_REL), Ok(()));
    assert!(dev.has_event_type(EV_REL));
    assert!(!dev.has_event_code(EV_REL, REL_X));

    assert_eq!(dev.enable_event_code(EV_REL, REL_X, None), Ok(()));
    assert!(dev.has_event_code(EV_REL, REL_X));

    // make sure kernel device is unchanged
    // SAFETY: `uidev` owns the fd and outlives `dev2`.
    let rc = unsafe { Evdev::new_from_fd(uidev.get_fd()) };
    let dev2 = rc.unwrap_or_else(|e| panic!("Failed to init device: {e}"));
    assert!(dev2.has_event_code(EV_ABS, ABS_X));
    assert!(!dev2.has_event_code(EV_ABS, ABS_Y));
    assert!(!dev2.has_event_type(EV_REL));
    assert!(!dev2.has_event_code(EV_REL, REL_X));
    drop(dev2);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_enable_bit_invalid() {
    let _guard = lock();

    let abs = InputAbsinfo {
        value: ABS_X as i32,
        minimum: 0,
        maximum: 1,
        ..Default::default()
    };

    let (uidev, mut dev) = test_create_abs_device(&[abs], &[]);

    assert_eq!(
        dev.enable_event_code(EV_ABS, ABS_MAX + 1, Some(CodeData::Abs(abs))),
        Err(Errno::INVAL)
    );
    assert_eq!(
        dev.enable_event_code(EV_MAX + 1, ABS_MAX + 1, Some(CodeData::Abs(abs))),
        Err(Errno::INVAL)
    );
    assert_eq!(dev.enable_event_type(EV_MAX + 1), Err(Errno::INVAL));
    // there's a gap between EV_SW and EV_LED
    assert_eq!(dev.enable_event_type(EV_LED - 1), Err(Errno::INVAL));
    assert_eq!(
        dev.enable_event_code(EV_LED - 1, 0, None),
        Err(Errno::INVAL)
    );

    assert_eq!(
        dev.enable_event_code(EV_ABS, ABS_Y, None),
        Err(Errno::INVAL)
    );
    assert_eq!(
        dev.enable_event_code(EV_REP, REP_DELAY, None),
        Err(Errno::INVAL)
    );
    assert_eq!(
        dev.enable_event_code(EV_REL, REL_X, Some(CodeData::Abs(abs))),
        Err(Errno::INVAL)
    );

    drop(uidev);
    drop(dev);
}

#[test]
fn test_device_disable_bit() {
    let _guard = lock();

    let abs = [
        InputAbsinfo {
            value: ABS_X as i32,
            minimum: 0,
            maximum: 1,
            ..Default::default()
        },
        InputAbsinfo {
            value: ABS_Y as i32,
            minimum: 0,
            maximum: 1,
            ..Default::default()
        },
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_REL, REL_X), (EV_REL, REL_Y)]);

    assert!(dev.has_event_code(EV_ABS, ABS_X));
    assert!(dev.has_event_code(EV_ABS, ABS_Y));
    assert!(dev.has_event_type(EV_REL));
    assert!(dev.has_event_code(EV_REL, REL_X));
    assert!(dev.has_event_code(EV_REL, REL_Y));

    assert_eq!(dev.disable_event_code(EV_ABS, ABS_Y), Ok(()));
    assert!(!dev.has_event_code(EV_ABS, ABS_Y));

    assert_eq!(dev.disable_event_code(EV_REL, REL_X), Ok(()));
    assert!(!dev.has_event_code(EV_REL, REL_X));
    assert!(dev.has_event_code(EV_REL, REL_Y));
    assert!(dev.has_event_type(EV_REL));

    assert_eq!(dev.disable_event_type(EV_REL), Ok(()));
    assert!(!dev.has_event_type(EV_REL));
    assert!(!dev.has_event_code(EV_REL, REL_X));
    assert!(!dev.has_event_code(EV_REL, REL_Y));

    // make sure kernel device is unchanged
    // SAFETY: `uidev` owns the fd and outlives `dev2`.
    let rc = unsafe { Evdev::new_from_fd(uidev.get_fd()) };
    let dev2 = rc.unwrap_or_else(|e| panic!("Failed to init device: {e}"));
    assert!(dev2.has_event_code(EV_ABS, ABS_X));
    assert!(dev2.has_event_code(EV_ABS, ABS_Y));
    assert!(dev2.has_event_type(EV_REL));
    assert!(dev2.has_event_code(EV_REL, REL_X));
    assert!(dev2.has_event_code(EV_REL, REL_Y));
    drop(dev2);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_disable_bit_invalid() {
    let _guard = lock();

    let abs = InputAbsinfo {
        value: ABS_X as i32,
        minimum: 0,
        maximum: 1,
        ..Default::default()
    };

    let (uidev, mut dev) = test_create_abs_device(&[abs], &[]);

    // there's a gap between EV_SW and EV_LED
    assert_eq!(dev.disable_event_type(EV_LED - 1), Err(Errno::INVAL));
    assert_eq!(dev.disable_event_code(EV_LED - 1, 0), Err(Errno::INVAL));
    assert_eq!(
        dev.disable_event_code(EV_ABS, ABS_MAX + 1),
        Err(Errno::INVAL)
    );
    assert_eq!(
        dev.disable_event_code(EV_MAX + 1, ABS_MAX + 1),
        Err(Errno::INVAL)
    );
    assert_eq!(dev.disable_event_type(EV_MAX + 1), Err(Errno::INVAL));
    assert_eq!(dev.disable_event_type(EV_SYN), Err(Errno::INVAL));
    assert_eq!(
        dev.disable_event_code(EV_SYN, SYN_REPORT),
        Err(Errno::INVAL)
    );

    drop(uidev);
    drop(dev);
}

#[test]
fn test_device_kernel_change_axis() {
    let _guard = lock();

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));

    let mut abs = InputAbsinfo {
        minimum: 0,
        maximum: 1000,
        fuzz: 1,
        flat: 2,
        resolution: 3,
        value: 0,
    };

    let _ = uidev.set_abs_bit(ABS_X, &abs);

    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create device: {rc:?}");

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let mut dev = unsafe { Evdev::new_from_fd(uidev.get_fd()) }.expect("Failed to init device");

    assert_eq!(dev.get_abs_minimum(ABS_X), 0);
    assert_eq!(dev.get_abs_maximum(ABS_X), 1000);
    assert_eq!(dev.get_abs_fuzz(ABS_X), 1);
    assert_eq!(dev.get_abs_flat(ABS_X), 2);
    assert_eq!(dev.get_abs_resolution(ABS_X), 3);

    abs.minimum = 500;
    abs.maximum = 5000;
    abs.fuzz = 10;
    abs.flat = 20;
    abs.resolution = 30;
    let rc = dev.kernel_set_abs_info(ABS_X, &abs);
    assert_eq!(rc, Ok(()));

    assert_eq!(dev.get_abs_minimum(ABS_X), 500);
    assert_eq!(dev.get_abs_maximum(ABS_X), 5000);
    assert_eq!(dev.get_abs_fuzz(ABS_X), 10);
    assert_eq!(dev.get_abs_flat(ABS_X), 20);
    assert_eq!(dev.get_abs_resolution(ABS_X), 30);

    // make sure kernel device is changed
    // SAFETY: `uidev` owns the fd and outlives `dev2`.
    let rc = unsafe { Evdev::new_from_fd(uidev.get_fd()) };
    let dev2 = rc.unwrap_or_else(|e| panic!("Failed to init device: {e}"));
    assert_eq!(dev2.get_abs_minimum(ABS_X), 500);
    assert_eq!(dev2.get_abs_maximum(ABS_X), 5000);
    assert_eq!(dev2.get_abs_fuzz(ABS_X), 10);
    assert_eq!(dev2.get_abs_flat(ABS_X), 20);
    assert_eq!(dev2.get_abs_resolution(ABS_X), 30);
    drop(dev2);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_kernel_change_axis_invalid() {
    let _guard = lock();

    let mut uidev = UinputDevice::new(Some(TEST_DEVICE_NAME));

    // FIXME: value is unused, we can't test resolution
    let abs = InputAbsinfo {
        minimum: 0,
        maximum: 1000,
        fuzz: 1,
        flat: 2,
        resolution: 3,
        value: 0,
    };

    let _ = uidev.set_abs_bit(ABS_X, &abs);

    let rc = uidev.create();
    assert!(rc.is_ok(), "Failed to create device: {rc:?}");

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let mut dev = unsafe { Evdev::new_from_fd(uidev.get_fd()) }.expect("Failed to init device");

    let rc = dev.kernel_set_abs_info(ABS_MAX + 1, &abs);
    assert_eq!(rc, Err(Errno::INVAL));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_device_kernel_set_abs_invalid_fd() {
    let _guard = lock();

    set_log_function(Some(test_logfunc_ignore_error()));

    let abs = [
        InputAbsinfo {
            value: ABS_X as i32,
            maximum: 1000,
            ..Default::default()
        },
        InputAbsinfo {
            value: ABS_Y as i32,
            maximum: 1000,
            ..Default::default()
        },
    ];
    let a = InputAbsinfo::default();

    let mut dev = Evdev::new();
    let rc = dev.kernel_set_abs_info(ABS_X, &a);
    assert_eq!(rc, Err(Errno::BADF));
    drop(dev);

    let (uidev, mut dev) = test_create_abs_device(&abs, &[]);

    // SAFETY: a negative fd is only stored.
    let _ = unsafe { dev.change_fd(-2) };
    let rc = dev.kernel_set_abs_info(ABS_X, &a);
    assert_eq!(rc, Err(Errno::BADF));

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_led_valid() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(&[
        (EV_LED, LED_NUML),
        (EV_LED, LED_CAPSL),
        (EV_LED, LED_COMPOSE),
    ]);

    let rc = dev.kernel_set_led_value(LED_NUML, LedValue::On);
    assert_eq!(rc, Ok(()));
    let rc = dev.kernel_set_led_value(LED_NUML, LedValue::Off);
    assert_eq!(rc, Ok(()));

    let rc = dev.kernel_set_led_values(&[
        (LED_NUML, LedValue::Off),
        (LED_CAPSL, LedValue::On),
        (LED_COMPOSE, LedValue::Off),
    ]);
    assert_eq!(rc, Ok(()));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_NUML));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_CAPSL));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_COMPOSE));

    let rc = dev.kernel_set_led_values(&[
        (LED_NUML, LedValue::On),
        (LED_CAPSL, LedValue::Off),
        (LED_COMPOSE, LedValue::On),
    ]);
    assert_eq!(rc, Ok(()));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_NUML));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_CAPSL));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_COMPOSE));

    // make sure we ignore unset leds
    let rc = dev.kernel_set_led_values(&[
        (LED_NUML, LedValue::On),
        (LED_CAPSL, LedValue::Off),
        (LED_SCROLLL, LedValue::Off),
        (LED_COMPOSE, LedValue::On),
    ]);
    assert_eq!(rc, Ok(()));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_NUML));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_CAPSL));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_COMPOSE));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_led_invalid() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(&[
        (EV_LED, LED_NUML),
        (EV_LED, LED_CAPSL),
        (EV_LED, LED_COMPOSE),
    ]);

    let rc = dev.kernel_set_led_value(LED_MAX + 1, LedValue::On);
    assert_eq!(rc, Err(Errno::INVAL));

    let rc = dev.kernel_set_led_value(LED_NUML, LedValue(LedValue::Off.0 + 1));
    assert_eq!(rc, Err(Errno::INVAL));

    let rc = dev.kernel_set_led_value(LED_SCROLLL, LedValue::On);
    assert_eq!(rc, Ok(()));

    let rc = dev.kernel_set_led_values(&[(LED_NUML, LedValue(LedValue::Off.0 + 1))]);
    assert_eq!(rc, Err(Errno::INVAL));

    let rc = dev.kernel_set_led_values(&[
        (LED_MAX + 1, LedValue::On),
        (LED_NUML, LedValue(LedValue::Off.0 + 1)),
    ]);
    assert_eq!(rc, Err(Errno::INVAL));

    let rc = dev.kernel_set_led_values(&[(LED_SCROLLL, LedValue::Off)]);
    assert_eq!(rc, Ok(()));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_led_same() {
    let _guard = lock();

    let (uidev, mut dev) = test_create_device(&[
        (EV_LED, LED_NUML),
        (EV_LED, LED_CAPSL),
        (EV_LED, LED_COMPOSE),
    ]);

    // more than LED_CNT
    let leds: Vec<(u16, LedValue)> = (0..24)
        .map(|i| {
            (
                LED_NUML,
                if i % 2 == 0 {
                    LedValue::Off
                } else {
                    LedValue::On
                },
            )
        })
        .collect();
    let rc = dev.kernel_set_led_values(&leds);
    assert_eq!(rc, Ok(()));
    assert_eq!(1, dev.get_event_value(EV_LED, LED_NUML));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_CAPSL));
    assert_eq!(0, dev.get_event_value(EV_LED, LED_COMPOSE));

    drop(dev);
    drop(uidev);
}
