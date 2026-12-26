// Ported from libevdev 1.13.7 (MIT):
//   libevdev/libevdev-names.c (name to value lookups)
// See LICENSES/libevdev-MIT.txt.
//
// PORT: names are `&str`; the `_n` variants compare the first `len` bytes as strncmp does (stopping at a NUL byte).
// PORT: `-1` results become `None`.

use std::cmp::Ordering;

use crate::event_codes::*;
use crate::libevdev_int::startswith;

/// `struct name_lookup`.
struct NameLookup<'a> {
    name: &'a [u8],
    len: usize,
}

/// `strncmp` over byte slices that end where the slice ends.
fn strncmp(a: &[u8], b: &[u8], n: usize) -> i32 {
    for i in 0..n {
        let ca = a.get(i).copied().unwrap_or(0);
        let cb = b.get(i).copied().unwrap_or(0);
        if ca != cb {
            return i32::from(ca) - i32::from(cb);
        }
        if ca == 0 {
            return 0;
        }
    }
    0
}

/// `cmp_entry`: the lookup compared with `entry`.
fn cmp_entry(lookup: &NameLookup<'_>, entry: &str) -> i32 {
    let mut r = strncmp(lookup.name, entry.as_bytes(), lookup.len);
    if r == 0 {
        if entry.as_bytes().get(lookup.len).is_some_and(|&b| b != 0) {
            r = -1;
        } else {
            r = 0;
        }
    }

    r
}

/// `lookup_name`: a `bsearch` with `cmp_entry`.
fn lookup_name(array: &'static [(&'static str, u32)], lookup: &NameLookup<'_>) -> Option<u32> {
    array
        .binary_search_by(|(entry, _)| {
            // binary_search_by wants the entry compared with the key
            match cmp_entry(lookup, entry) {
                r if r < 0 => Ordering::Greater,
                0 => Ordering::Equal,
                _ => Ordering::Less,
            }
        })
        .ok()
        .map(|i| array[i].1)
}

/// `libevdev_event_type_from_name`.
pub fn event_type_from_name(name: &str) -> Option<u16> {
    event_type_from_name_n(name, name.len())
}

/// `libevdev_event_type_from_name_n`.
pub fn event_type_from_name_n(name: &str, len: usize) -> Option<u16> {
    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(EV_NAMES, &lookup).map(|v| v as u16)
}

/// `type_from_prefix`.
fn type_from_prefix(name: &[u8], len: usize) -> Option<u16> {
    // MAX_ is not allowed, even though EV_MAX exists
    if startswith(name, len, b"MAX_") {
        return None;
    }
    // BTN_ is special as there is no EV_BTN type
    if startswith(name, len, b"BTN_") {
        return Some(EV_KEY);
    }
    // FF_STATUS_ is special as FF_ is a prefix of it, so test it first
    if startswith(name, len, b"FF_STATUS_") {
        return Some(EV_FF_STATUS);
    }

    for (entry, value) in EV_NAMES {
        // skip EV_ prefix so @e is suffix of [EV_]XYZ
        let e = &entry.as_bytes()[3..];
        let l = e.len();

        // compare prefix and test for trailing _
        if len > l && startswith(name, len, e) && name.get(l) == Some(&b'_') {
            return Some(*value as u16);
        }
    }

    None
}

/// `libevdev_event_code_from_name`: the code of `name` within `type_`.
pub fn event_code_from_name(type_: u16, name: &str) -> Option<u16> {
    event_code_from_name_n(type_, name, name.len())
}

/// `libevdev_event_code_from_name_n`.
pub fn event_code_from_name_n(type_: u16, name: &str, len: usize) -> Option<u16> {
    // verify that @name is really of type @type
    let real_type = type_from_prefix(name.as_bytes(), len)?;
    if real_type != type_ {
        return None;
    }

    // now look up the name @name and return the constant
    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(CODE_NAMES, &lookup).map(|v| v as u16)
}

/// `libevdev_event_value_from_name`.
pub fn event_value_from_name(type_: u16, code: u16, name: &str) -> Option<i32> {
    event_value_from_name_n(type_, code, name, name.len())
}

/// `libevdev_event_value_from_name_n`.
pub fn event_value_from_name_n(type_: u16, code: u16, name: &str, len: usize) -> Option<i32> {
    if type_ != EV_ABS || code != ABS_MT_TOOL_TYPE {
        return None;
    }

    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(TOOL_TYPE_NAMES, &lookup).map(|v| v as i32)
}

/// `libevdev_property_from_name`.
pub fn property_from_name(name: &str) -> Option<u16> {
    property_from_name_n(name, name.len())
}

/// `libevdev_property_from_name_n`.
pub fn property_from_name_n(name: &str, len: usize) -> Option<u16> {
    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(PROP_NAMES, &lookup).map(|v| v as u16)
}

/// `libevdev_event_code_from_code_name`: the code of a code name such as
/// `"ABS_Y"`.
pub fn event_code_from_code_name(name: &str) -> Option<u16> {
    event_code_from_code_name_n(name, name.len())
}

/// `libevdev_event_code_from_code_name_n`.
pub fn event_code_from_code_name_n(name: &str, len: usize) -> Option<u16> {
    // now look up the name @name and return the constant
    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(CODE_NAMES, &lookup).map(|v| v as u16)
}

/// `libevdev_event_type_from_code_name`: the type of a code name such as
/// `"ABS_Y"`.
pub fn event_type_from_code_name(name: &str) -> Option<u16> {
    event_type_from_code_name_n(name, name.len())
}

/// `libevdev_event_type_from_code_name_n`.
pub fn event_type_from_code_name_n(name: &str, len: usize) -> Option<u16> {
    // First look up if the name exists, we dont' want to return a valid
    // type for an invalid code name
    let lookup = NameLookup {
        name: name.as_bytes(),
        len,
    };

    lookup_name(CODE_NAMES, &lookup)?;
    type_from_prefix(name.as_bytes(), len)
}
