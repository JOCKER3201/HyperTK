// HyperTK porting idiom, no upstream counterpart: tests of the libwacom data reader that run on the small fixtures of
// `tests/fixtures/libwacom` instead of the libwacom data of the machine, so that their results are the same
// everywhere. Upstream has no such tests: its `HAVE_LIBWACOM` branches run against the installed libwacom.

mod support;

use hypertk_evdev::*;
use hypertk_libinput::libinput::*;
use hypertk_libinput::libinput_private::{
    Libinput, LibinputTabletPadModeGroup, LibinputTabletTool,
};
use hypertk_libinput::libwacom::{
    libinput_libwacom_set_data_dirs, libwacom_shorten_uniq, wacom_lookup_key,
};
use hyperwm_utils::memory::Sp;
use std::path::{Path, PathBuf};
use support::*;

/// Makes the contexts of this test read the fixtures `names` of `tests/fixtures/libwacom`.
fn use_fixture(name: &str) {
    litest_set_libwacom_dirs(Some(vec![libwacom_fixture_dir(name)]));
}

fn next(li: &Libinput) -> Box<LibinputEvent> {
    libinput_get_event(li).expect("an event is queued")
}

/// The tool of the proximity in of the pen with this tool id.
fn tool_of(dev: &LitestDevice, tool_id: u32) -> Sp<LibinputTabletTool> {
    let li = &dev.libinput;
    let axes = [
        AxisReplacement {
            evcode: ABS_DISTANCE,
            value: 10.0,
        },
        AxisReplacement {
            evcode: ABS_PRESSURE,
            value: 0.0,
        },
        AxisReplacement {
            evcode: ABS_MISC,
            value: f64::from(tool_id),
        },
    ];

    litest_drain_events(li);
    dev.tablet_proximity_in(10.0, 10.0, Some(&axes));
    litest_dispatch(li);

    let event = next(li);
    let tev = litest_is_tablet_event(&event, LibinputEventType::TabletToolProximity);
    libinput_event_tablet_tool_get_tool(tev)
}

#[test]
fn tool_names_come_from_the_stylus_files() {
    use_fixture("names");
    for (tool_id, name) in [
        (0x823, Some("Grip Pen")),
        (0x4802, Some("Classic Pen")),
        // the eraser has a name, a stylus the data does not know has none
        (0x82b, Some("Grip Pen Eraser")),
        (0x9999, None),
        // a stylus that is generic is not told apart by its tool id, so it has no name
        (0x99, None),
        // the generic pens of vendor 0 are not found by tool id at all
        (0xfffff, None),
    ] {
        // a tool is the same tool for the whole life of the device, so each gets a device
        litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
            let tool = tool_of(dev, tool_id);
            assert_eq!(
                libinput_tablet_tool_get_name(&tool).as_deref(),
                name,
                "tool {tool_id:#x}"
            );
        });
    }
}

#[test]
fn tools_have_the_buttons_and_axes_of_their_stylus() {
    use_fixture("names");

    // the stylus 0x823 has one button and only pressure
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let tool = tool_of(dev, 0x823);
        assert!(libinput_tablet_tool_has_pressure(&tool) != 0);
        assert!(libinput_tablet_tool_has_distance(&tool) == 0);
        assert!(libinput_tablet_tool_has_tilt(&tool) == 0);
        assert!(libinput_tablet_tool_has_button(&tool, u32::from(BTN_STYLUS)) != 0);
        assert!(libinput_tablet_tool_has_button(&tool, u32::from(BTN_STYLUS2)) == 0);
    });

    // the stylus 0x4802 has two buttons and the three axes
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let tool = tool_of(dev, 0x4802);
        assert!(libinput_tablet_tool_has_pressure(&tool) != 0);
        assert!(libinput_tablet_tool_has_distance(&tool) != 0);
        assert!(libinput_tablet_tool_has_tilt(&tool) != 0);
        assert!(libinput_tablet_tool_has_button(&tool, u32::from(BTN_STYLUS2)) != 0);
    });

    // a stylus the data does not know has what the tablet has
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let tool = tool_of(dev, 0x9999);
        assert!(libinput_tablet_tool_has_tilt(&tool) != 0);
        assert!(libinput_tablet_tool_has_button(&tool, u32::from(BTN_STYLUS2)) != 0);
    });
}

#[test]
fn without_data_there_are_no_names_and_the_tablet_decides() {
    // an empty list of directories: no libwacom data at all
    litest_set_libwacom_dirs(Some(Vec::new()));
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let tool = tool_of(dev, 0x823);
        assert!(libinput_tablet_tool_get_name(&tool).is_none());
        assert!(libinput_tablet_tool_has_tilt(&tool) != 0);
        // every tablet may be left-handed
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });
}

#[test]
fn left_handed_follows_the_reversible_flag_of_the_pen_and_the_pad() {
    use_fixture("notreversible");
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });

    use_fixture("names");
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });
}

#[test]
fn the_entry_is_found_by_the_uniq_and_the_name_that_udev_has() {
    use_fixture("uniq");

    // no property: the bare entry, which is reversible
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });

    // the firmware id of the tablet, with the build date that libwacom's data leaves out
    litest_set_extra_udev_properties(&[("UNIQ", "\"HUION_T22d_221230\"")]);
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });

    // the same id without the date
    litest_set_extra_udev_properties(&[("UNIQ", "HUION_T22d")]);
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });

    // another id, and an empty one, are no entry's: the bare one
    for uniq in ["HUION_OTHER_221230", ""] {
        litest_set_extra_udev_properties(&[("UNIQ", uniq)]);
        litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
            assert!(
                libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0,
                "uniq {uniq:?}"
            );
        });
    }

    // the name of udev, in its quotes, is the name of the device
    litest_set_extra_udev_properties(&[("NAME", "\"Fixture quoted name\"")]);
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });

    litest_set_extra_udev_properties(&[]);
}

#[test]
fn the_lookup_key_is_what_udev_has_and_only_for_tagged_devices() {
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let desc = dev.desc.borrow();
        // NAME="..." of the parent without its quotes, UNIQ="" of the parent is none
        let (name, uniq) = wacom_lookup_key(&dev.udev_device, desc.get_uniq())
            .expect("a tablet is looked up by its name");
        assert_eq!(name, desc.get_name());
        assert_eq!(uniq, None);
    });
    litest_with_device(DeviceType::Mouse, |dev| {
        let desc = dev.desc.borrow();
        assert!(wacom_lookup_key(&dev.udev_device, desc.get_uniq()).is_none());
    });

    // the tag is a boolean: `1` and `true` count, `0` does not. The device is made but added to no context.
    let ctx = litest_create_context();
    for (tag, tagged) in [
        ("1", true),
        ("true", true),
        ("TRUE", true),
        ("0", false),
        ("yes", false),
        ("", false),
    ] {
        litest_set_extra_udev_properties(&[("ID_INPUT_TABLET", tag)]);
        let dev = litest_create(&ctx.env, DeviceType::Mouse, None, None, &[], &[]);
        assert_eq!(
            wacom_lookup_key(&dev.udev_device, None).is_some(),
            tagged,
            "ID_INPUT_TABLET={tag}"
        );
    }
    // the touchpad tag does as well
    litest_set_extra_udev_properties(&[("ID_INPUT_TOUCHPAD", "1")]);
    let dev = litest_create(&ctx.env, DeviceType::Mouse, None, None, &[], &[]);
    assert!(wacom_lookup_key(&dev.udev_device, None).is_some());
    litest_set_extra_udev_properties(&[]);
}

#[test]
fn a_tablet_that_libwacom_cannot_look_up_by_name_gets_the_entry_for_its_ids() {
    use_fixture("uniq");
    // the firmware id of the tablet: the entry that names it is not reversible, the bare one is
    litest_set_extra_udev_properties(&[("UNIQ", "HUION_T22d_221230")]);

    // as the kernel and udev give it, the device is looked up by the id and the entry is not reversible
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) == 0);
    });

    // no ancestor has a NAME: libwacom does not look the device up by path, and the ids give the bare entry
    litest_omit_udev_name(true);
    litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
        let desc = dev.desc.borrow();
        assert!(wacom_lookup_key(&dev.udev_device, desc.get_uniq()).is_none());
        drop(desc);
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
    });
    litest_omit_udev_name(false);
    litest_set_extra_udev_properties(&[]);
}

#[test]
fn a_quoted_empty_uniq_is_no_uniq_and_the_firmware_id_is_cut() {
    for (property, expected) in [
        ("\"\"", None),
        ("", None),
        ("\"HUION_T22d_221230\"", Some("HUION_T22d")),
        ("A_B", Some("A_B")),
    ] {
        litest_set_extra_udev_properties(&[("UNIQ", property)]);
        litest_with_device(DeviceType::WacomIntuos5Pen, |dev| {
            let desc = dev.desc.borrow();
            let (_, uniq) = wacom_lookup_key(&dev.udev_device, desc.get_uniq()).unwrap();
            assert_eq!(uniq.as_deref(), expected, "UNIQ={property}");
        });
    }
    litest_set_extra_udev_properties(&[]);
    assert_eq!(libwacom_shorten_uniq("HUION_T22d_221230"), "HUION_T22d");
}

#[test]
fn data_that_libwacom_refuses_is_logged_once_and_the_tablet_runs_without_it() {
    // two files that share a match
    let ctx = litest_create_context();
    libinput_libwacom_set_data_dirs(&ctx.li, Some(vec![libwacom_fixture_dir("conflict")]));

    litest_with_logcapture(&ctx.li, |capture| {
        let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
        // as without libwacom: every tablet may be left-handed (the entries say it may not)
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);

        let errors = capture.errors();
        // the first conflict, and that the database could not be made: the pen asks once
        assert_eq!(
            errors
                .iter()
                .filter(|e| e.contains("is already used by"))
                .count(),
            1,
            "{errors:?}"
        );
        assert_eq!(
            errors
                .iter()
                .filter(|e| e.contains("Failed to initialize libwacom context"))
                .count(),
            1,
            "{errors:?}"
        );
    });
}

#[test]
fn problems_with_the_data_files_are_errors_so_that_the_default_priority_shows_them() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "hypertk-bad-data-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        libwacom_fixture_dir("names").join("fixture.stylus"),
        dir.join("fixture.stylus"),
    )
    .unwrap();
    std::fs::copy(
        libwacom_fixture_dir("names").join("intuos5.tablet"),
        dir.join("intuos5.tablet"),
    )
    .unwrap();
    // a file that is no text
    std::fs::write(dir.join("broken.tablet"), [0xff_u8, 0xfe]).unwrap();

    let ctx = litest_create_context();
    libinput_libwacom_set_data_dirs(&ctx.li, Some(vec![dir.clone()]));
    litest_with_logcapture(&ctx.li, |capture| {
        let dev = litest_add_device(&ctx, DeviceType::WacomIntuos5Pen);
        // the rest of the data is used
        assert!(libinput_device_config_left_handed_is_available(&dev.libinput_device()) != 0);
        litest_assert_strv_substring(&capture.errors(), "broken.tablet: skipped");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// A directory with the brightness files of the LEDs of a pad, `x::wacom-<group>.<mode>/brightness`.
struct LedDir(PathBuf);

impl LedDir {
    fn new(tag: &str, brightness: &[&str]) -> LedDir {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "hypertk-leds-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        for (mode, value) in brightness.iter().enumerate() {
            let dir = path.join(format!("x::wacom-0.{mode}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("brightness"), value).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        LedDir(path)
    }

    /// The value of `LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH`.
    fn prefix(&self) -> String {
        format!("{}/x::wacom-", self.0.display())
    }
}

impl Drop for LedDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(Path::new(&self.0));
    }
}

fn pad_group_of(dev: &LitestDevice) -> (u32, u32, Sp<LibinputTabletPadModeGroup>) {
    let device = &dev.libinput_device();
    let ngroups = libinput_device_tablet_pad_get_num_mode_groups(device) as u32;
    let group = libinput_device_tablet_pad_get_mode_group(device, 0);
    (
        ngroups,
        libinput_tablet_pad_mode_group_get_num_modes(&group),
        group,
    )
}

#[test]
fn the_mode_group_of_a_pad_has_its_leds() {
    use_fixture("leds");
    // the LED of mode 2 is lit
    let leds = LedDir::new("lit", &["0\n", "0\n", "1\n", "0\n"]);
    litest_set_extra_udev_properties(&[(
        "LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH",
        leds.prefix().as_str(),
    )]);
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let (ngroups, nmodes, group) = pad_group_of(dev);
        assert_eq!(ngroups, 1);
        assert_eq!(nmodes, 4);
        // PORT: as upstream, the group reports mode 0 until a button is pressed
        assert_eq!(libinput_tablet_pad_mode_group_get_mode(&group), 0);
        // the button A (BTN_0) steps through the modes of the ring, the others do not
        assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, 0) != 0);
        assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, 1) == 0);
        assert!(libinput_tablet_pad_mode_group_has_ring(&group, 0) != 0);
        // the buttons on the same side of the pad are the group's
        for b in 0..9 {
            assert!(
                libinput_tablet_pad_mode_group_has_button(&group, b) != 0,
                "button {b}"
            );
        }

        // the mode of a button event is the one whose LED is lit
        let li = &dev.libinput;
        litest_drain_events(li);
        dev.button_click(BTN_0, true);
        dev.button_click(BTN_0, false);
        litest_dispatch(li);
        let ev = next(li);
        litest_assert_event_type(&ev, LibinputEventType::TabletPadButton);
        let pev = libinput_event_get_tablet_pad_event(&ev).unwrap();
        assert_eq!(libinput_event_tablet_pad_get_mode(pev), 2);
    });
    litest_set_extra_udev_properties(&[]);
}

#[test]
fn a_pad_whose_leds_cannot_be_read_has_the_fallback_group() {
    use_fixture("leds");

    for (tag, brightness) in [
        // the LED of mode 3 is missing
        ("missing", vec!["0\n", "1\n", "0\n"]),
        // garbage in a brightness file
        ("garbage", vec!["0\n", "x\n", "0\n", "0\n"]),
        // an empty one
        ("empty", vec!["0\n", "", "0\n", "0\n"]),
    ] {
        let leds = LedDir::new(tag, &brightness);
        litest_set_extra_udev_properties(&[(
            "LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH",
            leds.prefix().as_str(),
        )]);
        litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
            let (ngroups, nmodes, group) = pad_group_of(dev);
            assert_eq!(ngroups, 1, "{tag}");
            assert_eq!(nmodes, 1, "{tag}");
            assert!(
                libinput_tablet_pad_mode_group_button_is_toggle(&group, 0) == 0,
                "{tag}"
            );
        });
    }

    // no LED files at all
    litest_set_extra_udev_properties(&[(
        "LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH",
        "/nonexistent/x::wacom-",
    )]);
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let (ngroups, nmodes, _) = pad_group_of(dev);
        assert_eq!((ngroups, nmodes), (1, 1));
    });
    litest_set_extra_udev_properties(&[]);
}

#[test]
fn a_pad_without_status_leds_has_modes_and_toggle_buttons_but_no_leds() {
    use_fixture("noleds");
    litest_with_device(DeviceType::WacomIntuos5Pad, |dev| {
        let (ngroups, nmodes, group) = pad_group_of(dev);
        assert_eq!(ngroups, 1);
        assert_eq!(nmodes, 4);
        // without LEDs the pad is taken to be in mode 0, and both buttons of the ring switch it
        assert_eq!(libinput_tablet_pad_mode_group_get_mode(&group), 0);
        assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, 0) != 0);
        assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, 1) != 0);
        assert!(libinput_tablet_pad_mode_group_button_is_toggle(&group, 2) == 0);
    });
}
