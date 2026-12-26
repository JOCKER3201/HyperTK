// Ported from libinput 1.31.3 (MIT):
//   src/util-strings.h
//   src/util-strings.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `char **` string vectors are `Vec<String>`; `strv_free`, `strv_len`, `strv_append_*` and `strv_from_argv` are Vec operations.
// PORT: `safe_strdup`, `xasprintf`, `strdup_printf` are `String`/`format!`; `streq`/`strneq` are `==` on `&str`.
// PORT: the `safe_ato*` helpers reimplement `strtol`/`strtoul`/`strtod` semantics on `&str` (leading whitespace, sign, base prefixes); locale never applies.

/// `strspn`-style helper: the next word of `state` delimited by any char in `separators`.
fn next_word<'a>(state: &mut &'a str, separators: &str) -> Option<&'a str> {
    if state.is_empty() {
        return None;
    }
    let next = state.trim_start_matches(|c| separators.contains(c));
    if next.is_empty() {
        *state = next;
        return None;
    }
    let l = next.find(|c| separators.contains(c)).unwrap_or(next.len());
    *state = &next[l..];
    Some(&next[..l])
}

/// Parses the integer prefix of `s` like `strtol`, returning the value (saturated
/// to i128 range) and the number of bytes consumed (0 if nothing was parsed).
fn strtol_prefix(s: &str, base: u32) -> (Option<i128>, usize) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    if base == 16 && i + 1 < bytes.len() && bytes[i] == b'0' && (bytes[i + 1] | 0x20) == b'x' {
        let start = i + 2;
        if start < bytes.len() && bytes[start].is_ascii_hexdigit() {
            i = start;
        }
    }
    let start = i;
    let mut v: i128 = 0;
    let mut overflow = false;
    while i < bytes.len() {
        let Some(d) = (bytes[i] as char).to_digit(base) else {
            break;
        };
        v = match v
            .checked_mul(base as i128)
            .and_then(|v| v.checked_add(d as i128))
        {
            Some(n) => n,
            None => {
                overflow = true;
                v
            }
        };
        i += 1;
    }
    if i == start {
        return (None, 0);
    }
    if overflow {
        return (None, i);
    }
    (Some(if neg { -v } else { v }), i)
}

fn full_parse(str_: &str, base: u32) -> Option<i128> {
    assert!(base == 10 || base == 16 || base == 8);
    let (v, consumed) = strtol_prefix(str_, base);
    if consumed == 0 {
        return None;
    }
    if !str_.is_empty() && consumed != str_.len() {
        return None;
    }
    v
}

pub fn safe_atoi_base(str_: &str, base: u32) -> Option<i32> {
    let v = full_parse(str_, base)?;
    if v > i64::MAX as i128 || v < i64::MIN as i128 {
        return None; // strtol's ERANGE
    }
    if v > i32::MAX as i128 || v < i32::MIN as i128 {
        return None;
    }
    Some(v as i32)
}

pub fn safe_atoi(str_: &str) -> Option<i32> {
    safe_atoi_base(str_, 10)
}

pub fn safe_atou_base(str_: &str, base: u32) -> Option<u32> {
    let v = full_parse(str_, base)?;
    if v > u64::MAX as i128 || v < -(u64::MAX as i128) {
        return None; // strtoul's ERANGE
    }
    // strtoul negates in unsigned arithmetic; a negative result as long is rejected.
    let ul = if v < 0 { (v as i64) as u64 } else { v as u64 };
    if (ul as i64) < 0 {
        return None;
    }
    Some(ul as u32)
}

pub fn safe_atou(str_: &str) -> Option<u32> {
    safe_atou_base(str_, 10)
}

pub fn safe_atou64_base(str_: &str, base: u32) -> Option<u64> {
    let v = full_parse(str_, base)?;
    if v > u64::MAX as i128 || v < -(u64::MAX as i128) {
        return None;
    }
    let ull = if v < 0 { (v as i64) as u64 } else { v as u64 };
    if (ull as i64) < 0 {
        return None;
    }
    Some(ull)
}

pub fn safe_atou64(str_: &str) -> Option<u64> {
    safe_atou64_base(str_, 10)
}

pub fn safe_atod(str_: &str) -> Option<f64> {
    // We don't have a use-case where we want to accept hex for a double
    // or any of the other values strtod can parse
    if !str_
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    // strtod: longest valid prefix of [sign][digits][.digits]
    let b = str_.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut ndigits = i - ds;
    if i < b.len() && b[i] == b'.' {
        let fs = i + 1;
        let mut j = fs;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        ndigits += j - fs;
        if ndigits > 0 {
            i = j;
        }
    }
    if ndigits == 0 {
        return None;
    }
    if !str_.is_empty() && i != str_.len() {
        return None;
    }
    let v: f64 = str_[..i].parse().ok()?;
    if v.is_infinite() {
        return None; // ERANGE
    }
    if v != 0.0 && !v.is_normal() {
        return None;
    }
    Some(v)
}

/// Returns the tokens in the input string, `None` if there are none.
pub fn strv_from_string(in_: &str, separators: &str) -> Option<Vec<String>> {
    let mut s = in_;
    let mut strv = Vec::new();
    while let Some(word) = next_word(&mut s, separators) {
        strv.push(word.to_owned());
    }
    if strv.is_empty() { None } else { Some(strv) }
}

pub fn strv_join(strv: &[String], joiner: &str) -> Option<String> {
    strv_join_raw(Some(strv), Some(joiner))
}

/// `strv_join` with the NULL arguments of the C function: `None` for a NULL `strv` or a NULL `joiner`.
// PORT: the NULL-taking entry point of `strv_join`, as the `*_raw` entry points take out-of-range enums; the
// PORT: plain function above is the one the Rust callers use.
pub fn strv_join_raw(strv: Option<&[String]>, joiner: Option<&str>) -> Option<String> {
    let (strv, joiner) = (strv?, joiner?);
    if strv.is_empty() {
        return None;
    }
    Some(strv.join(joiner))
}

pub fn strv_find(strv: &[String], needle: &str) -> Option<usize> {
    strv_find_raw(Some(strv), Some(needle))
}

/// `strv_find` with the NULL arguments of the C function: a NULL `strv` finds nothing and a NULL `needle` is
/// never equal to a string (`streq()`), so both give `None`.
// PORT: the NULL-taking entry point of `strv_find`; the index out-parameter is the returned `Option`.
pub fn strv_find_raw(strv: Option<&[String]>, needle: Option<&str>) -> Option<usize> {
    let strv = strv?;
    strv.iter().position(|s| Some(s.as_str()) == needle)
}

pub fn strv_find_substring(strv: &[String], needle: &str) -> Option<usize> {
    strv_find_substring_raw(Some(strv), Some(needle))
}

/// `strv_find_substring` with the NULL arguments of the C function: `None` for a NULL `strv` or a NULL `needle`.
// PORT: the NULL-taking entry point of `strv_find_substring`; the index out-parameter is the returned `Option`.
pub fn strv_find_substring_raw(strv: Option<&[String]>, needle: Option<&str>) -> Option<usize> {
    let (strv, needle) = (strv?, needle?);
    strv.iter().position(|s| s.contains(needle))
}

pub fn double_array_from_string(in_: &str, separator: &str) -> Option<Vec<f64>> {
    let strv = strv_from_string(in_, separator)?;
    strv.iter().map(|s| safe_atod(s)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyValueDouble {
    pub key: f64,
    pub value: f64,
}

pub fn kv_double_from_string(
    string: &str,
    pair_separator: &str,
    kv_separator: &str,
) -> Option<Vec<KeyValueDouble>> {
    kv_double_from_string_raw(string, Some(pair_separator), Some(kv_separator))
}

/// `kv_double_from_string` with the NULL arguments of the C function: a NULL or empty separator fails (`-1`).
// PORT: the NULL-taking entry point of `kv_double_from_string`; the result array and its length are the returned `Option<Vec>`.
pub fn kv_double_from_string_raw(
    string: &str,
    pair_separator: Option<&str>,
    kv_separator: Option<&str>,
) -> Option<Vec<KeyValueDouble>> {
    let (Some(pair_separator), Some(kv_separator)) = (pair_separator, kv_separator) else {
        return None;
    };
    if pair_separator.is_empty() || kv_separator.is_empty() {
        return None;
    }
    let pairs = strv_from_string(string, pair_separator)?;
    let mut result = Vec::with_capacity(pairs.len());
    for pair in &pairs {
        let kv = strv_from_string(pair, kv_separator)?;
        if kv.len() != 2 {
            return None;
        }
        let k = safe_atod(&kv[0])?;
        let v = safe_atod(&kv[1])?;
        result.push(KeyValueDouble { key: k, value: v });
    }
    Some(result)
}

/// Strips any of the characters in `what` from the beginning and end of `input`.
pub fn strstrip(input: &str, what: &str) -> String {
    input.trim_matches(|c| what.contains(c)).to_owned()
}

/// True if `str_` ends in `suffix`; an empty suffix never matches.
pub fn strendswith(str_: &str, suffix: &str) -> bool {
    !str_.is_empty() && !suffix.is_empty() && str_.ends_with(suffix)
}

/// True if `str_` starts with `prefix`; an empty prefix never matches.
pub fn strstartswith(str_: &str, prefix: &str) -> bool {
    !prefix.is_empty() && str_.starts_with(prefix)
}

/// The basename within `filename`, `None` for the empty string or a directory.
pub fn safe_basename(filename: &str) -> Option<&str> {
    if filename.is_empty() {
        return None;
    }
    match filename.rfind('/') {
        None => Some(filename),
        Some(i) if i + 1 == filename.len() => None,
        Some(i) => Some(&filename[i + 1..]),
    }
}

/// The basename without the last suffix.
pub fn trunkname(filename: &str) -> String {
    match safe_basename(filename) {
        None => String::new(),
        Some(base) => match base.rfind('.') {
            None => base.to_owned(),
            Some(i) => base[..i].to_owned(),
        },
    }
}

/// A copy of `str_` (at most 512 bytes) with `%` doubled and control characters replaced by `?`.
pub fn str_sanitize(str_: &str) -> String {
    let bytes = &str_.as_bytes()[..str_.len().min(512)];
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

/// `sscanf(s, "%d")`-style prefix parse: the value and the bytes consumed.
pub(crate) fn scan_int(s: &str) -> Option<(i32, usize)> {
    match strtol_prefix(s, 10) {
        (Some(v), n) if n > 0 => Some((v.clamp(i32::MIN as i128, i32::MAX as i128) as i32, n)),
        _ => None,
    }
}
