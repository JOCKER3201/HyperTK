// The generator of `src/event_codes.rs`. The constants are written from the
// kernel input uapi headers; the name tables are a port of libevdev's
// build-time generator (libevdev 1.13.7, MIT, libevdev/make-event-names.py;
// see LICENSES/libevdev-MIT.txt) and select names exactly as it does.
//
// Usage (from the workspace root, with a kernel source tree checked out):
//
//     cargo run -p hypertk-evdev --example generate_event_codes -- \
//         <linux>/include/uapi/linux/input-event-codes.h \
//         <linux>/include/uapi/linux/input.h <linux version> > crates/evdev/src/event_codes.rs
//
// The output is plain constants and lookup tables; the headers are used the
// way any userspace program uses them (Linux-syscall-note).
//
// PORT: make-event-names.py prints a C header; this prints the same tables as Rust statics.
// PORT: the tables read the headers in libevdev's order (input.h, then input-event-codes.h).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

/// A `#define NAME value` from the headers, in definition order.
struct Define {
    name: String,
    value: i64,
}

/// Prefixes that become public constants.
const CONST_PREFIXES: &[&str] = &[
    "EV_",
    "SYN_",
    "KEY_",
    "BTN_",
    "REL_",
    "ABS_",
    "MSC_",
    "SW_",
    "LED_",
    "SND_",
    "REP_",
    "FF_",
    "INPUT_PROP_",
    "MT_TOOL_",
    "BUS_",
];

fn parse_number(token: &str) -> Option<i64> {
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16).ok()
    } else {
        token.parse().ok()
    }
}

fn evaluate(expr: &str, known: &HashMap<String, i64>) -> Option<i64> {
    let expr = expr.trim();
    let expr = expr
        .strip_prefix('(')
        .and_then(|e| e.strip_suffix(')'))
        .unwrap_or(expr);
    let mut sum = 0i64;
    for term in expr.split('+') {
        let term = term.trim();
        sum += parse_number(term).or_else(|| known.get(term).copied())?;
    }
    Some(sum)
}

/// The constants: every define with one of `CONST_PREFIXES`, simple
/// expressions of earlier defines resolved.
fn parse_constants(text: &str, defines: &mut Vec<Define>, known: &mut HashMap<String, i64>) {
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("#define") else {
            continue;
        };
        let rest = rest.split("/*").next().unwrap_or("").trim();
        let mut parts = rest.splitn(2, char::is_whitespace);
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !CONST_PREFIXES.iter().any(|p| name.starts_with(p)) || name.contains('(') {
            continue;
        }
        if let Some(value) = evaluate(value, known) {
            known.insert(name.to_owned(), value);
            defines.push(Define {
                name: name.to_owned(),
                value,
            });
        }
    }
}

// make-event-names.py from here on.

const PREFIXES: &[&str] = &[
    "EV_",
    "REL_",
    "ABS_",
    "KEY_",
    "BTN_",
    "LED_",
    "SND_",
    "MSC_",
    "SW_",
    "FF_",
    "SYN_",
    "REP_",
    "INPUT_PROP_",
    "MT_TOOL_",
];

const DUPLICATES: &[&str] = &[
    "EV_VERSION",
    "BTN_MISC",
    "BTN_MOUSE",
    "BTN_JOYSTICK",
    "BTN_GAMEPAD",
    "BTN_DIGI",
    "BTN_WHEEL",
    "BTN_TRIGGER_HAPPY",
    "SW_MAX",
    "REP_MAX",
];

const IGNORE_PREFIXES: &[&str] = &["SND_PROFILE_"];

const BTN_ADDITIONAL: &[(i64, &str)] = &[(0, "BTN_A"), (0, "BTN_B"), (0, "BTN_X"), (0, "BTN_Y")];

const CODE_PREFIXES: &[&str] = &[
    "REL_", "ABS_", "KEY_", "BTN_", "LED_", "SND_", "MSC_", "SW_", "FF_", "SYN_", "REP_",
];

/// `class Bits`: one value-to-name map per prefix (attribute name = prefix
/// without `_`, lowercase) and the `_MAX` values.
#[derive(Default)]
struct Bits {
    max_codes: HashMap<String, i64>,
    /// Every constant of the headers, for the `.value = NAME` of the lookup tables.
    constants: HashMap<String, i64>,
    maps: HashMap<String, BTreeMap<i64, String>>,
}

impl Bits {
    fn get(&self, attr: &str) -> Option<&BTreeMap<i64, String>> {
        self.maps.get(attr)
    }
}

/// Python's `int(x, 0)` for the tokens found in the kernel headers.
fn python_int(token: &str) -> Option<i64> {
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        return i64::from_str_radix(hex, 16).ok();
    }
    if !token.bytes().all(|b| b.is_ascii_digit()) || token.is_empty() {
        return None;
    }
    // A decimal literal with a leading zero is invalid unless it is all zeros.
    if token.len() > 1 && token.starts_with('0') && token.bytes().any(|b| b != b'0') {
        return None;
    }
    token.parse().ok()
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `parse_define`.
fn parse_define(bits: &mut Bits, line: &str) {
    // re.match(r"^#define\s+(\w+)\s+(\w+)", line)
    let Some(rest) = line.strip_prefix("#define") else {
        return;
    };
    let rest_trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if rest_trimmed.len() == rest.len() {
        return;
    }
    let name_len = rest_trimmed.bytes().take_while(|&b| is_word(b)).count();
    if name_len == 0 {
        return;
    }
    let name = &rest_trimmed[..name_len];
    let after = &rest_trimmed[name_len..];
    let value_part = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if value_part.len() == after.len() {
        return;
    }
    let value_len = value_part.bytes().take_while(|&b| is_word(b)).count();
    if value_len == 0 {
        return;
    }
    let Some(value) = python_int(&value_part[..value_len]) else {
        return;
    };

    for prefix in PREFIXES {
        if !name.starts_with(prefix) || IGNORE_PREFIXES.iter().any(|p| name.starts_with(p)) {
            continue;
        }

        if name.ends_with("_MAX") {
            bits.max_codes.insert(name.to_owned(), value);
        }

        if DUPLICATES.contains(&name) {
            return;
        }

        let attrname = prefix[..prefix.len() - 1].to_lowercase();
        bits.maps
            .entry(attrname)
            .or_default()
            .insert(value, name.to_owned());
    }
}

/// `parse`.
fn parse(texts: &[String]) -> Bits {
    let mut bits = Bits::default();
    for text in texts {
        for line in text.lines() {
            if !line.starts_with("#define") {
                continue;
            }
            parse_define(&mut bits, line);
        }
    }
    bits
}

/// `print_bits`: the value-to-name map of one prefix (`key` includes `btn`).
fn print_bits(out: &mut String, bits: &Bits, prefix: &str) {
    let Some(map) = bits.get(prefix) else { return };
    let mut entries: BTreeMap<i64, String> = map.clone();
    if prefix == "key"
        && let Some(btn) = bits.get("btn")
    {
        for (v, n) in btn {
            entries.insert(*v, n.clone());
        }
    }
    let _ = writeln!(
        out,
        "\npub(crate) static {}_MAP: &[(u16, &str)] = &[",
        prefix.to_uppercase()
    );
    for (v, n) in &entries {
        let _ = writeln!(out, "    ({v:#x}, \"{n}\"),");
    }
    let _ = writeln!(out, "];");
}

/// `print_map`: `event_type_map` and `ev_max`.
fn print_map(out: &mut String, bits: &Bits) {
    let _ = writeln!(
        out,
        "\n/// `event_type_map`: the code-name map of each event type that has one."
    );
    let _ = writeln!(
        out,
        "pub(crate) fn event_type_map(type_: u16) -> Option<&'static [(u16, &'static str)]> {{"
    );
    let _ = writeln!(out, "    Some(match type_ {{");
    for prefix in PREFIXES {
        if ["BTN_", "EV_", "INPUT_PROP_", "MT_TOOL_"].contains(prefix) {
            continue;
        }
        let p = &prefix[..prefix.len() - 1];
        let _ = writeln!(out, "        EV_{p} => {p}_MAP,");
    }
    let _ = writeln!(out, "        _ => return None,\n    }})\n}}");

    let ev = bits.get("ev").cloned().unwrap_or_default();
    let ev_max = bits.max_codes.get("EV_MAX").copied().unwrap_or(0);
    let _ = writeln!(
        out,
        "\n/// `ev_max`: the maximum code of each event type, -1 for types without codes."
    );
    let _ = writeln!(
        out,
        "pub(crate) static EV_MAX_TABLE: [i32; EV_MAX as usize + 1] = ["
    );
    for val in 0..=ev_max {
        if let Some(name) = ev.get(&val) {
            let prefix = &name[3..];
            if PREFIXES.contains(&format!("{prefix}_").as_str()) {
                let _ = writeln!(out, "    {prefix}_MAX as i32,");
                continue;
            }
        }
        let _ = writeln!(out, "    -1,");
    }
    let _ = writeln!(out, "];");
}

/// `print_lookup`: the name-sorted lookup entries of one prefix.
fn print_lookup(out: &mut String, bits: &Bits, prefix: &str) {
    let Some(map) = bits.get(prefix) else { return };

    let mut names: Vec<(i64, String)> = map.iter().map(|(v, n)| (*v, n.clone())).collect();
    if prefix == "btn" {
        names.extend(BTN_ADDITIONAL.iter().map(|(v, n)| (*v, (*n).to_owned())));
    }

    // We need to manually add the _MAX codes because some are duplicates
    let maxname = format!("{}_MAX", prefix.to_uppercase());
    if DUPLICATES.contains(&maxname.as_str()) {
        names.push((bits.max_codes[&maxname], maxname));
    }

    names.sort_by(|a, b| a.1.cmp(&b.1));
    // The C table stores the constant itself (`.value = NAME`), which also
    // resolves aliases such as BTN_A.
    let resolve = |name: &str, v: i64| -> i64 { bits.constants.get(name).copied().unwrap_or(v) };
    for (v, n) in &names {
        let _ = writeln!(out, "    (\"{n}\", {:#x}),", resolve(n, *v));
    }
}

/// `print_lookup_table`.
fn print_lookup_table(out: &mut String, bits: &Bits) {
    let _ = writeln!(out, "\n/// `tool_type_names`, sorted by name.");
    let _ = writeln!(
        out,
        "pub(crate) static TOOL_TYPE_NAMES: &[(&str, u32)] = &["
    );
    print_lookup(out, bits, "mt_tool");
    let _ = writeln!(out, "];");

    let _ = writeln!(out, "\n/// `ev_names`, sorted by name.");
    let _ = writeln!(out, "pub(crate) static EV_NAMES: &[(&str, u32)] = &[");
    print_lookup(out, bits, "ev");
    let _ = writeln!(out, "];");

    let _ = writeln!(out, "\n/// `code_names`, sorted by name.");
    let _ = writeln!(out, "pub(crate) static CODE_NAMES: &[(&str, u32)] = &[");
    let mut sorted: Vec<&str> = CODE_PREFIXES.to_vec();
    sorted.sort();
    for prefix in sorted {
        print_lookup(out, bits, &prefix[..prefix.len() - 1].to_lowercase());
    }
    let _ = writeln!(out, "];");

    let _ = writeln!(out, "\n/// `prop_names`, sorted by name.");
    let _ = writeln!(out, "pub(crate) static PROP_NAMES: &[(&str, u32)] = &[");
    print_lookup(out, bits, "input_prop");
    let _ = writeln!(out, "];");
}

/// `print_mapping_table`.
fn print_mapping_table(out: &mut String, bits: &Bits) {
    let _ = writeln!(
        out,
        "\n// The tables of libevdev's generated event-names.h."
    );
    for prefix in PREFIXES {
        if *prefix == "BTN_" {
            continue;
        }
        print_bits(out, bits, &prefix[..prefix.len() - 1].to_lowercase());
    }

    print_map(out, bits);
    print_lookup_table(out, bits);
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        std::process::exit(1);
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: generate_event_codes <input-event-codes.h> <input.h> <linux version>");
        std::process::exit(2);
    }
    let codes_h = read(&args[1]);
    let input_h = read(&args[2]);

    let mut defines = Vec::new();
    let mut known = HashMap::new();
    for text in [&codes_h, &input_h] {
        parse_constants(text, &mut defines, &mut known);
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by crates/evdev/examples/generate_event_codes.rs from the Linux {}\n\
         // uapi headers include/uapi/linux/input-event-codes.h and include/uapi/linux/input.h\n\
         // (constants and names only, used as any userspace program uses these headers);\n\
         // the name tables follow libevdev 1.13.7's make-event-names.py (MIT).\n\
         // Do not edit; regenerate instead.\n",
        args[3]
    );
    let _ = writeln!(out, "#![allow(missing_docs)]\n");

    // Constants.
    for d in &defines {
        if d.name == "EV_VERSION" || d.name.starts_with("MT_TOOL_") {
            let _ = writeln!(out, "pub const {}: i32 = {:#x};", d.name, d.value);
        } else {
            let _ = writeln!(out, "pub const {}: u16 = {:#x};", d.name, d.value);
        }
    }

    // libevdev passes input.h first, then input-event-codes.h.
    let mut bits = parse(&[input_h, codes_h]);
    bits.constants = known;
    print_mapping_table(&mut out, &bits);

    print!("{out}");
}
