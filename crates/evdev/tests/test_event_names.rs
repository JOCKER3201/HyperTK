// Ported from libevdev 1.13.7 (MIT):
//   test/test-event-names.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: NULL results are `None`; codes are `u16`.

use hypertk_evdev::*;

#[test]
fn test_limits() {
    assert!(event_type_get_name(EV_MAX + 1).is_none());
    assert!(event_code_get_name(EV_ABS, ABS_MAX + 1).is_none());
    assert!(event_code_get_name(EV_REL, REL_MAX + 1).is_none());
    assert!(event_code_get_name(EV_KEY, KEY_MAX + 1).is_none());
    assert!(event_code_get_name(EV_LED, LED_MAX + 1).is_none());
    assert!(event_code_get_name(EV_SW, SW_MAX + 1).is_none());
    assert!(event_code_get_name(EV_MSC, MSC_MAX + 1).is_none());
    assert!(event_code_get_name(EV_SND, SND_MAX + 1).is_none());
    assert!(event_code_get_name(EV_REP, REP_MAX + 1).is_none());
    assert!(event_code_get_name(EV_FF, FF_MAX + 1).is_none());
    assert!(event_code_get_name(EV_MAX + 1, 0).is_none());
    assert!(event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_MAX + 1).is_none());
}

#[test]
fn test_type_name() {
    assert_eq!(event_type_get_name(EV_SYN), Some("EV_SYN"));
    assert_eq!(event_type_get_name(EV_REL), Some("EV_REL"));
    assert_eq!(event_type_get_name(EV_ABS), Some("EV_ABS"));
    assert_eq!(event_type_get_name(EV_MSC), Some("EV_MSC"));
    assert_eq!(event_type_get_name(EV_SW), Some("EV_SW"));
    assert_eq!(event_type_get_name(EV_LED), Some("EV_LED"));
    assert_eq!(event_type_get_name(EV_SND), Some("EV_SND"));
    assert_eq!(event_type_get_name(EV_REP), Some("EV_REP"));
    assert_eq!(event_type_get_name(EV_FF), Some("EV_FF"));
    assert_eq!(event_type_get_name(EV_PWR), Some("EV_PWR"));
    assert_eq!(event_type_get_name(EV_FF_STATUS), Some("EV_FF_STATUS"));
    assert_eq!(event_type_get_name(EV_MAX), Some("EV_MAX"));
}

#[test]
fn test_code_abs_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_ABS, ABS_X), Some("ABS_X"));
    assert_eq!(event_code_get_name(EV_ABS, ABS_Y), Some("ABS_Y"));

    assert_eq!(
        event_code_get_name(EV_ABS, ABS_MT_SLOT),
        Some("ABS_MT_SLOT")
    );
    assert_eq!(event_code_get_name(EV_ABS, ABS_MISC), Some("ABS_MISC"));
    assert_eq!(event_code_get_name(EV_ABS, ABS_MAX), Some("ABS_MAX"));

    assert!(event_code_get_name(EV_ABS, ABS_MAX - 1).is_none());
}

#[test]
fn test_code_rel_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_REL, REL_X), Some("REL_X"));
    assert_eq!(event_code_get_name(EV_REL, REL_Y), Some("REL_Y"));
    assert_eq!(event_code_get_name(EV_REL, REL_MISC), Some("REL_MISC"));
    assert_eq!(event_code_get_name(EV_REL, REL_MAX), Some("REL_MAX"));

    assert!(event_code_get_name(EV_REL, REL_MAX - 1).is_none());
}

#[test]
fn test_code_key_name() {
    // pick out a few only
    assert_eq!(
        event_code_get_name(EV_KEY, KEY_RESERVED),
        Some("KEY_RESERVED")
    );
    assert_eq!(event_code_get_name(EV_KEY, KEY_ESC), Some("KEY_ESC"));
    assert_eq!(event_code_get_name(EV_KEY, KEY_1), Some("KEY_1"));
    assert_eq!(event_code_get_name(EV_KEY, KEY_2), Some("KEY_2"));
    assert_eq!(
        event_code_get_name(EV_KEY, KEY_UNKNOWN),
        Some("KEY_UNKNOWN")
    );

    assert_eq!(event_code_get_name(EV_KEY, BTN_0), Some("BTN_0"));
    assert_eq!(event_code_get_name(EV_KEY, BTN_LEFT), Some("BTN_LEFT"));
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_TRIGGER),
        Some("BTN_TRIGGER")
    );
    assert_eq!(event_code_get_name(EV_KEY, BTN_A), Some("BTN_SOUTH"));
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_TOOL_PEN),
        Some("BTN_TOOL_PEN")
    );

    assert_eq!(
        event_code_get_name(EV_KEY, KEY_TOUCHPAD_TOGGLE),
        Some("KEY_TOUCHPAD_TOGGLE")
    );
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_TRIGGER_HAPPY),
        Some("BTN_TRIGGER_HAPPY1")
    );

    assert_eq!(event_code_get_name(EV_KEY, KEY_MAX), Some("KEY_MAX"));
    assert!(event_code_get_name(EV_KEY, KEY_MAX - 1).is_none());

    // special cases that resolve to something else
    assert_eq!(
        event_code_get_name(EV_KEY, KEY_HANGUEL),
        Some("KEY_HANGEUL")
    );
    assert_eq!(
        event_code_get_name(EV_KEY, KEY_SCREENLOCK),
        Some("KEY_COFFEE")
    );
    assert_eq!(event_code_get_name(EV_KEY, BTN_MISC), Some("BTN_0"));
    assert_eq!(event_code_get_name(EV_KEY, BTN_MOUSE), Some("BTN_LEFT"));
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_JOYSTICK),
        Some("BTN_TRIGGER")
    );
    assert_eq!(event_code_get_name(EV_KEY, BTN_GAMEPAD), Some("BTN_SOUTH"));
    assert_eq!(event_code_get_name(EV_KEY, BTN_DIGI), Some("BTN_TOOL_PEN"));
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_WHEEL),
        Some("BTN_GEAR_DOWN")
    );
    assert_eq!(
        event_code_get_name(EV_KEY, BTN_TRIGGER_HAPPY),
        Some("BTN_TRIGGER_HAPPY1")
    );
}

#[test]
fn test_code_led_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_LED, LED_NUML), Some("LED_NUML"));
    assert_eq!(event_code_get_name(EV_LED, LED_KANA), Some("LED_KANA"));
    assert_eq!(event_code_get_name(EV_LED, LED_MAX), Some("LED_MAX"));

    assert!(event_code_get_name(EV_LED, LED_MAX - 1).is_none());
}

#[test]
fn test_code_snd_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_SND, SND_CLICK), Some("SND_CLICK"));
    assert_eq!(event_code_get_name(EV_SND, SND_TONE), Some("SND_TONE"));
    assert_eq!(event_code_get_name(EV_SND, SND_MAX), Some("SND_MAX"));

    assert!(event_code_get_name(EV_SND, SND_MAX - 1).is_none());
}

#[test]
fn test_code_rep_name() {
    assert_eq!(event_code_get_name(EV_REP, REP_DELAY), Some("REP_DELAY"));
    assert_eq!(event_code_get_name(EV_REP, REP_PERIOD), Some("REP_PERIOD"));
    assert_eq!(event_code_get_name(EV_REP, REP_MAX), Some("REP_PERIOD"));
}

#[test]
fn test_code_msc_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_MSC, MSC_SERIAL), Some("MSC_SERIAL"));
    assert_eq!(event_code_get_name(EV_MSC, MSC_RAW), Some("MSC_RAW"));
    assert_eq!(
        event_code_get_name(EV_MSC, MSC_TIMESTAMP),
        Some("MSC_TIMESTAMP")
    );
    assert_eq!(event_code_get_name(EV_MSC, MSC_MAX), Some("MSC_MAX"));

    assert!(event_code_get_name(EV_MSC, MSC_MAX - 1).is_none());
}

#[test]
fn test_code_sw_name() {
    // pick out a few only
    assert_eq!(event_code_get_name(EV_SW, SW_LID), Some("SW_LID"));
    assert_eq!(
        event_code_get_name(EV_SW, SW_RFKILL_ALL),
        Some("SW_RFKILL_ALL")
    );
    assert_eq!(
        event_code_get_name(EV_SW, SW_LINEIN_INSERT),
        Some("SW_LINEIN_INSERT")
    );
    assert_eq!(
        event_code_get_name(EV_SW, SW_PEN_INSERTED),
        Some("SW_PEN_INSERTED")
    );
    assert_eq!(event_code_get_name(EV_SW, SW_MAX), Some("SW_USB_INSERT"));
}

#[test]
fn test_code_ff_name() {
    // pick out a few only
    assert_eq!(
        event_code_get_name(EV_FF, FF_STATUS_STOPPED),
        Some("FF_STATUS_STOPPED")
    );
    assert_eq!(event_code_get_name(EV_FF, FF_FRICTION), Some("FF_FRICTION"));
    assert_eq!(event_code_get_name(EV_FF, FF_CUSTOM), Some("FF_CUSTOM"));
    assert_eq!(event_code_get_name(EV_FF, FF_MAX), Some("FF_MAX"));

    assert!(event_code_get_name(EV_FF, FF_MAX - 1).is_none());
}

#[test]
fn test_code_syn_name() {
    assert_eq!(event_code_get_name(EV_SYN, SYN_REPORT), Some("SYN_REPORT"));
    assert_eq!(event_code_get_name(EV_SYN, SYN_CONFIG), Some("SYN_CONFIG"));
    assert_eq!(
        event_code_get_name(EV_SYN, SYN_MT_REPORT),
        Some("SYN_MT_REPORT")
    );
    assert_eq!(
        event_code_get_name(EV_SYN, SYN_DROPPED),
        Some("SYN_DROPPED")
    );
    assert_eq!(event_code_get_name(EV_SYN, SYN_MAX), Some("SYN_MAX"));
}

#[test]
fn test_value_name() {
    for type_ in 0..EV_MAX {
        let max = event_type_get_max(type_);

        if max == -1 {
            continue;
        }

        for code in 0..max as u16 {
            if type_ == EV_ABS && code == ABS_MT_TOOL_TYPE {
                continue;
            }

            for value in 0..0xff {
                assert!(event_value_get_name(type_, code, value).is_none());
            }
        }
    }

    assert_eq!(
        event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_FINGER),
        Some("MT_TOOL_FINGER")
    );
    assert_eq!(
        event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM),
        Some("MT_TOOL_PALM")
    );
    assert_eq!(
        event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PEN),
        Some("MT_TOOL_PEN")
    );
    assert_eq!(
        event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_MAX),
        Some("MT_TOOL_MAX")
    );
    assert!(event_value_get_name(EV_ABS, ABS_MT_TOOL_TYPE, -1).is_none());
}

#[test]
fn test_prop_name() {
    assert_eq!(
        property_get_name(INPUT_PROP_POINTER),
        Some("INPUT_PROP_POINTER")
    );
    assert_eq!(
        property_get_name(INPUT_PROP_DIRECT),
        Some("INPUT_PROP_DIRECT")
    );
    assert_eq!(
        property_get_name(INPUT_PROP_BUTTONPAD),
        Some("INPUT_PROP_BUTTONPAD")
    );
    assert_eq!(
        property_get_name(INPUT_PROP_SEMI_MT),
        Some("INPUT_PROP_SEMI_MT")
    );
    assert_eq!(property_get_name(INPUT_PROP_MAX), Some("INPUT_PROP_MAX"));

    assert!(property_get_name(INPUT_PROP_MAX - 1).is_none());
    assert!(property_get_name(INPUT_PROP_MAX + 1).is_none());
}

#[test]
fn test_event_type_max() {
    assert_eq!(event_type_get_max(EV_ABS), i32::from(ABS_MAX));
    assert_eq!(event_type_get_max(EV_REL), i32::from(REL_MAX));
    assert_eq!(event_type_get_max(EV_KEY), i32::from(KEY_MAX));

    assert_eq!(event_type_get_max(EV_MAX - 1), -1);
    assert_eq!(event_type_get_max(EV_MAX + 1), -1);
}

#[test]
fn test_event_type() {
    let ev = InputEvent {
        type_: EV_REL,
        ..Default::default()
    };

    assert!(event_is_type(&ev, EV_REL));
    for i in 0..EV_CNT {
        if i == ev.type_ {
            continue;
        }
        assert!(!event_is_type(&ev, i));
    }
    assert!(!event_is_type(&ev, EV_MAX + 1));
}

#[test]
fn test_event_code() {
    let mut ev = InputEvent {
        type_: EV_REL,
        code: REL_Y,
        ..Default::default()
    };

    assert!(event_is_code(&ev, EV_REL, REL_Y));
    let mut i = 0;
    while i < EV_CNT {
        if i == ev.type_ || i == EV_SYN {
            i += 1;
            continue;
        }

        // upstream increments i in the inner loop; kept as is
        let j = 0;
        while j < event_type_get_max(i) {
            assert!(!event_is_code(&ev, i, j as u16));
            i += 1;
        }
        i += 1;
    }
    assert!(!event_is_code(&ev, EV_MAX + 1, ev.code));
    assert!(!event_is_code(&ev, EV_REL, REL_MAX + 1));

    ev.type_ = EV_SYN;
    ev.code = SYN_REPORT;
    assert!(event_is_code(&ev, EV_SYN, SYN_REPORT));
    assert!(!event_is_code(&ev, EV_SYN, SYN_DROPPED));
}
