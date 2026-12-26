// HyperTK test, no upstream counterpart: checks hypertk-uevent's `ID_INPUT_*` classification against every device
// definition of the litest port (109 definitions of libinput 1.31.3's test/litest-device-*.c).
//
// Upstream runs on a real udev, where systemd's input_id builtin (plus the rules and hwdb data shipped with libwacom and
// libinput) sets the `ID_INPUT_*` properties of each simulated device. Without a udev daemon hypertk-uevent computes the
// ones that follow from the evdev capabilities. This test pins the result for each definition (`EXPECTED`) and lists
// the tags that libinput's definitions state explicitly but no capability implies (`PROVIDED_BY_RULES`).

mod support;

use hypertk_uevent::input_class::properties_for;
use std::collections::BTreeSet;
use support::devices::ALL;
use support::*;

/// What the capabilities of each definition classify as, without the `ID_INPUT_` prefix (`""` is `ID_INPUT`).
const EXPECTED: &[(&str, &[&str])] = &[
    ("LITEST_ABSINFO_OVERRIDE", &["", "TOUCHPAD"]),
    ("LITEST_ACER_HAWAII_KEYBOARD", &["", "KEY", "KEYBOARD"]),
    ("LITEST_ACER_HAWAII_TOUCHPAD", &["", "TOUCHPAD"]),
    ("LITEST_AIPTEK", &["", "KEY", "MOUSE", "TABLET"]),
    ("LITEST_ALPS_3FG", &["", "TOUCHPAD"]),
    ("LITEST_ALPS_DUALPOINT", &["", "TOUCHPAD"]),
    ("LITEST_ALPS_SEMI_MT", &["", "TOUCHPAD"]),
    ("LITEST_ANKER_MOUSE_KBD", &["", "KEY"]),
    ("LITEST_APPLETOUCH", &["", "TOUCHPAD"]),
    ("LITEST_APPLE_KEYBOARD", &["", "KEY", "KEYBOARD"]),
    ("LITEST_MAGICMOUSE", &["", "MOUSE"]),
    ("LITEST_MOUSE_GLADIUS", &["", "KEY", "KEYBOARD"]),
    ("LITEST_ATMEL_HOVER", &["", "TOUCHPAD"]),
    ("LITEST_BCM5974", &["", "TOUCHPAD"]),
    ("LITEST_CALIBRATED_TOUCHSCREEN", &["", "TOUCHSCREEN"]),
    ("LITEST_CYBORG_RAT", &["", "MOUSE"]),
    ("LITEST_DELL_CANVAS_TOTEM_TOUCH", &["", "TOUCHSCREEN"]),
    ("LITEST_DELL_CANVAS_TOTEM", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_ELAN_TABLET", &["", "TABLET"]),
    ("LITEST_ELANTECH_TOUCHPAD", &["", "TOUCHPAD"]),
    ("LITEST_MOUSE_FORMAT_STRING", &["", "MOUSE"]),
    ("LITEST_GENERIC_PRESSUREPAD", &["", "TOUCHPAD"]),
    ("LITEST_GENERIC_SINGLETOUCH", &["", "TOUCHSCREEN"]),
    ("LITEST_GENERIC_USBCOMBO_KEYBOARD", &["", "KEY", "KEYBOARD"]),
    ("LITEST_GENERIC_USBCOMBO_TOUCHPAD", &["", "TOUCHPAD"]),
    ("LITEST_GPIO_KEYS", &["", "KEY", "SWITCH"]),
    ("LITEST_HP_WMI_HOTKEYS", &["", "KEY", "SWITCH"]),
    ("LITEST_HUION_TABLET", &["", "TABLET"]),
    ("LITEST_HUION_Q620M_DIAL", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_IGNORED_MOUSE", &["", "MOUSE"]),
    ("LITEST_KEYBOARD_ALL_CODES", &["", "KEY", "KEYBOARD"]),
    (
        "LITEST_KEYBOARD_QUIRKED",
        &["", "KEY", "KEYBOARD", "MOUSE", "POINTINGSTICK"],
    ),
    ("LITEST_KEYBOARD_BLACKWIDOW", &["", "KEY", "KEYBOARD"]),
    (
        "LITEST_KEYBOARD_BLADE_STEALTH_VIDEOSWITCH",
        &["", "KEY", "KEYBOARD"],
    ),
    ("LITEST_KEYBOARD_BLADE_STEALTH", &["", "KEY", "KEYBOARD"]),
    ("LITEST_KEYBOARD", &["", "KEY", "KEYBOARD"]),
    ("LITEST_KEYPAD_SLIDE_SWITCH", &["", "KEY", "SWITCH"]),
    ("LITEST_LENOVO_SCROLLPOINT", &["", "MOUSE"]),
    ("LITEST_LID_SWITCH_SURFACE3", &["", "SWITCH"]),
    ("LITEST_LID_SWITCH", &["", "SWITCH"]),
    (
        "LITEST_KEYBOARD_LOGITECH_MEDIA_KEYBOARD_ELITE",
        &["", "KEY"],
    ),
    ("LITEST_LOGITECH_TRACKBALL", &["", "MOUSE"]),
    ("LITEST_MAGIC_TRACKPAD", &["", "TOUCHPAD"]),
    ("LITEST_MOUSE_LOW_DPI", &["", "MOUSE"]),
    ("LITEST_MOUSE_PS2", &["", "MOUSE"]),
    ("LITEST_MOUSE_ROCCAT", &["", "KEY", "MOUSE"]),
    ("LITEST_MOUSE_VIRTUAL", &["", "MOUSE"]),
    ("LITEST_MOUSE_WHEEL_CLICK_ANGLE", &["", "MOUSE"]),
    ("LITEST_MOUSE_WHEEL_CLICK_COUNT", &["", "MOUSE"]),
    ("LITEST_MOUSE_WHEEL_HIRES_DISABLED", &["", "MOUSE"]),
    ("LITEST_MOUSE_WHEEL_TILT", &["", "MOUSE"]),
    ("LITEST_MOUSE", &["", "MOUSE"]),
    ("LITEST_MS_NANO_TRANSCEIVER_MOUSE", &["", "MOUSE"]),
    ("LITEST_MS_SURFACE_COVER", &["", "KEY", "KEYBOARD", "MOUSE"]),
    ("LITEST_NEXUS4_TOUCH_SCREEN", &["", "TOUCHSCREEN"]),
    ("LITEST_PLOOPY_PAVONIS_STYLUS", &["", "TABLET"]),
    ("LITEST_PROTOCOL_A_SCREEN", &["", "TOUCHSCREEN"]),
    ("LITEST_QEMU_TABLET", &["", "MOUSE"]),
    ("LITEST_SONY_VAIO_KEYS", &["", "KEY"]),
    ("LITEST_SYNAPTICS_HOVER_SEMI_MT", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_I2C", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_PHANTOMCLICKS", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_PRESSUREPAD", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_RMI4", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_TOUCHPAD", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_TOPBUTTONPAD", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_TRACKPOINT_BUTTONS", &["", "TOUCHPAD"]),
    ("LITEST_SYNAPTICS_CLICKPAD_X220", &["", "TOUCHPAD"]),
    (
        "LITEST_TABLET_DOUBLEDIAL_PAD",
        &["", "TABLET", "TABLET_PAD"],
    ),
    ("LITEST_TABLET_MODE_UNRELIABLE", &["", "MOUSE", "SWITCH"]),
    ("LITEST_TABLET_REL_DIAL_PAD", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_THINKPAD_EXTRABUTTONS", &["", "KEY", "SWITCH"]),
    ("LITEST_GENERIC_MULTITOUCH_SCREEN", &["", "TOUCHSCREEN"]),
    ("LITEST_TOUCHPAD_PALMPRESSURE_ZERO", &["", "TOUCHPAD"]),
    ("LITEST_MULTITOUCH_FUZZ_SCREEN", &["", "TOUCHSCREEN"]),
    ("LITEST_TOUCHSCREEN_INVALID_RANGE", &["", "TOUCHSCREEN"]),
    ("LITEST_TOUCHSCREEN_MT_TOOL_TYPE", &["", "TOUCHSCREEN"]),
    ("LITEST_TRACKPOINT", &["", "MOUSE", "POINTINGSTICK"]),
    ("LITEST_UCLOGIC_TABLET", &["", "TABLET"]),
    ("LITEST_VMWARE_VIRTMOUSE", &["", "MOUSE"]),
    ("LITEST_WACOM_BAMBOO_16FG_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_BAMBOO_2FG_FINGER", &["", "TOUCHPAD"]),
    ("LITEST_WACOM_BAMBOO_2FG_PAD", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_WACOM_BAMBOO_2FG_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_CALIBRATED_TABLET_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_CINTIQ_12WX_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_CINTIQ_13HDT_FINGER", &["", "TOUCHSCREEN"]),
    (
        "LITEST_WACOM_CINTIQ_13HDT_PAD",
        &["", "TABLET", "TABLET_PAD"],
    ),
    ("LITEST_WACOM_CINTIQ_13HDT_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_CINTIQ_24HD_PEN", &["", "TABLET"]),
    (
        "LITEST_WACOM_CINTIQ_24HDT_PAD",
        &["", "KEY", "TABLET", "TABLET_PAD"],
    ),
    ("LITEST_WACOM_CINTIQ_PRO16_FINGER", &["", "TOUCHSCREEN"]),
    (
        "LITEST_WACOM_CINTIQ_PRO16_PAD",
        &["", "KEY", "TABLET", "TABLET_PAD"],
    ),
    ("LITEST_WACOM_CINTIQ_PRO16_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_EKR", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_WACOM_HID4800_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_INTUOS3_PAD", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_WACOM_INTUOS5_FINGER", &["", "TOUCHPAD"]),
    ("LITEST_WACOM_INTUOS5_PAD", &["", "TABLET", "TABLET_PAD"]),
    ("LITEST_WACOM_INTUOS5_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_ISDV4_4200_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_ISDV4_524C_PEN", &["", "TABLET"]),
    ("LITEST_WACOM_ISDV4_E6_FINGER", &["", "TOUCHSCREEN"]),
    ("LITEST_WACOM_ISDV4_E6_PEN", &["", "TABLET"]),
    (
        "LITEST_WACOM_MOBILESTUDIO_PRO_16_PAD",
        &["", "ACCELEROMETER", "TABLET", "TABLET_PAD"],
    ),
    ("LITEST_WALTOP", &["", "KEY", "KEYBOARD", "TABLET"]),
    ("LITEST_WHEEL_ONLY", &["", "MOUSE"]),
    ("LITEST_XEN_VIRTUAL_POINTER", &["", "MOUSE"]),
    ("LITEST_YUBIKEY", &["", "KEY", "KEYBOARD"]),
];

/// Tags that a definition lists in its `udev_properties` and that the capabilities do not imply: (shortname, tag,
/// reason). The fixture applies them from the definition, so libinput sees them.
const PROVIDED_BY_RULES: &[(&str, &str, &str)] = &[
    (
        "LITEST_WACOM_BAMBOO_2FG_FINGER",
        "TABLET",
        "the touch part of a Wacom tablet is a touchpad by its capabilities; ID_INPUT_TABLET on it comes from the rules that know Wacom hardware (libwacom's), which no capability implies",
    ),
    (
        "LITEST_WACOM_INTUOS5_FINGER",
        "TABLET",
        "the touch part of a Wacom tablet is a touchpad by its capabilities; ID_INPUT_TABLET on it comes from the rules that know Wacom hardware (libwacom's), which no capability implies",
    ),
    (
        "LITEST_WHEEL_ONLY",
        "KEY",
        "the device has a wheel and no keys at all, so its capabilities classify it as a mouse only; the definition's own rule additionally tags it ID_INPUT_KEY, which no capability implies",
    ),
];

fn classes_of(dev: &LitestDevice) -> BTreeSet<String> {
    properties_for(std::path::Path::new(dev.udev_device.syspath()))
        .iter()
        .map(|(k, _)| {
            k.trim_start_matches("ID_INPUT")
                .trim_start_matches('_')
                .to_owned()
        })
        .collect()
}

/// The `ID_INPUT_*` class names in the definition's `udev_properties` (the tags upstream's litest rules set).
fn stated_classes(def: &DeviceDef) -> BTreeSet<String> {
    const CLASSES: [&str; 12] = [
        "KEY",
        "KEYBOARD",
        "MOUSE",
        "TOUCHPAD",
        "TOUCHSCREEN",
        "TABLET",
        "TABLET_PAD",
        "JOYSTICK",
        "ACCELEROMETER",
        "POINTINGSTICK",
        "SWITCH",
        "TRACKBALL",
    ];
    def.udev_properties
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix("ID_INPUT_")
                .filter(|c| CLASSES.contains(c) && *v == "1")
                .map(str::to_owned)
        })
        .collect()
}

#[test]
fn classification_matches_the_table_for_every_definition() {
    assert_eq!(ALL.len(), 109);
    assert_eq!(EXPECTED.len(), ALL.len());
    let ctx = litest_create_context();
    for def in ALL {
        let expected = EXPECTED
            .iter()
            .find(|(name, _)| *name == def.shortname)
            .unwrap_or_else(|| panic!("{} is not in the table", def.shortname))
            .1;
        let dev = litest_add_device_unattached(&ctx, def.type_);
        let got: Vec<String> = classes_of(&dev).into_iter().collect();
        let mut want: Vec<&str> = expected.to_vec();
        want.sort_unstable();
        assert_eq!(got, want, "{}", def.shortname);
    }
}

#[test]
fn tags_that_definitions_state_but_capabilities_do_not_imply_are_listed() {
    let ctx = litest_create_context();
    let mut missing: Vec<(String, String)> = Vec::new();
    for def in ALL {
        let dev = litest_add_device_unattached(&ctx, def.type_);
        let classes = classes_of(&dev);
        for tag in stated_classes(def) {
            if !classes.contains(&tag) {
                missing.push((def.shortname.to_owned(), tag));
            }
        }
    }
    let mut listed: Vec<(String, String)> = PROVIDED_BY_RULES
        .iter()
        .map(|(n, t, _)| ((*n).to_owned(), (*t).to_owned()))
        .collect();
    missing.sort();
    listed.sort();
    assert_eq!(missing, listed, "update PROVIDED_BY_RULES");
}

/// The tags libinput's tests need from each feature of a definition. Every definition that has the feature must be
/// classified with (one of) the tags, either by its capabilities or by the properties of its definition.
#[test]
fn classification_gives_every_definition_the_tags_its_features_need() {
    // (feature, tags: any one is enough)
    let needs: [(u64, &[&str]); 8] = [
        (LITEST_TOUCHPAD, &["TOUCHPAD"]),
        (LITEST_TABLET, &["TABLET"]),
        (LITEST_TABLET_PAD, &["TABLET_PAD"]),
        (LITEST_SWITCH, &["SWITCH"]),
        (LITEST_ABSOLUTE, &["MOUSE"]),
        (LITEST_POINTINGSTICK, &["POINTINGSTICK"]),
        (LITEST_KEYS, &["KEY", "KEYBOARD"]),
        (LITEST_RELATIVE, &["MOUSE", "KEYBOARD", "POINTINGSTICK"]),
    ];
    let ctx = litest_create_context();
    for def in ALL {
        let dev = litest_add_device_unattached(&ctx, def.type_);
        let mut classes = classes_of(&dev);
        classes.extend(stated_classes(def));
        for (feature, tags) in needs {
            if def.features & feature != 0 {
                assert!(
                    tags.iter().any(|t| classes.contains(*t)),
                    "{} (feature {feature:#x}) lacks one of {tags:?}, has {classes:?}",
                    def.shortname
                );
            }
        }
        // touch screens: a touch device that is not a touchpad or a tablet
        if def.features & (LITEST_TOUCH | LITEST_SINGLE_TOUCH) != 0
            && def.features & (LITEST_TOUCHPAD | LITEST_TABLET) == 0
        {
            assert!(
                classes.contains("TOUCHSCREEN"),
                "{} lacks TOUCHSCREEN, has {classes:?}",
                def.shortname
            );
        }
    }
}

#[test]
fn the_fixture_presents_the_classification_to_libinput() {
    // The udev device libinput reads carries the computed classes plus the ones the definition states.
    let ctx = litest_create_context();
    for def in ALL {
        let dev = litest_add_device_unattached(&ctx, def.type_);
        let mut want = classes_of(&dev);
        want.extend(stated_classes(def));
        let got: BTreeSet<String> = dev
            .udev_device
            .properties()
            .iter()
            .filter(|(k, _)| k.starts_with("ID_INPUT_") && !k.ends_with("_INTEGRATION"))
            .map(|(k, _)| k.trim_start_matches("ID_INPUT_").to_owned())
            .collect();
        let want: BTreeSet<String> = want.into_iter().filter(|c| !c.is_empty()).collect();
        assert_eq!(got, want, "{}", def.shortname);
    }
}
