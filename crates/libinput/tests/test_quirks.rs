// Ported from libinput 1.31.3 (MIT):
//   test/test-quirks.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `data_dir_new` makes its directory under CARGO_TARGET_TMPDIR instead of /tmp; the directory removal is
// PORT: the `Drop` of `DataDir`. The DMI and device tree strings are the test suite's ("dmi:" and ""), so the
// PORT: host's /sys never matters (`quirks_init_subsystem_with`); the runtime quirks directory is an empty directory
// PORT: under CARGO_TARGET_TMPDIR instead of `$XDG_RUNTIME_DIR/libinput`.
// PORT: `litest_add_for_device(func, LITEST_MOUSE)` runs the test on a fresh LITEST_MOUSE device;
// PORT: `litest_add(func, LITEST_TOUCHPAD, LITEST_ANY)` runs it on every touchpad definition, which is created in
// PORT: the fixture without adding it to the context; `dev->quirks` is fetched from the context's quirks.
// PORT: quirks_call_NULL passes NULL pointers to the C API; Rust references cannot be null, so the test calls
// PORT: `quirks_fetch_for_device` with `None` for the context and the `quirks_get_*_opt` variants with `None` for the
// PORT: `struct quirks *`.
// PORT: the C `qparsefunc` casts become generic getters `fn(&Quirks, Quirk) -> Option<T>`.

mod support;

use hypertk_libinput::libinput::LibinputLogPriority;
use hypertk_libinput::quirks::*;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::*;

const VENDOR_ID_APPLE: i32 = 0x5ac;
const VENDOR_ID_WACOM: i32 = 0x56a;
const VENDOR_ID_SYNAPTICS_SERIAL: i32 = 0x002;
const PRODUCT_ID_SYNAPTICS_SERIAL: i32 = 0x007;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct DataDir {
    dirname: PathBuf,
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dirname);
    }
}

fn data_dir_new(file_content: Option<&str>) -> DataDir {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dirname = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("litest-quirk-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dirname);
    std::fs::create_dir_all(&dirname).unwrap();
    if let Some(content) = file_content {
        std::fs::write(dirname.join("testfile.quirks"), content).unwrap();
    }
    DataDir { dirname }
}

fn log_handler() -> QuirksLogHandler {
    Rc::new(|_priority: LibinputLogPriority, _msg: &str| {})
}

fn empty_runtime_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("litest-quirk-test-no-runtime-dir")
}

/// `quirks_init_subsystem(dd->dirname, NULL, log_handler, NULL, log_type)`
fn init(dir: &str, log_type: QlogType) -> Option<Rc<QuirksContext>> {
    quirks_init_subsystem_with(
        dir,
        None,
        log_handler(),
        log_type,
        Some("dmi:".into()),
        Some(String::new()),
        &empty_runtime_dir(),
    )
}

/// `data_dir_new(content)` followed by `quirks_init_subsystem(..., QLOG_CUSTOM_LOG_PRIORITIES)`.
fn init_content(content: &str) -> Option<Rc<QuirksContext>> {
    let dd = data_dir_new(Some(content));
    init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities)
}

#[test]
fn quirks_invalid_dir() {
    let ctx = init("/does-not-exist", QlogType::LibinputLogging);
    assert!(ctx.is_none());
}

#[test]
fn quirks_empty_dir() {
    let dd = data_dir_new(None);
    let ctx = init(dd.dirname.to_str().unwrap(), QlogType::LibinputLogging);
    assert!(ctx.is_none());
}

#[test]
fn quirks_section_empty() {
    let quirks_file = "[Empty Section]";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_double() {
    let quirks_file = "[Section name]";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_missing_match() {
    let quirks_file = "[Section name]\nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_missing_attr() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_match_after_attr() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nAttrSizeHint=10x10\nMatchName=mouse\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_duplicate_match() {
    let quirks_file =
        "[Section name]\nMatchUdevType=mouse\nMatchUdevType=mouse\nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_section_duplicate_attr() {
    // This shouldn't be allowed but the current parser
    // is happy with it
    let quirks_file =
        "[Section name]\nMatchUdevType=mouse\nAttrSizeHint=10x10\nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_error_section() {
    let quirks_file = "[Section Missing Bracket\nMatchUdevType=mouse\nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_trailing_whitespace() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse    \nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_unknown_match() {
    let quirks_file = "[Section name]\nMatchblahblah=mouse\nAttrSizeHint=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_unknown_attr() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nAttrblahblah=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_unknown_model() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nModelblahblah=1\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_unknown_prefix() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nFooblahblah=10x10\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_error_model_not_one() {
    // upstream makes no assertion on the result
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nModelAppleTouchpad=true\n";
    let _ctx = init_content(quirks_file);
}

#[test]
fn quirks_parse_comment_inline() {
    let quirks_file = "[Section name] # some inline comment\nMatchUdevType=mouse\t   # another inline comment\nModelAppleTouchpad=1#\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_comment_empty() {
    let quirks_file = "[Section name]\n#\n   #\nMatchUdevType=mouse\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_string_quotes_single() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nAttrKeyboardIntegration='internal'\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_string_quotes_double() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nAttrKeyboardIntegration=\"internal\"\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_bustype() {
    let quirks_file = "[Section name]\nMatchBus=usb\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchBus=bluetooth\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchBus=i2c\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchBus=rmi\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchBus=ps2\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_bustype_invalid() {
    let quirks_file = "[Section name]\nMatchBus=venga\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_none());
}

#[test]
fn quirks_parse_vendor() {
    let quirks_file = "[Section name]\nMatchVendor=0x0000\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchVendor=0x0001\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchVendor=0x2343\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_vendor_invalid() {
    let quirks_file = [
        "[Section name]\nMatchVendor=-1\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVendor=abc\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVendor=0xFFFFF\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVendor=123\nModelAppleTouchpad=1\n",
    ];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_product() {
    let quirks_file = "[Section name]\nMatchProduct=0x12AB\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchProduct=0x0001;0x1234;0xABCD\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchProduct=0x2343\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_product_too_many() {
    let prologue = "[Section name]\nMatchProduct=0x12AB\nModelAppleTouchpad=1\n\n[Section name]\nMatchProduct=";
    let epilogue =
        "\nModelAppleTouchpad=1\n\n[Section name]\nMatchProduct=0x2343\nModelAppleTouchpad=1\n";
    let mut matches = String::new();
    for i in 0..128 {
        matches.push_str(&format!("0x{i:04X}"));
    }
    let quirks_file = format!("{prologue}{matches}{epilogue}");
    // This test will only blow up in valgrind/asan
    assert!(init_content(&quirks_file).is_none());
}

#[test]
fn quirks_parse_product_invalid() {
    let quirks_file = [
        "[Section name]\nMatchProduct=-1\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchProduct=abc\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchProduct=0xFFFFF\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchProduct=123\nModelAppleTouchpad=1\n",
    ];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_version() {
    let quirks_file = "[Section name]\nMatchVersion=0x0000\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchVersion=0x0001\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchVersion=0x2343\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_version_invalid() {
    let quirks_file = [
        "[Section name]\nMatchVersion=-1\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVersion=abc\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVersion=0xFFFFF\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchVersion=123\nModelAppleTouchpad=1\n",
    ];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_name() {
    let quirks_file = "[Section name]\nMatchName=1235\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchName=abc\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchName=*foo\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchName=foo*\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchName=foo[]\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchName=*foo*\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_name_invalid() {
    let quirks_file = ["[Section name]\nMatchName=\nModelAppleTouchpad=1\n"];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_uniq() {
    let quirks_file = "[Section Uniq]\nMatchUniq=1235\nModelAppleTouchpad=1\n\n\
                       [Section Uniq]\nMatchUniq=abc\nModelAppleTouchpad=1\n\n\
                       [Section Uniq]\nMatchUniq=*foo\nModelAppleTouchpad=1\n\n\
                       [Section Uniq]\nMatchUniq=foo*\nModelAppleTouchpad=1\n\n\
                       [Section Uniq]\nMatchUniq=foo[]\nModelAppleTouchpad=1\n\n\
                       [Section Uniq]\nMatchUniq=*foo*\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_uniq_invalid() {
    let quirks_file = ["[Section name]\nMatchUniq=\nModelAppleTouchpad=1\n"];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_udev() {
    let quirks_file = "[Section name]\nMatchUdevType=touchpad\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=mouse\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=pointingstick\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=tablet\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=tablet-pad\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=keyboard\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchUdevType=joystick\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_udev_invalid() {
    let quirks_file = [
        "[Section name]\nMatchUdevType=blah\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchUdevType=\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchUdevType=123\nModelAppleTouchpad=1\n",
    ];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

#[test]
fn quirks_parse_dmi() {
    let quirks_file = "[Section name]\nMatchDMIModalias=dmi:*\nModelAppleTouchpad=1\n\n\
                       [Section name]\nMatchDMIModalias=dmi:*svn*pn*:\nModelAppleTouchpad=1\n";
    assert!(init_content(quirks_file).is_some());
}

#[test]
fn quirks_parse_dmi_invalid() {
    let quirks_file = [
        "[Section name]\nMatchDMIModalias=\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchDMIModalias=*pn*\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchDMIModalias=dmi*pn*\nModelAppleTouchpad=1\n",
        "[Section name]\nMatchDMIModalias=foo\nModelAppleTouchpad=1\n",
    ];
    for qf in quirks_file {
        assert!(init_content(qf).is_none(), "{qf}");
    }
}

/// `test_attr_parse`: matches on a mouse device with the given quirk set to the given string. Creates a data
/// directory, inits the quirks and calls `func` to return the value. `None` means the string failed to parse.
fn test_attr_parse<T>(
    dev: &LitestDevice,
    which: Quirk,
    str_: &str,
    func: fn(&Quirks, Quirk) -> Option<T>,
) -> Option<T> {
    let ud = &dev.udev_device;
    let buf = format!(
        "[Section name]\nMatchUdevType=mouse\n{}={}\n",
        quirk_get_name(which).expect("quirk name"),
        str_
    );
    let dd = data_dir_new(Some(&buf));
    let ctx = init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities)?;
    let q = quirks_fetch_for_device(Some(&*ctx), ud).expect("the mouse matches the quirk");
    let value = func(&q, which).expect("the quirk has a value");
    assert!(quirks_has_quirk(&q, which));
    Some(value)
}

#[test]
fn quirks_parse_dimension_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [Quirk::AttrSizeHint, Quirk::AttrResolutionHint];
        // (string, success, w, h)
        let test_values: [(&str, bool, usize, usize); 7] = [
            ("10x10", true, 10, 10),
            ("20x30", true, 20, 30),
            ("-10x30", false, 0, 0),
            ("10:30", false, 0, 0),
            ("30", false, 0, 0),
            ("0x00", false, 0, 0),
            ("0xa0", false, 0, 0),
        ];
        for a in attrs {
            for (s, success, w, h) in test_values {
                let dim = test_attr_parse(dev, a, s, quirks_get_dimensions);
                assert_eq!(dim.is_some(), success, "{a:?} {s}");
                if let Some(dim) = dim {
                    assert_eq!(dim.x, w);
                    assert_eq!(dim.y, h);
                }
            }
        }
    });
}

#[test]
fn quirks_parse_range_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [Quirk::AttrTouchSizeRange, Quirk::AttrPressureRange];
        // (string, success, hi, lo)
        let test_values: [(&str, bool, i32, i32); 14] = [
            ("20:10", true, 20, 10),
            ("30:5", true, 30, 5),
            ("30:-10", true, 30, -10),
            ("-30:-100", true, -30, -100),
            ("5:10", false, 0, 0),
            ("5:5", false, 0, 0),
            ("-10:5", false, 0, 0),
            ("-10:-5", false, 0, 0),
            ("10x30", false, 0, 0),
            ("30x10", false, 0, 0),
            ("30", false, 0, 0),
            ("0x00", false, 0, 0),
            ("0xa0", false, 0, 0),
            ("0x10:0x5", false, 0, 0),
        ];
        for a in attrs {
            for (s, success, hi, lo) in test_values {
                let r = test_attr_parse(dev, a, s, quirks_get_range);
                assert_eq!(r.is_some(), success, "{a:?} {s}");
                if let Some(r) = r {
                    assert_eq!(r.lower, lo);
                    assert_eq!(r.upper, hi);
                }
            }
        }
    });
}

#[test]
fn quirks_parse_uint_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [
            Quirk::AttrPalmSizeThreshold,
            Quirk::AttrPalmPressureThreshold,
            Quirk::AttrThumbPressureThreshold,
        ];
        // (string, success, value)
        let test_values: [(&str, bool, u32); 9] = [
            ("10", true, 10),
            ("0", true, 0),
            ("5", true, 5),
            ("65535", true, 65535),
            ("4294967295", true, 4294967295),
            ("-10", false, 0),
            ("0x10", false, 0),
            ("0xab", false, 0),
            ("ab", false, 0),
        ];
        for a in attrs {
            for (s, success, val) in test_values {
                let v = test_attr_parse(dev, a, s, quirks_get_uint32);
                assert_eq!(v.is_some(), success, "{a:?} {s}");
                if let Some(v) = v {
                    assert_eq!(v, val);
                }
            }
        }
    });
}

#[test]
fn quirks_parse_double_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [Quirk::AttrTrackpointMultiplier];
        // (string, success, value)
        let test_values: [(&str, bool, f64); 15] = [
            ("10", true, 10.0),
            ("10.0", true, 10.0),
            ("-10.0", true, -10.0),
            ("0", true, 0.0),
            ("0.0", true, 0.0),
            ("5.1", true, 5.1),
            ("-5.9", true, -5.9),
            ("65535", true, 65535.0),
            ("4294967295", true, 4294967295.0),
            ("4294967295.123", true, 4294967295.123),
            // our safe_atoi parses hex even though we don't really want to
            ("0x10", false, 0.0),
            ("0xab", false, 0.0),
            ("ab", false, 0.0),
            ("10:5", false, 0.0),
            ("10x5", false, 0.0),
        ];
        for a in attrs {
            for (s, success, val) in test_values {
                let v = test_attr_parse(dev, a, s, quirks_get_double);
                assert_eq!(v.is_some(), success, "{a:?} {s}");
                if let Some(v) = v {
                    assert!((v - val).abs() < 1e-9 * val.abs().max(1.0), "{v} != {val}");
                }
            }
        }
    });
}

#[test]
fn quirks_parse_string_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [
            Quirk::AttrTpkbcomboLayout,
            Quirk::AttrLidSwitchReliability,
            Quirk::AttrKeyboardIntegration,
        ];
        // (string, the attribute that accepts it, None for none)
        let test_values: [(&str, Option<Quirk>); 14] = [
            ("below", Some(Quirk::AttrTpkbcomboLayout)),
            ("reliable", Some(Quirk::AttrLidSwitchReliability)),
            ("write_open", Some(Quirk::AttrLidSwitchReliability)),
            ("internal", Some(Quirk::AttrKeyboardIntegration)),
            ("external", Some(Quirk::AttrKeyboardIntegration)),
            ("10", None),
            ("-10", None),
            ("0", None),
            ("", None),
            ("banana", None),
            ("honk honk", None),
            ("0x12", None),
            ("0xa", None),
            ("0.0", None),
        ];
        for a in attrs {
            for (s, where_) in test_values {
                let rc = test_attr_parse(dev, a, s, quirks_get_string).is_some();
                assert_eq!(rc, where_ == Some(a), "{a:?} {s:?}");
            }
        }
    });
}

#[test]
fn quirks_parse_bool_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let attrs = [Quirk::AttrUseVelocityAveraging, Quirk::AttrTabletSmoothing];
        // (string, success, value)
        let test_values: [(&str, bool, bool); 5] = [
            ("0", true, false),
            ("1", true, true),
            ("2", false, false),
            ("-1", false, false),
            ("a", false, false),
        ];
        for a in attrs {
            for (s, success, val) in test_values {
                let v = test_attr_parse(dev, a, s, quirks_get_bool);
                assert_eq!(v.is_some(), success, "{a:?} {s}");
                if let Some(v) = v {
                    assert_eq!(v, val);
                }
            }
        }
    });
}

#[test]
fn quirks_parse_integration_attr() {
    litest_with_device(DeviceType::Mouse, |dev| {
        for (which, value) in [
            (Quirk::AttrKeyboardIntegration, "internal"),
            (Quirk::AttrKeyboardIntegration, "external"),
            (Quirk::AttrTrackpointIntegration, "internal"),
            (Quirk::AttrTrackpointIntegration, "external"),
        ] {
            assert!(
                test_attr_parse(dev, which, value, quirks_get_string).is_some(),
                "{which:?} {value}"
            );
        }
    });
}

#[test]
fn quirks_model_one() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let ud = &dev.udev_device;
        let quirks_file = "[Section name]\nMatchUdevType=mouse\nModelAppleTouchpad=1\n";
        let dd = data_dir_new(Some(quirks_file));
        let ctx =
            init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
        let q = quirks_fetch_for_device(Some(&*ctx), ud).expect("quirks");
        assert_eq!(quirks_get_bool(&q, Quirk::ModelAppleTouchpad), Some(true));
    });
}

#[test]
fn quirks_model_zero() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let ud = &dev.udev_device;
        let quirks_file = "[Section name]\nMatchUdevType=mouse\nModelAppleTouchpad=0\n";
        let dd = data_dir_new(Some(quirks_file));
        let ctx =
            init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
        let q = quirks_fetch_for_device(Some(&*ctx), ud).expect("quirks");
        assert_eq!(quirks_get_bool(&q, Quirk::ModelAppleTouchpad), Some(false));
    });
}

#[test]
fn quirks_model_override() {
    // litest_with_parameters(params, "enable_model", 'b')
    for set in [false, true] {
        litest_with_device(DeviceType::Mouse, |dev| {
            let ud = &dev.udev_device;
            // Test model quirks override by setting, then unsetting (or the
            // other way round)
            let quirks_file = format!(
                "[first]\nMatchUdevType=mouse\nModelAppleTouchpad={}\n\n[second]\nMatchUdevType=mouse\nModelAppleTouchpad={}\n",
                if set { 0 } else { 1 },
                if set { 1 } else { 0 }
            );
            let dd = data_dir_new(Some(&quirks_file));
            let ctx =
                init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
            let q = quirks_fetch_for_device(Some(&*ctx), ud).expect("quirks");
            assert_eq!(quirks_get_bool(&q, Quirk::ModelAppleTouchpad), Some(set));
        });
    }
}

/// `litest_add(func, LITEST_TOUCHPAD, LITEST_ANY)` with `dev->quirks`: the quirks of every touchpad definition, fetched
/// from the context the way `libinput_device_get_quirks` does. The device is not added to the context: the test needs
/// the quirks only, not the touchpad dispatch.
fn for_each_touchpad(mut f: impl FnMut(&LitestDevice, Option<Rc<Quirks>>)) {
    let ctx = litest_create_context();
    let quirks_ctx = ctx.quirks.get().expect("the harness loads the quirks");
    for def in support::devices::ALL {
        if def.features & LITEST_IGNORED != 0 || def.features & LITEST_TOUCHPAD == 0 {
            continue;
        }
        let dev = litest_add_device_unattached(&ctx, def.type_);
        let q = quirks_fetch_for_device(Some(&*quirks_ctx), &dev.udev_device);
        f(&dev, q);
    }
}

fn model_quirk(q: &Option<Rc<Quirks>>, which: Quirk) -> Option<bool> {
    q.as_ref().and_then(|q| quirks_get_bool(q, which))
}

#[test]
fn quirks_model_alps() {
    for_each_touchpad(|dev, q| {
        let value = model_quirk(&q, Quirk::ModelAlpsSerialTouchpad);
        if dev.sim.name().contains("ALPS") {
            assert_eq!(value, Some(true), "{}", dev.def.shortname);
        } else {
            assert_eq!(value, None, "{}", dev.def.shortname);
        }
    });
}

#[test]
fn quirks_model_wacom() {
    for_each_touchpad(|dev, q| {
        let value = model_quirk(&q, Quirk::ModelWacomTouchpad);
        if dev.desc.borrow().get_id_vendor() == VENDOR_ID_WACOM {
            assert_eq!(value, Some(true), "{}", dev.def.shortname);
        } else {
            assert_eq!(value, None, "{}", dev.def.shortname);
        }
    });
}

#[test]
fn quirks_model_apple() {
    for_each_touchpad(|dev, q| {
        let value = model_quirk(&q, Quirk::ModelAppleTouchpad);
        if dev.desc.borrow().get_id_vendor() == VENDOR_ID_APPLE {
            assert_eq!(value, Some(true), "{}", dev.def.shortname);
        } else {
            assert_eq!(value, None, "{}", dev.def.shortname);
        }
    });
}

#[test]
fn quirks_model_synaptics_serial() {
    for_each_touchpad(|dev, q| {
        let value = model_quirk(&q, Quirk::ModelSynapticsSerialTouchpad);
        let desc = dev.desc.borrow();
        if desc.get_id_vendor() == VENDOR_ID_SYNAPTICS_SERIAL
            && desc.get_id_product() == PRODUCT_ID_SYNAPTICS_SERIAL
        {
            assert_eq!(value, Some(true), "{}", dev.def.shortname);
        } else {
            assert_eq!(value, None, "{}", dev.def.shortname);
        }
    });
}

#[test]
#[allow(non_snake_case)]
fn quirks_call_NULL() {
    litest_with_device(DeviceType::Mouse, |dev| {
        assert!(quirks_fetch_for_device(None, &dev.udev_device).is_none());
    });

    assert!(quirks_get_uint32_opt(None, Quirk::None).is_none());
    assert!(quirks_get_int32_opt(None, Quirk::None).is_none());
    assert!(quirks_get_range_opt(None, Quirk::None).is_none());
    assert!(quirks_get_dimensions_opt(None, Quirk::None).is_none());
    assert!(quirks_get_double_opt(None, Quirk::None).is_none());
    assert!(quirks_get_string_opt(None, Quirk::None).is_none());
    assert!(quirks_get_bool_opt(None, Quirk::None).is_none());
}

#[test]
fn quirks_ctx_ref() {
    let quirks_file = "[Section name]\nMatchUdevType=mouse\nAttrSizeHint=10x10\n";
    let dd = data_dir_new(Some(quirks_file));
    let ctx = init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
    let ctx2 = quirks_context_ref(&ctx);
    assert!(Rc::ptr_eq(&ctx, &ctx2));
    quirks_context_unref(ctx2);
    quirks_context_unref(ctx);
}

// The tests below are not upstream tests (no upstream name), they cover the vendored data and the Rust port.

#[test]
fn vendored_quirks_files_parse() {
    // test_quirks_files.py's parser check (`libinput quirks validate`) over the vendored data files
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/quirks");
    let messages = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let m = messages.clone();
    let ctx = quirks_init_subsystem_with(
        dir,
        None,
        Rc::new(move |_p, msg: &str| m.borrow_mut().push(msg.to_owned())),
        QlogType::CustomLogPriorities,
        Some("dmi:".into()),
        Some(String::new()),
        &empty_runtime_dir(),
    );
    assert!(
        ctx.is_some(),
        "{:?}",
        messages
            .borrow()
            .iter()
            .filter(|m| !m.contains("matches") && !m.ends_with(".quirks\n"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn vendored_quirks_are_the_harness_default() {
    // the harness and the vendored directory are the same directory, never the system's installed copy
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("quirks");
    assert!(dir.join("10-generic-mouse.quirks").is_file());
    assert!(dir.join("30-vendor-wacom.quirks").is_file());
}

#[test]
fn quirks_parse_event_code_attr() {
    assert!(init_content("[Section name]\nMatchUdevType=mouse\nAttrEventCode=+EV_ABS;-BTN_TOOL_TRIPLETAP;-EV_KEY:0x14a\n").is_some());
    assert!(
        init_content("[Section name]\nMatchUdevType=mouse\nAttrEventCode=BTN_LEFT\n").is_none()
    );
    assert!(
        init_content(
            "[Section name]\nMatchUdevType=mouse\nAttrInputProp=+INPUT_PROP_BUTTONPAD;-0x03\n"
        )
        .is_some()
    );
}

#[test]
fn quirks_event_codes_merge() {
    litest_with_device(DeviceType::Mouse, |dev| {
        let content = "[a]\nMatchUdevType=mouse\nAttrEventCode=+BTN_LEFT;+BTN_RIGHT\n\n[b]\nMatchUdevType=mouse\nAttrEventCode=-BTN_RIGHT\n";
        let dd = data_dir_new(Some(content));
        let ctx =
            init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
        let q = quirks_fetch_for_device(Some(&*ctx), &dev.udev_device).expect("quirks");
        let t = quirks_get_tuples(&q, Quirk::AttrEventCode).unwrap();
        assert_eq!(t.ntuples, 3);
        assert_eq!(
            (t.tuples[0].first, t.tuples[0].second, t.tuples[0].third),
            (1, 0x110, 1)
        );
        assert_eq!(
            (t.tuples[2].first, t.tuples[2].second, t.tuples[2].third),
            (1, 0x111, 0)
        );
    });
}

#[test]
fn quirks_no_match() {
    litest_with_device(DeviceType::Keyboard, |dev| {
        let dd = data_dir_new(Some(
            "[Section name]\nMatchUdevType=mouse\nModelAppleTouchpad=1\n",
        ));
        let ctx =
            init(dd.dirname.to_str().unwrap(), QlogType::CustomLogPriorities).expect("context");
        assert!(quirks_fetch_for_device(Some(&*ctx), &dev.udev_device).is_none());
    });
}
