// Ported from libinput 1.31.3 (MIT):
//   src/util-prop-parsers.h
//   src/util-prop-parsers.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: out-parameters become return values (`Option`); `NULL` props are `Option<&str>` only where upstream accepts NULL.
// PORT: `parse_evcode_property` and `parse_input_prop_property` return a Vec truncated to `max` (upstream's in/out `nevents`).

use crate::evdev_names::{
    libevdev_event_code_from_name, libevdev_event_type_from_name, libevdev_event_type_get_max,
    libevdev_property_from_name,
};
use crate::util_input_event::{InputAbsinfo, InputEvent};
use crate::util_strings::{
    safe_atod, safe_atoi, safe_atou_base, scan_int, strstartswith, strv_from_string,
};

const EV_KEY: i32 = 0x01;
const EV_REL: i32 = 0x02;
const EV_ABS: i32 = 0x03;
const EV_SW: i32 = 0x05;
const INPUT_PROP_MAX: u32 = 0x1f;
const INPUT_PROP_CNT: usize = INPUT_PROP_MAX as usize + 1;
const INPUT_PROP_PRESSUREPAD: u32 = 0x07;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputProp {
    pub prop: u32,
    pub enabled: bool,
}

pub const EVENT_CODE_UNDEFINED: u16 = 0xffff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TpkbcomboLayout {
    Unknown,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchReliability {
    Reliable,
    Unreliable,
    WriteOpen,
}

pub const ABS_MASK_MIN: u32 = 0x1;
pub const ABS_MASK_MAX: u32 = 0x2;
pub const ABS_MASK_RES: u32 = 0x4;
pub const ABS_MASK_FUZZ: u32 = 0x8;
pub const ABS_MASK_FLAT: u32 = 0x10;

/// Parses MOUSE_DPI: the default dpi value on success, 0 on error.
pub fn parse_mouse_dpi_property(prop: Option<&str>) -> i32 {
    let Some(mut prop) = prop else { return 0 };
    let mut is_default = false;
    let mut dpi = 0;

    while !prop.is_empty() {
        if let Some(rest) = prop.strip_prefix(' ') {
            prop = rest;
            continue;
        }
        if let Some(rest) = prop.strip_prefix('*') {
            prop = rest;
            is_default = true;
            if !prop.as_bytes().first().is_some_and(|c| c.is_ascii_digit()) {
                return 0;
            }
        }

        // While we don't do anything with the rate right now we
        // will validate that, if it's present, it is non-zero and
        // positive
        let mut rate = 1;
        let mut nread = 0;
        // sscanf(prop, "%d@%d%n", &dpi, &rate, &nread)
        if let Some((d, n)) = scan_int(prop) {
            dpi = d;
            if prop[n..].starts_with('@') {
                if let Some((r, m)) = scan_int(&prop[n + 1..]) {
                    rate = r;
                    nread = n + 1 + m;
                }
            }
            if nread == 0 {
                nread = n;
            }
        }
        if nread == 0 || dpi <= 0 || rate <= 0 || prop[nread..].starts_with('@') {
            return 0;
        }

        if is_default {
            break;
        }
        prop = &prop[nread..];
    }
    dpi
}

pub fn parse_mouse_wheel_click_count_property(prop: Option<&str>) -> i32 {
    let Some(prop) = prop else { return 0 };
    match safe_atoi(prop) {
        Some(count) if count.abs() <= 360 => count,
        _ => 0,
    }
}

pub fn parse_mouse_wheel_click_angle_property(prop: Option<&str>) -> i32 {
    let Some(prop) = prop else { return 0 };
    match safe_atoi(prop) {
        Some(angle) if angle.abs() <= 360 => angle,
        _ => 0,
    }
}

/// Parses "10x40": both positive integers.
pub fn parse_dimension_property(prop: Option<&str>) -> Option<(usize, usize)> {
    let prop = prop?;
    let (x, n) = scan_int(prop)?;
    let rest = prop[n..].strip_prefix('x')?;
    let (y, _) = scan_int(rest)?;
    if x <= 0 || y <= 0 {
        return None;
    }
    Some((x as usize, y as usize))
}

/// Parses a set of 6 space-separated floats.
pub fn parse_calibration_property(prop: Option<&str>) -> Option<[f32; 6]> {
    let strv = strv_from_string(prop?, " ")?;
    if strv.len() < 6 {
        return None;
    }
    let mut calibration = [0.0f32; 6];
    for (idx, c) in calibration.iter_mut().enumerate() {
        *c = safe_atod(&strv[idx])? as f32;
    }
    Some(calibration)
}

pub fn parse_switch_reliability_property(prop: Option<&str>) -> Option<SwitchReliability> {
    let mut reliability = SwitchReliability::Reliable;
    if parse_switch_reliability_property_raw(prop, Some(&mut reliability)) {
        Some(reliability)
    } else {
        None
    }
}

/// `parse_switch_reliability_property` with the output pointer of the C function, which may be NULL (`None`) as
/// long as the call fails; a successful parse into a NULL pointer dereferences it upstream and panics here.
// PORT: the NULL-taking entry point of `parse_switch_reliability_property`.
pub fn parse_switch_reliability_property_raw(
    prop: Option<&str>,
    reliability: Option<&mut SwitchReliability>,
) -> bool {
    let Some(prop) = prop else {
        *reliability.expect("NULL output pointer") = SwitchReliability::Reliable;
        return true;
    };

    let value = match prop {
        "reliable" => SwitchReliability::Reliable,
        "unreliable" => SwitchReliability::Unreliable,
        "write_open" => SwitchReliability::WriteOpen,
        _ => return false,
    };
    *reliability.expect("NULL output pointer") = value;

    true
}

pub fn parse_tpkbcombo_layout_poperty(prop: Option<&str>) -> Option<TpkbcomboLayout> {
    match prop {
        Some("below") => Some(TpkbcomboLayout::Below),
        _ => None,
    }
}

/// Parses "a:b" with a > b, or "none" (0, 0). Returns `(hi, lo)`.
pub fn parse_range_property(prop: Option<&str>) -> Option<(i32, i32)> {
    let prop = prop?;
    if prop == "none" {
        return Some((0, 0));
    }
    let (first, n) = scan_int(prop)?;
    let rest = prop[n..].strip_prefix(':')?;
    let (second, _) = scan_int(rest)?;
    if second >= first {
        return None;
    }
    Some((first, second))
}

pub fn parse_boolean_property(prop: Option<&str>) -> Option<bool> {
    match prop? {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn parse_evcode_string(s: &str) -> Option<(i32, i32)> {
    let (type_, code);
    if strstartswith(s, "EV_") {
        type_ = libevdev_event_type_from_name(s);
        if type_ == -1 {
            return None;
        }
        code = EVENT_CODE_UNDEFINED as i32;
    } else {
        const MAP: [(&str, i32); 5] = [
            ("KEY_", EV_KEY),
            ("BTN_", EV_KEY),
            ("ABS_", EV_ABS),
            ("REL_", EV_REL),
            ("SW_", EV_SW),
        ];
        let m = MAP.iter().find(|m| strstartswith(s, m.0))?;
        type_ = m.1;
        code = libevdev_event_code_from_name(type_, s);
        if code == -1 {
            return None;
        }
    }
    Some((type_, code))
}

/// Parses "+EV_ABS;+KEY_A;-BTN_TOOL_DOUBLETAP;-ABS_X;" and "EV_KEY:0x123" tuples.
/// At most `max` events are returned; value is 1 for '+' and 0 for '-'.
pub fn parse_evcode_property(prop: &str, max: usize) -> Option<Vec<InputEvent>> {
    // A randomly chosen max so we avoid crazy quirks
    const MAX_EVS: usize = 32;
    let strv = strv_from_string(prop, ";")?;
    if strv.len() > MAX_EVS {
        return None;
    }
    let ncodes = max.min(strv.len());
    let mut evs = Vec::with_capacity(strv.len());
    for s in &strv {
        let enable = match s.as_bytes()[0] {
            b'+' => true,
            b'-' => false,
            _ => return None,
        };
        let s = &s[1..];
        let (type_, code);
        if !s.contains(':') {
            (type_, code) = parse_evcode_string(s)?;
        } else {
            // sscanf(s, "%12[A-Z_]:%x%n", ...)
            let stype_len = s
                .bytes()
                .take(12)
                .take_while(|c| c.is_ascii_uppercase() || *c == b'_')
                .count();
            if stype_len == 0 {
                return None;
            }
            let stype = &s[..stype_len];
            let rest = s[stype_len..].strip_prefix(':')?;
            let hex = rest
                .strip_prefix("0x")
                .or_else(|| rest.strip_prefix("0X"))
                .unwrap_or(rest);
            if hex.is_empty() || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let c = i64::from_str_radix(hex, 16).ok()?;
            type_ = libevdev_event_type_from_name(stype);
            if type_ == -1 || c < 0 || c > libevdev_event_type_get_max(type_) as i64 {
                return None;
            }
            code = c as i32;
        }
        evs.push(InputEvent {
            type_: type_ as u16,
            code: code as u16,
            value: enable as i32,
            ..Default::default()
        });
    }
    evs.truncate(ncodes);
    Some(evs)
}

/// Parses "+INPUT_PROP_BUTTONPAD;-INPUT_PROP_POINTER;+0x123;". At most `max` props are returned.
pub fn parse_input_prop_property(prop: &str, max: usize) -> Option<Vec<InputProp>> {
    let strv = strv_from_string(prop, ";")?;
    if strv.len() > INPUT_PROP_CNT {
        return None;
    }
    let count = max.min(strv.len());
    let mut props = Vec::with_capacity(strv.len());
    for s in &strv {
        let enable = match s.as_bytes()[0] {
            b'+' => true,
            b'-' => false,
            _ => return None,
        };
        let s = &s[1..];
        let prop = if let Some(p) = safe_atou_base(s, 16) {
            if p > INPUT_PROP_MAX {
                return None;
            }
            p
        } else {
            let val = libevdev_property_from_name(s);
            if val == -1 {
                // Remove once we require libevdev 1.13.6
                if s == "INPUT_PROP_PRESSUREPAD" {
                    INPUT_PROP_PRESSUREPAD
                } else {
                    return None;
                }
            } else {
                val as u32
            }
        };
        props.push(InputProp {
            prop,
            enabled: enable,
        });
    }
    props.truncate(count);
    Some(props)
}

/// Parses EVDEV_ABS_00=min:max:res:fuzz:flat (any element may be empty).
/// Returns the mask of the values set; `abs` is updated for the set bits.
pub fn parse_evdev_abs_prop(prop: Option<&str>, abs: &mut InputAbsinfo) -> u32 {
    let mut mask = 0u32;
    let mut values = [0i32; 5];

    // basic sanity check: 5 digits for min/max, 3 for resolution, fuzz,
    // flat and the colons. That's plenty, anything over is garbage
    let Some(prop) = prop else { return 0 };
    if prop.len() > 24 {
        return 0;
    }

    let mut current: Option<&str> = Some(prop);
    let mut bit = ABS_MASK_MIN;
    let mut val = 0usize;
    while let Some(cur) = current {
        if cur.is_empty() || bit > ABS_MASK_FLAT {
            break;
        }
        if !cur.starts_with(':') {
            let (tok, next) = match cur.find(':') {
                Some(i) => (&cur[..i], Some(&cur[i + 1..])),
                None => (cur, None),
            };
            match safe_atoi(tok) {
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
