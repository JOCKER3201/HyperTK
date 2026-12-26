// Port of the udev/ directory of libinput 1.31.3 (MIT, Copyright 2015 Red Hat, Inc.):
//   udev/libinput-device-group.c, udev/libinput-fuzz-extract.c, udev/libinput-fuzz-to-zero.c,
//   udev/80-libinput-device-groups.rules.in and udev/90-libinput-fuzz-override.rules.in.
// The rest of this crate is a clean-room libudev replacement; this file is the one exception and
// translates MIT code. The helpers `str_sanitize`, `safe_atoi` and `parse_evdev_abs_prop` are copies of
// libinput's src/util-strings.h and src/util-prop-parsers.c (the libinput crate depends on this one, so it
// cannot be used from here).
//
// Copyright 2015 Red Hat, Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
// associated documentation files (the "Software"), to deal in the Software without restriction, including
// without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the
// following conditions:
//
// The above copyright notice and this permission notice (including the next paragraph) shall be included
// in all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
// LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO
// EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
// IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
// USE OR OTHER DEALINGS IN THE SOFTWARE.

//! libinput's udev rules and helper programs, as functions.
//!
//! libinput ships three small programs and two rules files for udev. Without a udev daemon nothing runs
//! them, so libinput would see no `LIBINPUT_DEVICE_GROUP` (tablet, pad and finger pairing breaks) and no
//! `LIBINPUT_FUZZ_xx` (it logs fuzz warnings for every touchpad with a kernel fuzz). This module has the
//! three programs as functions and the rules as the gate that decides when [`crate::Device`] computes the
//! properties itself (only when no udev daemon runs):
//!
//! | libinput | this module |
//! |---|---|
//! | `libinput-device-group` (`main`) | [`device_group`] |
//! | `80-libinput-device-groups.rules` | [`device_group_rule_matches`] |
//! | `libinput-fuzz-extract`: `handle_absfuzz`, `handle_evdev_abs`, `main` | [`handle_absfuzz`], [`handle_evdev_abs`], [`fuzz_extract`] |
//! | `libinput-fuzz-to-zero`: `reset_absfuzz_to_zero`, `main` | [`reset_absfuzz_to_zero`], [`fuzz_to_zero`] |
//! | `90-libinput-fuzz-override.rules` | [`fuzz_override_rule_matches`] |
//!
//! The fuzz override is a two-step process upstream: `libinput-fuzz-extract` publishes the kernel's fuzz as
//! `LIBINPUT_FUZZ_xx` and `libinput-fuzz-to-zero` sets the kernel's fuzz to 0, once, when the device is
//! added. `Device` does the same on its first property lookup of a touchpad or touchscreen and remembers the
//! extracted values in the [`crate::Udev`] context (the stand-in for udev's database), so a second `Device`
//! of the same node still sees them. Opening the node needs the permissions udev's helper has; without
//! them (an unprivileged process, a missing node) the helpers do nothing, as upstream, and nothing is
//! remembered.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileTypeExt;

use hypertk_evdev::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_X, ABS_Y, EV_ABS, Evdev, InputAbsinfo,
};

use crate::device::Device;
use crate::glob::fnmatch;

/// The position axes whose fuzz libinput moves into a property (`axes[]` of the fuzz helpers).
const FUZZ_AXES: [u16; 4] = [ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y];

const ABS_MASK_MIN: u32 = 0x1;
const ABS_MASK_MAX: u32 = 0x2;
const ABS_MASK_RES: u32 = 0x4;
const ABS_MASK_FUZZ: u32 = 0x8;
const ABS_MASK_FLAT: u32 = 0x10;

// PORT: libwacom branches of libinput-device-group.c (wacom_handle_paired, wacom_handle_ekr and
// find_tree_distance) are not ported: libwacom is an excluded dependency (GPL-free build, no tablet database).
// With HAVE_LIBWACOM unset upstream computes the group exactly as below.

/// A copy of `s` (at most 512 bytes) with `%` doubled and control characters replaced by `?`
/// (`str_sanitize` of util-strings.h).
fn str_sanitize(s: &str) -> String {
    let bytes = &s.as_bytes()[..s.len().min(512)];
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &c in bytes {
        if c == b'%' {
            out.extend_from_slice(b"%%");
        } else if c < 0x20 || c == 0x7f {
            out.push(b'?');
        } else {
            out.push(c);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `safe_atoi` of util-strings.h: `strtol` in base 10 that must consume the whole string and fit an `int`.
fn safe_atoi(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let negative = match bytes.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let start = i;
    let mut value: i128 = 0;
    while let Some(d) = bytes.get(i).and_then(|b| (*b as char).to_digit(10)) {
        // Saturate far outside the range of an `int`: strtol reports ERANGE there too.
        value = (value * 10 + i128::from(d)).min(i128::from(i64::MAX) + 1);
        i += 1;
    }
    if i == start || i != bytes.len() {
        return None;
    }
    let value = if negative { -value } else { value };
    i32::try_from(value).ok()
}

/// `parse_evdev_abs_prop` of util-prop-parsers.c: parses `min:max:res:fuzz:flat` (any element may be empty).
/// Returns the mask of the values set; `abs` is updated for the set bits.
fn parse_evdev_abs_prop(prop: &str, abs: &mut InputAbsinfo) -> u32 {
    let mut mask = 0u32;
    let mut values = [0i32; 5];

    // basic sanity check: 5 digits for min/max, 3 for resolution, fuzz, flat and the colons. That's plenty,
    // anything over is garbage
    if prop.len() > 24 {
        return 0;
    }

    let mut current = Some(prop);
    let mut bit = ABS_MASK_MIN;
    let mut val = 0usize;
    while let Some(cur) = current {
        if cur.is_empty() || bit > ABS_MASK_FLAT {
            break;
        }
        if !cur.starts_with(':') {
            let (token, next) = match cur.split_once(':') {
                Some((token, next)) => (token, Some(next)),
                None => (cur, None),
            };
            match safe_atoi(token) {
                Some(v) => values[val] = v,
                None => return 0,
            }
            mask |= bit;
            current = next;
        } else {
            current = Some(&cur[1..]);
        }
        bit <<= 1;
        val += 1;
    }

    if mask & ABS_MASK_MIN != 0 {
        abs.minimum = values[0];
    }
    if mask & ABS_MASK_MAX != 0 {
        abs.maximum = values[1];
    }
    if mask & ABS_MASK_RES != 0 {
        abs.resolution = values[2];
    }
    if mask & ABS_MASK_FUZZ != 0 {
        abs.fuzz = values[3];
    }
    if mask & ABS_MASK_FLAT != 0 {
        abs.flat = values[4];
    }
    mask
}

/// One field of `sscanf(s, "%x")`: skips white space, takes an optional sign and `0x` prefix and the hex
/// digits. Returns the value (as `unsigned int`) and the bytes consumed.
fn scan_hex(s: &str) -> Option<(u32, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let negative = match bytes.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    if bytes.get(i) == Some(&b'0')
        && matches!(bytes.get(i + 1), Some(b'x' | b'X'))
        && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        i += 2;
    }
    let start = i;
    let mut value: u64 = 0;
    while let Some(d) = bytes.get(i).and_then(|b| (*b as char).to_digit(16)) {
        value = value.saturating_mul(16).saturating_add(u64::from(d));
        i += 1;
    }
    if i == start {
        return None;
    }
    let value = if negative {
        value.wrapping_neg()
    } else {
        value
    };
    Some((value as u32, i))
}

/// `sscanf(product, "%x/%x/%x/%x", ...)`: the four numbers when all four were converted.
fn scan_product(product: &str) -> Option<(u32, u32, u32, u32)> {
    let mut rest = product;
    let mut fields = [0u32; 4];
    for (n, field) in fields.iter_mut().enumerate() {
        let (v, used) = scan_hex(rest)?;
        *field = v;
        rest = &rest[used..];
        if n < 3 {
            rest = rest.strip_prefix('/')?;
        }
    }
    Some((fields[0], fields[1], fields[2], fields[3]))
}

/// The device itself followed by its ancestors, nearest first (the order `ATTRS{}` matches in).
fn chain(device: &Device) -> impl Iterator<Item = Device> {
    std::iter::successors(Some(device.clone()), Device::parent)
}

/// `libinput-device-group`: the `LIBINPUT_DEVICE_GROUP` value of the evdev node `device`, `None` where the
/// program prints nothing and fails.
///
/// The first device on the way up with a `phys` attribute decides: for a tablet that value looks like
/// `usb-0000:00:14.0-1/input1`, and the part before `/input1` identifies the physical device that all of its
/// evdev nodes share.
pub fn device_group(device: &Device) -> Option<String> {
    // Find the first parent with ATTRS{phys} set. For tablets that value looks like usb-0000:00:14.0-1/input1.
    // Drop the /input1 bit and use the remainder as device group identifier
    let (device, phys) = chain(device).find_map(|d| {
        let phys = d.sysattr_value("phys").map(|p| str_sanitize(&p))?;
        Some((d, phys))
    })?;

    // udev sets PRODUCT on the same device we find PHYS on, let's rely on that
    let product = device.kernel_env_value("PRODUCT").unwrap_or("00/00/00/00");

    let mut group = match scan_product(product) {
        None => format!("{product}:{phys}"),
        Some((bustype, vendor_id, product_id, _version)) => {
            format!("{bustype:x}/{vendor_id:x}/{product_id:x}:{phys}")
        }
    };
    // PORT: snprintf into char group[1024] keeps at most 1023 bytes; cut on a character boundary.
    if group.len() > 1023 {
        let mut end = 1023;
        while !group.is_char_boundary(end) {
            end -= 1;
        }
        group.truncate(end);
    }

    if let Some(i) = group.find("/input") {
        group.truncate(i);
    }

    // Cintiq 22HD Touch has
    // usb-0000:00:14.0-6.3.1/input0 for the touch
    // usb-0000:00:14.0-6.3.0/input0 for the pen
    // Check if there's a . after the last -, if so, cut off the string there.
    if let Some(dot) = group.rfind('.')
        && group.rfind('-').is_none_or(|dash| dot > dash)
    {
        group.truncate(dot);
    }

    Some(group)
}

/// Opens the evdev node of `device` (`open(devnode, O_RDONLY)` or `O_RDWR`) as a libevdev device.
fn open_evdev(device: &Device, write: bool) -> Option<Evdev> {
    let node = device.devnode()?;
    // PORT: only character devices are opened (a FIFO in the place of the node would block `open`).
    if !std::fs::metadata(node).ok()?.file_type().is_char_device() {
        return None;
    }
    let file = OpenOptions::new().read(true).write(write).open(node).ok()?;
    Evdev::new_owning_fd(OwnedFd::from(file)).ok()
}

/// `handle_absfuzz` of libinput-fuzz-extract: for a non-zero fuzz on the x/y axes, the `LIBINPUT_FUZZ_xx`
/// property that reports it. `evdev` is the open device (`libevdev_new_from_fd`).
pub fn handle_absfuzz(evdev: &Evdev) -> Vec<(String, String)> {
    let mut props = Vec::new();
    if !evdev.has_event_type(EV_ABS) {
        return props;
    }
    for code in FUZZ_AXES {
        let fuzz = evdev.get_abs_fuzz(code);
        if fuzz != 0 {
            props.push((format!("LIBINPUT_FUZZ_{code:02x}"), fuzz.to_string()));
        }
    }
    props
}

/// `handle_evdev_abs` of libinput-fuzz-extract: where a device has `EVDEV_ABS_xx` set with a fuzz, that fuzz
/// hasn't been applied to the kernel yet. `property` looks a device property up.
pub fn handle_evdev_abs(property: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut props = Vec::new();
    for code in FUZZ_AXES {
        let Some(prop) = property(&format!("EVDEV_ABS_{code:02X}")) else {
            continue;
        };
        let mut abs = InputAbsinfo::default();
        let mask = parse_evdev_abs_prop(&prop, &mut abs);
        if mask & ABS_MASK_FUZZ != 0 {
            props.push((format!("LIBINPUT_FUZZ_{code:02x}"), abs.fuzz.to_string()));
        }
    }
    props
}

/// The two halves of `libinput-fuzz-extract`'s `main` on already resolved inputs. The flag says whether the
/// kernel's fuzz could be read (the node was opened).
fn fuzz_extract_with(
    device: &Device,
    property: &dyn Fn(&str) -> Option<String>,
) -> (Vec<(String, String)>, bool) {
    let mut props = Vec::new();
    let mut read = false;
    if let Some(evdev) = open_evdev(device, false) {
        props.extend(handle_absfuzz(&evdev));
        read = true;
    }
    props.extend(handle_evdev_abs(property));
    (props, read)
}

/// `libinput-fuzz-extract`: the `LIBINPUT_FUZZ_xx` lines the program prints for `device`, in print order (a
/// later line of the same name overrides an earlier one).
///
/// The kernel's fuzz comes from the device node, so this needs the permission to open it; `EVDEV_ABS_xx`
/// comes from the device's properties.
pub fn fuzz_extract(device: &Device) -> Vec<(String, String)> {
    fuzz_extract_with(device, &|name| {
        device.property_value(name).map(str::to_owned)
    })
    .0
}

/// `reset_absfuzz_to_zero` of libinput-fuzz-to-zero: sets the kernel's fuzz of the position axes to 0.
pub fn reset_absfuzz_to_zero(evdev: &mut Evdev) {
    if !evdev.has_event_type(EV_ABS) {
        return;
    }
    for code in FUZZ_AXES {
        let fuzz = evdev.get_abs_fuzz(code);
        if fuzz == 0 {
            continue;
        }
        let Some(info) = evdev.get_abs_info(code) else {
            continue;
        };
        let mut abs = *info;
        abs.fuzz = 0;
        // The program ignores the result: a kernel that refuses leaves the fuzz as it was.
        let _ = evdev.kernel_set_abs_info(code, &abs);
    }
}

/// `libinput-fuzz-to-zero`: sets the kernel's fuzz of `device`'s position axes to 0. Needs the permission to
/// open the node for writing and does nothing without it.
pub fn fuzz_to_zero(device: &Device) {
    if let Some(mut evdev) = open_evdev(device, true) {
        reset_absfuzz_to_zero(&mut evdev);
    }
}

/// The state of `ATTRS{name}` matching: the attribute of the device or of one of its ancestors.
fn any_attr(device: &Device, name: &str, matches: impl Fn(&str) -> bool) -> bool {
    chain(device).any(|d| d.sysattr_value(name).is_some_and(|v| matches(&v)))
}

/// `80-libinput-device-groups.rules`: whether the rule imports `libinput-device-group` for the device (not a
/// removal, `KERNEL=="event[0-9]*"` and `ATTRS{phys}=="?*"`).
pub fn device_group_rule_matches(device: &Device) -> bool {
    device.action() != Some("remove")
        && fnmatch("event[0-9]*", device.sysname())
        && any_attr(device, "phys", |v| fnmatch("?*", v))
}

/// `90-libinput-fuzz-override.rules`: whether the rule runs the fuzz helpers for the device (not a removal,
/// `KERNEL=="event*"`, `ATTRS{capabilities/abs}!="0"` and a touchpad or touchscreen). `properties` are the
/// device's properties so far, with the `ID_INPUT_*` classification.
pub fn fuzz_override_rule_matches(device: &Device, properties: &BTreeMap<String, String>) -> bool {
    let is = |name: &str| properties.get(name).is_some_and(|v| v == "1");
    device.action() != Some("remove")
        && fnmatch("event*", device.sysname())
        && any_attr(device, "capabilities/abs", |v| v != "0")
        && (is("ID_INPUT_TOUCHPAD") || is("ID_INPUT_TOUCHSCREEN"))
}

/// The properties libinput's rules give `device`, which `Device` adds when no udev daemon runs. `properties`
/// are the device's properties so far (kernel environment and `ID_INPUT_*` classification).
pub(crate) fn rule_properties(
    device: &Device,
    properties: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if device_group_rule_matches(device)
        && let Some(group) = device_group(device)
    {
        out.push(("LIBINPUT_DEVICE_GROUP".to_owned(), group));
    }
    if fuzz_override_rule_matches(device, properties) {
        let udev = device.udev();
        let syspath = device.syspath();
        match udev.fuzz_recall(syspath) {
            Some(remembered) => out.extend(remembered),
            None => {
                let lookup = |name: &str| properties.get(name).cloned();
                // IMPORT{program}="libinput-fuzz-extract", then RUN{program}+="libinput-fuzz-to-zero"
                let (extracted, read) = fuzz_extract_with(device, &lookup);
                fuzz_to_zero(device);
                if read {
                    // Once the kernel's fuzz is zero, extracting again would lose the information.
                    udev.fuzz_remember(syspath, extracted.clone());
                }
                out.extend(extracted);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_matches_upstream() {
        assert_eq!(
            str_sanitize("usb-0000:00:14.0-1/input1"),
            "usb-0000:00:14.0-1/input1"
        );
        assert_eq!(str_sanitize("a%b\x01c\x7fd"), "a%%b?c?d");
        assert_eq!(str_sanitize(&"x".repeat(600)).len(), 512);
    }

    #[test]
    fn product_scan_follows_sscanf() {
        assert_eq!(
            scan_product("3/56a/357/111"),
            Some((3, 0x56a, 0x357, 0x111))
        );
        assert_eq!(
            scan_product("3/56a/357/111 trailing"),
            Some((3, 0x56a, 0x357, 0x111))
        );
        assert_eq!(scan_product("0x3/0X56A/357/1"), Some((3, 0x56a, 0x357, 1)));
        assert_eq!(
            scan_product(" 3/ 56a/357/111"),
            Some((3, 0x56a, 0x357, 0x111))
        );
        assert_eq!(scan_product("-1/0/0/0"), Some((u32::MAX, 0, 0, 0)));
        assert_eq!(scan_product("3/56a/357"), None);
        assert_eq!(scan_product("3/56a/357/"), None);
        assert_eq!(scan_product("3-56a/357/111"), None);
        assert_eq!(scan_product("x/56a/357/111"), None);
        assert_eq!(scan_product(""), None);
    }

    #[test]
    fn evdev_abs_property_parser() {
        let mut abs = InputAbsinfo::default();
        assert_eq!(parse_evdev_abs_prop("::::8", &mut abs), ABS_MASK_FLAT);
        assert_eq!(abs.flat, 8);
        let mut abs = InputAbsinfo::default();
        assert_eq!(parse_evdev_abs_prop("1:2:3:4:5", &mut abs), 0x1f);
        assert_eq!(
            (abs.minimum, abs.maximum, abs.resolution, abs.fuzz, abs.flat),
            (1, 2, 3, 4, 5)
        );
        let mut abs = InputAbsinfo::default();
        assert_eq!(parse_evdev_abs_prop(":::7", &mut abs), ABS_MASK_FUZZ);
        assert_eq!(abs.fuzz, 7);
        assert_eq!(parse_evdev_abs_prop("1:2:x", &mut abs), 0);
        assert_eq!(
            parse_evdev_abs_prop("123456789012345678901234567", &mut abs),
            0
        );
        assert_eq!(parse_evdev_abs_prop("", &mut abs), 0);
    }

    #[test]
    fn atoi_matches_strtol() {
        assert_eq!(safe_atoi("12"), Some(12));
        assert_eq!(safe_atoi("-12"), Some(-12));
        assert_eq!(safe_atoi("+3"), Some(3));
        assert_eq!(safe_atoi(" 4"), Some(4));
        assert_eq!(safe_atoi("4 "), None);
        assert_eq!(safe_atoi("1x"), None);
        assert_eq!(safe_atoi(""), None);
        assert_eq!(safe_atoi("2147483648"), None);
        assert_eq!(safe_atoi("-2147483648"), Some(i32::MIN));
        assert_eq!(safe_atoi("99999999999999999999999999"), None);
    }
}
