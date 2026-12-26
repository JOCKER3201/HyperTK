// Ported from libevdev 1.13.7 (MIT):
//   test/test-event-codes.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: -1 results are `None`.

use hypertk_evdev::*;

#[test]
fn test_type_names() {
    assert_eq!(event_type_from_name("EV_SYN"), Some(EV_SYN));
    assert_eq!(event_type_from_name("EV_KEY"), Some(EV_KEY));
    assert_eq!(event_type_from_name("EV_REL"), Some(EV_REL));
    assert_eq!(event_type_from_name("EV_ABS"), Some(EV_ABS));
    assert_eq!(event_type_from_name("EV_MSC"), Some(EV_MSC));
    assert_eq!(event_type_from_name("EV_SND"), Some(EV_SND));
    assert_eq!(event_type_from_name("EV_SW"), Some(EV_SW));
    assert_eq!(event_type_from_name("EV_LED"), Some(EV_LED));
    assert_eq!(event_type_from_name("EV_REP"), Some(EV_REP));
    assert_eq!(event_type_from_name("EV_FF"), Some(EV_FF));
    assert_eq!(event_type_from_name("EV_FF_STATUS"), Some(EV_FF_STATUS));
    assert_eq!(event_type_from_name("EV_MAX"), Some(EV_MAX));

    assert_eq!(event_type_from_name_n("EV_SYNTAX", 6), Some(EV_SYN));
    assert_eq!(event_type_from_name_n("EV_REPTILE", 6), Some(EV_REP));
}

#[test]
fn test_type_names_invalid() {
    assert_eq!(event_type_from_name("EV_Syn"), None);
    assert_eq!(event_type_from_name("ev_SYN"), None);
    assert_eq!(event_type_from_name("SYN"), None);
    assert_eq!(event_type_from_name("EV_SYNTAX"), None);

    assert_eq!(event_type_from_name_n("EV_SYN", 5), None);
    assert_eq!(event_type_from_name_n("EV_REPTILE", 7), None);
}

#[test]
fn test_type_name_lookup() {
    assert_eq!(event_type_from_code_name("SYN_REPORT"), Some(EV_SYN));
    assert_eq!(event_type_from_code_name("KEY_A"), Some(EV_KEY));
    assert_eq!(event_type_from_code_name("REL_Z"), Some(EV_REL));
    assert_eq!(event_type_from_code_name("ABS_Z"), Some(EV_ABS));
    assert_eq!(event_type_from_code_name("MSC_SERIAL"), Some(EV_MSC));
    assert_eq!(event_type_from_code_name("SND_TONE"), Some(EV_SND));
    assert_eq!(event_type_from_code_name("SW_TABLET_MODE"), Some(EV_SW));
    assert_eq!(event_type_from_code_name("LED_CHARGING"), Some(EV_LED));
    assert_eq!(event_type_from_code_name("REP_PERIOD"), Some(EV_REP));
    assert_eq!(event_type_from_code_name("FF_SPRING"), Some(EV_FF));
    assert_eq!(
        event_type_from_code_name("FF_STATUS_STOPPED"),
        Some(EV_FF_STATUS)
    );

    assert_eq!(event_type_from_code_name_n("KEY_1zzzzz", 5), Some(EV_KEY));
    assert_eq!(event_type_from_code_name_n("ABS_Zooom", 5), Some(EV_ABS));

    assert_eq!(event_type_from_code_name("KEY_MAX"), Some(EV_KEY));
    assert_eq!(event_type_from_code_name("REL_MAX"), Some(EV_REL));
    assert_eq!(event_type_from_code_name("ABS_MAX"), Some(EV_ABS));
}

#[test]
fn test_type_name_lookup_invalid() {
    assert_eq!(event_type_from_name("SYN_REPORTED"), None);
    assert_eq!(event_type_from_name("syn_blah"), None);
    assert_eq!(event_type_from_name("SYN_"), None);
    assert_eq!(event_type_from_name("KEY_BANANA"), None);

    assert_eq!(event_type_from_name_n("KEY_BA", 6), None);
    assert_eq!(event_type_from_name_n("KEY_BLAH", 8), None);
}

#[test]
fn test_code_names() {
    assert_eq!(event_code_from_name(EV_SYN, "SYN_REPORT"), Some(SYN_REPORT));
    assert_eq!(event_code_from_name(EV_ABS, "ABS_X"), Some(ABS_X));
    assert_eq!(event_code_from_name(EV_KEY, "BTN_A"), Some(BTN_A));
    assert_eq!(event_code_from_name(EV_KEY, "KEY_A"), Some(KEY_A));
    assert_eq!(event_code_from_name(EV_REL, "REL_X"), Some(REL_X));
    assert_eq!(event_code_from_name(EV_MSC, "MSC_RAW"), Some(MSC_RAW));
    assert_eq!(event_code_from_name(EV_LED, "LED_KANA"), Some(LED_KANA));
    assert_eq!(event_code_from_name(EV_SND, "SND_BELL"), Some(SND_BELL));
    assert_eq!(event_code_from_name(EV_REP, "REP_DELAY"), Some(REP_DELAY));
    assert_eq!(
        event_code_from_name(EV_SYN, "SYN_DROPPED"),
        Some(SYN_DROPPED)
    );
    assert_eq!(
        event_code_from_name(EV_KEY, "KEY_RESERVED"),
        Some(KEY_RESERVED)
    );
    assert_eq!(event_code_from_name(EV_KEY, "BTN_0"), Some(BTN_0));
    assert_eq!(event_code_from_name(EV_KEY, "KEY_0"), Some(KEY_0));
    assert_eq!(event_code_from_name(EV_FF, "FF_GAIN"), Some(FF_GAIN));
    assert_eq!(
        event_code_from_name(EV_FF_STATUS, "FF_STATUS_MAX"),
        Some(FF_STATUS_MAX)
    );
    assert_eq!(
        event_code_from_name(EV_SW, "SW_PEN_INSERTED"),
        Some(SW_PEN_INSERTED)
    );

    assert_eq!(event_code_from_name_n(EV_ABS, "ABS_YXZ", 5), Some(ABS_Y));
}

#[test]
fn test_code_name_lookup() {
    // Same as test_code_names() but without the type
    assert_eq!(event_code_from_code_name("SYN_REPORT"), Some(SYN_REPORT));
    assert_eq!(event_code_from_code_name("ABS_X"), Some(ABS_X));
    assert_eq!(event_code_from_code_name("BTN_A"), Some(BTN_A));
    assert_eq!(event_code_from_code_name("KEY_A"), Some(KEY_A));
    assert_eq!(event_code_from_code_name("REL_X"), Some(REL_X));
    assert_eq!(event_code_from_code_name("MSC_RAW"), Some(MSC_RAW));
    assert_eq!(event_code_from_code_name("LED_KANA"), Some(LED_KANA));
    assert_eq!(event_code_from_code_name("SND_BELL"), Some(SND_BELL));
    assert_eq!(event_code_from_code_name("REP_DELAY"), Some(REP_DELAY));
    assert_eq!(event_code_from_code_name("SYN_DROPPED"), Some(SYN_DROPPED));
    assert_eq!(
        event_code_from_code_name("KEY_RESERVED"),
        Some(KEY_RESERVED)
    );
    assert_eq!(event_code_from_code_name("BTN_0"), Some(BTN_0));
    assert_eq!(event_code_from_code_name("KEY_0"), Some(KEY_0));
    assert_eq!(event_code_from_code_name("FF_GAIN"), Some(FF_GAIN));
    assert_eq!(
        event_code_from_code_name("FF_STATUS_MAX"),
        Some(FF_STATUS_MAX)
    );
    assert_eq!(
        event_code_from_code_name("SW_PEN_INSERTED"),
        Some(SW_PEN_INSERTED)
    );

    assert_eq!(event_code_from_code_name_n("ABS_YXZ", 5), Some(ABS_Y));
}

#[test]
fn test_code_names_invalid() {
    assert_eq!(event_code_from_name(EV_MAX, "MAX_FAKE"), None);
    assert_eq!(event_code_from_name(EV_CNT, "CNT_FAKE"), None);
    assert_eq!(event_code_from_name(EV_PWR, "PWR_SOMETHING"), None);
    assert_eq!(event_code_from_name(EV_ABS, "EV_ABS"), None);
    assert_eq!(event_code_from_name(EV_ABS, "ABS_XY"), None);
    assert_eq!(event_code_from_name(EV_KEY, "BTN_GAMEPAD"), None);
    assert_eq!(event_code_from_name(EV_KEY, "BUS_PCI"), None);
    assert_eq!(event_code_from_name(EV_FF_STATUS, "FF_STATUS"), None);
    assert_eq!(event_code_from_name(EV_FF_STATUS, "FF_STATUS_"), None);
    assert_eq!(event_code_from_name(EV_FF, "FF_STATUS"), None);
    assert_eq!(event_code_from_name(EV_FF, "FF_STATUS_"), None);
    assert_eq!(event_code_from_name(EV_KEY, "ID_BUS"), None);
    assert_eq!(event_code_from_name(EV_SND, "SND_CNT"), None);
    assert_eq!(event_code_from_name(EV_SW, "SW_CNT"), None);

    assert_eq!(event_code_from_name_n(EV_ABS, "ABS_X", 4), None);
}

#[test]
fn test_code_name_lookup_invalid() {
    // Same as test_code_names_invalid() but without the type
    assert_eq!(event_code_from_code_name("MAX_FAKE"), None);
    assert_eq!(event_code_from_code_name("CNT_FAKE"), None);
    assert_eq!(event_code_from_code_name("PWR_SOMETHING"), None);
    assert_eq!(event_code_from_code_name("EV_ABS"), None);
    assert_eq!(event_code_from_code_name("ABS_XY"), None);
    assert_eq!(event_code_from_code_name("BTN_GAMEPAD"), None);
    assert_eq!(event_code_from_code_name("BUS_PCI"), None);
    assert_eq!(event_code_from_code_name("FF_STATUS"), None);
    assert_eq!(event_code_from_code_name("FF_STATUS_"), None);
    assert_eq!(event_code_from_code_name("FF_STATUS"), None);
    assert_eq!(event_code_from_code_name("FF_STATUS_"), None);
    assert_eq!(event_code_from_code_name("ID_BUS"), None);
    assert_eq!(event_code_from_code_name("SND_CNT"), None);
    assert_eq!(event_code_from_code_name("SW_CNT"), None);

    assert_eq!(event_code_from_code_name_n("ABS_X", 4), None);
}

#[test]
fn test_code_names_max() {
    assert_eq!(event_code_from_name(EV_SYN, "SYN_MAX"), Some(SYN_MAX));
    assert_eq!(event_code_from_name(EV_KEY, "KEY_MAX"), Some(KEY_MAX));
    assert_eq!(event_code_from_name(EV_REL, "REL_MAX"), Some(REL_MAX));
    assert_eq!(event_code_from_name(EV_ABS, "ABS_MAX"), Some(ABS_MAX));
    assert_eq!(event_code_from_name(EV_MSC, "MSC_MAX"), Some(MSC_MAX));
    assert_eq!(event_code_from_name(EV_SW, "SW_MAX"), Some(SW_MAX));
    assert_eq!(event_code_from_name(EV_LED, "LED_MAX"), Some(LED_MAX));
    assert_eq!(event_code_from_name(EV_SND, "SND_MAX"), Some(SND_MAX));
    assert_eq!(event_code_from_name(EV_REP, "REP_MAX"), Some(REP_MAX));
    assert_eq!(event_code_from_name(EV_FF, "FF_MAX"), Some(FF_MAX));

    assert_eq!(event_code_from_code_name("SYN_MAX"), Some(SYN_MAX));
    assert_eq!(event_code_from_code_name("KEY_MAX"), Some(KEY_MAX));
    assert_eq!(event_code_from_code_name("REL_MAX"), Some(REL_MAX));
    assert_eq!(event_code_from_code_name("ABS_MAX"), Some(ABS_MAX));
    assert_eq!(event_code_from_code_name("MSC_MAX"), Some(MSC_MAX));
    assert_eq!(event_code_from_code_name("SW_MAX"), Some(SW_MAX));
    assert_eq!(event_code_from_code_name("LED_MAX"), Some(LED_MAX));
    assert_eq!(event_code_from_code_name("SND_MAX"), Some(SND_MAX));
    assert_eq!(event_code_from_code_name("REP_MAX"), Some(REP_MAX));
    assert_eq!(event_code_from_code_name("FF_MAX"), Some(FF_MAX));
}

#[test]
fn test_value_names() {
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_PALM"),
        Some(MT_TOOL_PALM)
    );
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_FINGER"),
        Some(MT_TOOL_FINGER)
    );
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_PEN"),
        Some(MT_TOOL_PEN)
    );
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_MAX"),
        Some(MT_TOOL_MAX)
    );
}

#[test]
fn test_value_names_invalid() {
    assert_eq!(event_value_from_name(EV_SYN, REL_X, "MT_TOOL_PALM"), None);
    assert_eq!(event_value_from_name(EV_REL, REL_X, "MT_TOOL_PALM"), None);
    assert_eq!(event_value_from_name(EV_ABS, ABS_X, "MT_TOOL_PALM"), None);
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_"),
        None
    );
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "MT_TOOL_PALMA"),
        None
    );
    assert_eq!(event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, ""), None);
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "EV_ABS"),
        None
    );
    assert_eq!(
        event_value_from_name(EV_ABS, ABS_MT_TOOL_TYPE, "ABS_X"),
        None
    );
}

#[test]
fn test_properties() {
    struct Prop {
        val: u16,
        name: &'static str,
    }
    let lut = [
        Prop {
            val: INPUT_PROP_DIRECT,
            name: "INPUT_PROP_DIRECT",
        },
        Prop {
            val: INPUT_PROP_POINTER,
            name: "INPUT_PROP_POINTER",
        },
        Prop {
            val: INPUT_PROP_MAX,
            name: "INPUT_PROP_MAX",
        },
    ];
    for p in &lut {
        assert_eq!(property_from_name(p.name), Some(p.val));
    }
}

#[test]
fn test_properties_invalid() {
    assert_eq!(property_from_name("EV_ABS"), None);
    assert_eq!(property_from_name("INPUT_PROP"), None);
    assert_eq!(property_from_name("INPUT_PROP_"), None);
    assert_eq!(property_from_name("INPUT_PROP_FOO"), None);

    assert_eq!(property_from_name_n("INPUT_PROP_POINTER", 11), None);
    assert_eq!(
        property_from_name_n("INPUT_PROP_POINTER", "INPUT_PROP_POINTER".len() - 1),
        None
    );
}
