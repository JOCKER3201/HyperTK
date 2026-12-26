// Ported from libinput 1.31.3 (MIT):
//   test/test_quirks_files.py (test_matches_are_valid, test_match_product_is_not_a_logitech_receiver)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the Python tests are parametrized over every `*.quirks` file of the data directory (`quirksfile`); here each
// PORT: test loops over the files of the vendored directory crates/libinput/quirks. Python's `configparser` in strict
// PORT: mode (no duplicate sections or options, no case conversion of option names) is replaced by `parse_ini` below,
// PORT: which implements the subset of its syntax that the data files use: `[section]` headers, `key=value` lines,
// PORT: whole-line `#`/`;` comments, blank lines and indented continuation lines.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

// see the IDs from
// https://github.com/torvalds/linux/blob/master/drivers/hid/hid-ids.h#L772
// https://github.com/torvalds/linux/blob/master/drivers/hid/hid-logitech-dj.c#L1826
const LOGITECH_RECEIVERS: [u32; 15] = [
    0xC50C, // USB_DEVICE_ID_S510_RECEIVER
    0xC517, // USB_DEVICE_ID_S510_RECEIVER_2
    0xC512, // USB_DEVICE_ID_LOGITECH_CORDLESS_DESKTOP_LX500
    0xC513, // USB_DEVICE_ID_MX3000_RECEIVER
    0xC51B, // USB_DEVICE_ID_LOGITECH_27MHZ_MOUSE_RECEIVER
    0xC52B, // USB_DEVICE_ID_LOGITECH_UNIFYING_RECEIVER
    0xC52F, // USB_DEVICE_ID_LOGITECH_NANO_RECEIVER
    0xC532, // USB_DEVICE_ID_LOGITECH_UNIFYING_RECEIVER_2
    0xC534, // USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_2
    0xC539, // USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_LIGHTSPEED_1
    0xC53F, // USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_LIGHTSPEED_1_1
    0xC53A, // USB_DEVICE_ID_LOGITECH_NANO_RECEIVER_POWERPLAY
    0xC545, // Bolt receiver, not listed in the kernel (yet)
    0xC547, // Bolt receiver, not listed in the kernel (yet)
    0xC548, // Bolt receiver, not listed in the kernel (yet)
];

/// `quirksdir()`
fn quirksdir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("quirks")
}

/// The `*.quirks` files of the data directory, sorted (`pytest_generate_tests`).
fn quirks_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(quirksdir())
        .expect("the vendored quirks directory")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "quirks"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no quirks files found");
    files
}

/// One section: its name and its options in file order.
struct Section {
    name: String,
    options: HashMap<String, String>,
}

/// `configparser.ConfigParser(strict=True)` with `optionxform` left as the identity, for the syntax the data files
/// use. Panics where configparser raises.
fn parse_ini(path: &Path) -> Vec<Section> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut sections: Vec<Section> = Vec::new();
    let mut last_key: Option<String> = None;
    for (n, raw) in text.lines().enumerate() {
        let lineno = n + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let indented = raw.starts_with(char::is_whitespace);
        if let (true, Some(key), Some(section)) = (indented, last_key.as_ref(), sections.last_mut())
        {
            // continuation line of the previous value
            let value = section.options.get_mut(key).expect("last key exists");
            value.push('\n');
            value.push_str(line);
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            assert!(
                !sections.iter().any(|s| s.name == header),
                "{}:{lineno}: duplicate section {header}",
                path.display()
            );
            sections.push(Section {
                name: header.to_owned(),
                options: HashMap::new(),
            });
            last_key = None;
            continue;
        }
        let section = sections
            .last_mut()
            .unwrap_or_else(|| panic!("{}:{lineno}: no section header", path.display()));
        let (key, value) = line
            .split_once(['=', ':'])
            .unwrap_or_else(|| panic!("{}:{lineno}: cannot parse {line:?}", path.display()));
        let key = key.trim().to_owned();
        assert!(
            !section.options.contains_key(&key),
            "{}:{lineno}: duplicate option {key} in [{}]",
            path.display(),
            section.name
        );
        section.options.insert(key.clone(), value.trim().to_owned());
        last_key = Some(key);
    }
    // configparser's "DEFAULT" section is not a section of the file
    sections.retain(|s| s.name != "DEFAULT");
    sections
}

/// `re.match("0x[0-9A-F]{4}", s)`: the match is anchored at the start only.
fn matches_uppercase_hex(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("0x") else {
        return false;
    };
    let digits = rest.as_bytes();
    digits.len() >= 4
        && digits[..4]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

/// Python's `int(s, 16)`, which accepts a `0x` prefix.
fn int_hex(s: &str) -> u32 {
    let digits = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(digits, 16)
        .unwrap_or_else(|_| panic!("invalid literal for int() with base 16: {s:?}"))
}

#[test]
fn test_matches_are_valid() {
    for quirksfile in quirks_files() {
        for section in parse_ini(&quirksfile) {
            let name = &section.name;
            if let Some(bus) = section.options.get("MatchBus") {
                assert!(
                    ["ps2", "usb", "bluetooth", "i2c", "spi"].contains(&bus.as_str()),
                    "{}: {name}: bad MatchBus {bus}",
                    quirksfile.display()
                );
            }

            if let Some(vid) = section.options.get("MatchVendor") {
                assert!(
                    matches_uppercase_hex(vid),
                    "{}: {name}: {vid} must be uppercase hex (0xAB12)",
                    quirksfile.display()
                );
            }

            if let Some(pid) = section.options.get("MatchProduct") {
                assert!(
                    matches_uppercase_hex(pid),
                    "{}: {name}: {pid} must be uppercase hex (0xAB12)",
                    quirksfile.display()
                );
            }
        }
    }
}

#[test]
fn test_match_product_is_not_a_logitech_receiver() {
    for quirksfile in quirks_files() {
        for section in parse_ini(&quirksfile) {
            let vid = int_hex(
                section
                    .options
                    .get("MatchVendor")
                    .map_or("0x0", String::as_str),
            );
            if vid == 0x046D {
                let pid = int_hex(
                    section
                        .options
                        .get("MatchProduct")
                        .map_or("0x0", String::as_str),
                );
                assert!(
                    !LOGITECH_RECEIVERS.contains(&pid),
                    "{}: {}: applies to a Logitech Receiver",
                    quirksfile.display(),
                    section.name
                );
            }
        }
    }
}

// Not an upstream test (no upstream name): the helpers behave like the Python code they replace.

#[test]
fn quirks_files_helpers_follow_python() {
    assert!(matches_uppercase_hex("0x046D"));
    assert!(matches_uppercase_hex("0x046D;0x1234"));
    assert!(!matches_uppercase_hex("0x046d"));
    assert!(!matches_uppercase_hex("046D"));
    assert!(!matches_uppercase_hex("0x46D"));
    assert_eq!(int_hex("0x046D"), 0x46D);
    assert_eq!(int_hex("0x0"), 0);
}
