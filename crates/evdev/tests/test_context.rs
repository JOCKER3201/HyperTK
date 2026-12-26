// Ported from libevdev 1.13.7 (MIT):
//   test/test-context.c
// See LICENSES/libevdev-MIT.txt.

use hypertk_evdev::*;

#[test]
fn test_info() {
    let mut d = Evdev::new();

    d.set_name("some name");
    assert_eq!(d.get_name(), "some name");
    d.set_phys(Some("physical"));
    assert_eq!(d.get_phys(), Some("physical"));
    d.set_uniq(Some("very unique"));
    assert_eq!(d.get_uniq(), Some("very unique"));

    d.set_id_bustype(1);
    d.set_id_vendor(2);
    d.set_id_product(3);
    d.set_id_version(4);
    assert_eq!(d.get_id_bustype(), 1);
    assert_eq!(d.get_id_vendor(), 2);
    assert_eq!(d.get_id_product(), 3);
    assert_eq!(d.get_id_version(), 4);
}

#[test]
fn test_properties() {
    for prop in 0..INPUT_PROP_CNT {
        let mut d = Evdev::new();

        assert!(!d.has_property(prop));
        let _ = d.enable_property(prop);
        assert!(d.has_property(prop));
    }
}

#[test]
fn test_bits() {
    for type_ in 1..EV_CNT {
        let max = event_type_get_max(type_);

        if max == -1 {
            continue;
        }

        for code in 0..=max as u16 {
            let mut d = Evdev::new();
            let abs = InputAbsinfo {
                value: 0,
                minimum: 10,
                maximum: 20,
                fuzz: 30,
                flat: 40,
                resolution: 50,
            };
            let data = if type_ == EV_ABS || type_ == EV_REP {
                Some(CodeData::Abs(abs))
            } else {
                None
            };

            assert!(!d.has_event_code(type_, code));
            let _ = d.enable_event_code(type_, code, data);
            assert!(d.has_event_code(type_, code));
        }
    }
}

#[test]
fn test_mt_slots_enable_disable() {
    let mut d = Evdev::new();
    let mut abs = InputAbsinfo {
        maximum: 5,
        ..Default::default()
    };

    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 6);

    let _ = d.disable_event_code(EV_ABS, ABS_MT_SLOT);
    assert!(!d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), -1);

    abs.maximum = 2;
    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 3);
}

#[test]
fn test_mt_slots_increase_decrease() {
    let mut d = Evdev::new();
    let mut abs = InputAbsinfo {
        maximum: 5,
        ..Default::default()
    };

    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 6);

    abs.maximum = 2;
    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 3);

    abs.maximum = 6;
    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 7);

    abs.maximum = 10;
    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));
    assert!(d.has_event_code(EV_ABS, ABS_MT_SLOT));
    assert_eq!(d.get_num_slots(), 11);
}

#[test]
fn test_mt_tracking_id() {
    let mut d = Evdev::new();
    let abs = InputAbsinfo {
        maximum: 5,
        ..Default::default()
    };

    let _ = d.enable_event_code(EV_ABS, ABS_MT_SLOT, Some(CodeData::Abs(abs)));

    // Not yet enabled, so 0. This is technically undefined
    for _slot in 0..5 {
        assert_eq!(d.get_slot_value(0, ABS_MT_TRACKING_ID), 0);
    }

    let _ = d.enable_event_code(EV_ABS, ABS_MT_TRACKING_ID, Some(CodeData::Abs(abs)));

    for _slot in 0..5 {
        assert_eq!(d.get_slot_value(0, ABS_MT_TRACKING_ID), -1);
    }
}
