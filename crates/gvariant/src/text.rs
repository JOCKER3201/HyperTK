// HyperTK, no upstream counterpart.
//
// The GVariant text form as `g_variant_print` writes it and
// `g_variant_parse` reads it, written from GLib's documentation of the
// format ("GVariant Text Format") and the output of GLib's tools.

use std::ops::Range;

use crate::types::{self, MAX_DEPTH};
use crate::{Error, Variant, VariantType};

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

pub(crate) fn print(v: &Variant, annotate: bool, out: &mut String) {
    match v {
        Variant::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Variant::Byte(x) => {
            if annotate {
                out.push_str("byte ");
            }
            out.push_str(&format!("0x{x:02x}"));
        }
        Variant::Int16(x) => annotated(out, annotate, "int16 ", x),
        Variant::Uint16(x) => annotated(out, annotate, "uint16 ", x),
        Variant::Int32(x) => annotated(out, false, "", x),
        Variant::Uint32(x) => annotated(out, annotate, "uint32 ", x),
        Variant::Int64(x) => annotated(out, annotate, "int64 ", x),
        Variant::Uint64(x) => annotated(out, annotate, "uint64 ", x),
        Variant::Handle(x) => annotated(out, annotate, "handle ", x),
        Variant::Double(x) => {
            let s = format_double(*x);
            let has_marker = s.bytes().any(|c| matches!(c, b'.' | b'e' | b'n' | b'N'));
            out.push_str(&s);
            if !has_marker {
                out.push_str(".0");
            }
        }
        Variant::String(s) => quote(s, out),
        Variant::ObjectPath(s) => {
            if annotate {
                out.push_str("objectpath ");
            }
            quote(s, out);
        }
        Variant::Signature(s) => {
            if annotate {
                out.push_str("signature ");
            }
            quote(s, out);
        }
        Variant::Variant(inner) => {
            out.push('<');
            print(inner, true, out);
            out.push('>');
        }
        Variant::Maybe(ty, inner) => {
            if annotate {
                out.push_str(&format!("@m{} ", ty.as_str()));
            }
            match inner {
                None => out.push_str("nothing"),
                Some(inner) => {
                    // "just" is needed only where the content itself ends
                    // in a nothing ("just nothing" against "nothing").
                    let mut child = String::new();
                    print(inner, false, &mut child);
                    if child.ends_with("nothing") {
                        out.push_str("just ");
                    }
                    out.push_str(&child);
                }
            }
        }
        Variant::Array(ty, elems) => print_array(ty, elems, annotate, out),
        Variant::Tuple(items) => {
            out.push('(');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                print(item, annotate, out);
            }
            if items.len() == 1 {
                out.push(',');
            }
            out.push(')');
        }
        Variant::DictEntry(k, v) => {
            out.push('{');
            print(k, annotate, out);
            out.push_str(", ");
            print(v, annotate, out);
            out.push('}');
        }
    }
}

fn annotated(out: &mut String, annotate: bool, keyword: &str, value: impl std::fmt::Display) {
    if annotate {
        out.push_str(keyword);
    }
    out.push_str(&value.to_string());
}

fn print_array(ty: &VariantType, elems: &[Variant], mut annotate: bool, out: &mut String) {
    if elems.is_empty() {
        if annotate {
            out.push_str(&format!("@a{} ", ty.as_str()));
        }
        out.push_str(if ty.as_str().starts_with('{') {
            "{}"
        } else {
            "[]"
        });
        return;
    }
    if ty.as_str() == "y" {
        let bytes: Option<Vec<u8>> = elems
            .iter()
            .map(|e| match e {
                Variant::Byte(b) => Some(*b),
                _ => None,
            })
            .collect();
        if let Some(bytes) = bytes
            && let Some((0, body)) = bytes.split_last()
            && !body.contains(&0)
        {
            print_bytestring(body, out);
            return;
        }
    }
    let is_dict =
        ty.as_str().starts_with('{') && elems.iter().all(|e| matches!(e, Variant::DictEntry(..)));
    if is_dict {
        out.push('{');
        for (i, e) in elems.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            if let Variant::DictEntry(k, v) = e {
                print(k, annotate, out);
                out.push_str(": ");
                print(v, annotate, out);
            }
            annotate = false;
        }
        out.push('}');
    } else {
        out.push('[');
        for (i, e) in elems.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            print(e, annotate, out);
            annotate = false;
        }
        out.push(']');
    }
}

/// `b'...'` as GLib prints bytestrings (`g_strescape` escapes).
fn print_bytestring(body: &[u8], out: &mut String) {
    let quote = if body.contains(&b'\'') { '"' } else { '\'' };
    out.push('b');
    out.push(quote);
    for &b in body {
        match b {
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b if !(0x20..0x7f).contains(&b) => out.push_str(&format!("\\{b:03o}")),
            b => out.push(char::from(b)),
        }
    }
    out.push(quote);
}

/// Unicode format characters (category Cf), which GLib does not print
/// literally.
fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00ad | 0x0600..=0x0605 | 0x061c | 0x06dd | 0x070f | 0x0890..=0x0891 | 0x08e2
        | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f
        | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f
        | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f)
}

/// A string literal: single quotes unless the string contains one.
fn quote(s: &str, out: &mut String) {
    let q = if s.contains('\'') { '"' } else { '\'' };
    out.push(q);
    for c in s.chars() {
        if c == q || c == '\\' {
            out.push('\\');
        }
        if !c.is_control() && !is_format_char(c) {
            out.push(c);
            continue;
        }
        out.push('\\');
        match c {
            '\u{7}' => out.push('a'),
            '\u{8}' => out.push('b'),
            '\u{c}' => out.push('f'),
            '\n' => out.push('n'),
            '\r' => out.push('r'),
            '\t' => out.push('t'),
            '\u{b}' => out.push('v'),
            c if (c as u32) < 0x10000 => out.push_str(&format!("u{:04x}", c as u32)),
            c => out.push_str(&format!("U{:08x}", c as u32)),
        }
    }
    out.push(q);
}

/// C's `%.17g`, which `g_ascii_dtostr` uses.
pub(crate) fn format_double(d: f64) -> String {
    if d.is_nan() {
        return if d.is_sign_negative() { "-nan" } else { "nan" }.to_owned();
    }
    if d.is_infinite() {
        return if d < 0.0 { "-inf" } else { "inf" }.to_owned();
    }
    const P: i32 = 17;
    let sci = format!("{:.*e}", (P - 1) as usize, d);
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..P).contains(&exp) {
        let mantissa = strip_zeros(mantissa);
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exp.abs())
    } else {
        let fixed = format!("{:.*}", (P - 1 - exp) as usize, d);
        strip_zeros(&fixed).to_owned()
    }
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

enum Kind {
    /// A number literal; `float` when it has a point, an exponent or is
    /// `inf`/`nan`.
    Number {
        text: String,
        float: bool,
    },
    Str(String),
    Bytes(Vec<u8>),
    Bool(bool),
    Nothing,
    Just(Box<Ast>),
    Array(Vec<Ast>),
    Dict(Vec<(Ast, Ast)>),
    Entry(Box<Ast>, Box<Ast>),
    Tuple(Vec<Ast>),
    Variant(Box<Ast>),
    Typed(VariantType, Box<Ast>),
}

struct Ast {
    kind: Kind,
    span: Range<usize>,
}

fn err(message: impl Into<String>, position: Range<usize>) -> Error {
    Error {
        message: message.into(),
        position,
    }
}

const KEYWORDS: &[(&str, &str)] = &[
    ("boolean", "b"),
    ("byte", "y"),
    ("int16", "n"),
    ("uint16", "q"),
    ("int32", "i"),
    ("uint32", "u"),
    ("handle", "h"),
    ("int64", "x"),
    ("uint64", "t"),
    ("double", "d"),
    ("string", "s"),
    ("objectpath", "o"),
    ("signature", "g"),
];

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        let rest = &self.src[self.pos..];
        self.pos += rest.len() - rest.trim_start().len();
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.as_bytes().get(self.pos).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), Error> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(err(
                format!("expected '{}'", char::from(c)),
                self.pos..self.pos + 1,
            ))
        }
    }

    fn value(&mut self) -> Result<Ast, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(err("nesting too deep", self.pos..self.pos + 1));
        }
        let r = self.value_inner();
        self.depth -= 1;
        r
    }

    fn value_inner(&mut self) -> Result<Ast, Error> {
        let start = {
            self.skip_ws();
            self.pos
        };
        let c = match self.peek() {
            Some(c) => c,
            None => return Err(err("expected a value", start..start)),
        };
        let kind = match c {
            b'(' => {
                self.pos += 1;
                let mut items = Vec::new();
                if !self.eat(b')') {
                    loop {
                        items.push(self.value()?);
                        if self.eat(b')') {
                            break;
                        }
                        self.expect(b',')?;
                        if self.eat(b')') {
                            break;
                        }
                    }
                }
                Kind::Tuple(items)
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if !self.eat(b']') {
                    loop {
                        items.push(self.value()?);
                        if self.eat(b']') {
                            break;
                        }
                        self.expect(b',')?;
                    }
                }
                Kind::Array(items)
            }
            b'{' => {
                self.pos += 1;
                if self.eat(b'}') {
                    Kind::Dict(Vec::new())
                } else {
                    let key = self.value()?;
                    if self.eat(b',') {
                        let value = self.value()?;
                        self.expect(b'}')?;
                        Kind::Entry(Box::new(key), Box::new(value))
                    } else {
                        self.expect(b':')?;
                        let value = self.value()?;
                        let mut entries = vec![(key, value)];
                        while !self.eat(b'}') {
                            self.expect(b',')?;
                            let k = self.value()?;
                            self.expect(b':')?;
                            let v = self.value()?;
                            entries.push((k, v));
                        }
                        Kind::Dict(entries)
                    }
                }
            }
            b'<' => {
                self.pos += 1;
                let inner = self.value()?;
                self.expect(b'>')?;
                Kind::Variant(Box::new(inner))
            }
            b'@' => {
                self.pos += 1;
                let tstart = self.pos;
                let end = types::scan(self.src.as_bytes(), tstart, 0)
                    .map_err(|p| err("invalid type annotation", tstart..p.max(tstart + 1)))?;
                let ty = VariantType(self.src[tstart..end].to_owned());
                self.pos = end;
                let inner = self.value()?;
                Kind::Typed(ty, Box::new(inner))
            }
            b'\'' | b'"' => Kind::Str(self.string()?),
            b'b' if matches!(self.src.as_bytes().get(self.pos + 1), Some(b'\'' | b'"')) => {
                self.pos += 1;
                Kind::Bytes(self.bytestring()?)
            }
            b'0'..=b'9' | b'-' | b'+' | b'.' => {
                let text = self.take_while(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c));
                number_kind(text)
            }
            c if c.is_ascii_alphabetic() => {
                let word = self.take_while(|c| c.is_ascii_alphanumeric() || c == b'_');
                match word.as_str() {
                    "true" => Kind::Bool(true),
                    "false" => Kind::Bool(false),
                    "nothing" => Kind::Nothing,
                    "just" => Kind::Just(Box::new(self.value()?)),
                    "inf" | "nan" => Kind::Number {
                        text: word,
                        float: true,
                    },
                    w => match KEYWORDS.iter().find(|(k, _)| *k == w) {
                        Some((_, t)) => {
                            Kind::Typed(VariantType((*t).to_owned()), Box::new(self.value()?))
                        }
                        None => return Err(err(format!("unknown keyword '{w}'"), start..self.pos)),
                    },
                }
            }
            _ => return Err(err("expected a value", start..start + 1)),
        };
        Ok(Ast {
            kind,
            span: start..self.pos,
        })
    }

    fn take_while(&mut self, f: impl Fn(u8) -> bool) -> String {
        let start = self.pos;
        let b = self.src.as_bytes();
        while self.pos < b.len() && f(b[self.pos]) {
            self.pos += 1;
        }
        self.src[start..self.pos].to_owned()
    }

    fn string(&mut self) -> Result<String, Error> {
        let start = self.pos;
        let quote = self.src.as_bytes()[self.pos];
        self.pos += 1;
        let mut out = String::new();
        let mut chars = self.src[self.pos..].char_indices();
        loop {
            let Some((i, c)) = chars.next() else {
                return Err(err("unterminated string", start..self.src.len()));
            };
            if c as u32 == u32::from(quote) {
                self.pos += i + 1;
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some((j, e)) = chars.next() else {
                return Err(err("unterminated string", start..self.src.len()));
            };
            match e {
                'a' => out.push('\u{7}'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'v' => out.push('\u{b}'),
                'u' | 'U' => {
                    let n = if e == 'u' { 4 } else { 8 };
                    let at = self.pos + j + 1;
                    let hex = self.src.get(at..at + n).unwrap_or("");
                    let code = (hex.len() == n && hex.bytes().all(|c| c.is_ascii_hexdigit()))
                        .then(|| u32::from_str_radix(hex, 16).ok())
                        .flatten()
                        .and_then(char::from_u32);
                    match code {
                        Some(ch) => out.push(ch),
                        None => {
                            return Err(err(
                                "invalid unicode escape",
                                self.pos + j - 1..(at + n).min(self.src.len()),
                            ));
                        }
                    }
                    for _ in 0..n {
                        chars.next();
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn bytestring(&mut self) -> Result<Vec<u8>, Error> {
        let start = self.pos - 1;
        let b = self.src.as_bytes();
        let quote = b[self.pos];
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            let Some(&c) = b.get(self.pos) else {
                return Err(err("unterminated bytestring", start..b.len()));
            };
            self.pos += 1;
            if c == quote {
                out.push(0);
                return Ok(out);
            }
            if c != b'\\' {
                out.push(c);
                continue;
            }
            let Some(&e) = b.get(self.pos) else {
                return Err(err("unterminated bytestring", start..b.len()));
            };
            self.pos += 1;
            match e {
                b'a' => out.push(0x07),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0c),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'v' => out.push(0x0b),
                b'0'..=b'7' => {
                    let mut v = u32::from(e - b'0');
                    for _ in 0..2 {
                        match b.get(self.pos) {
                            Some(&d @ b'0'..=b'7') => {
                                v = v * 8 + u32::from(d - b'0');
                                self.pos += 1;
                            }
                            _ => break,
                        }
                    }
                    out.push(v as u8);
                }
                other => out.push(other),
            }
        }
    }
}

fn number_kind(text: String) -> Kind {
    let body = text.trim_start_matches(['-', '+']);
    let hex = body.starts_with("0x") || body.starts_with("0X");
    let lower = body.to_ascii_lowercase();
    let float = !hex
        && (lower == "inf"
            || lower == "nan"
            || lower == "infinity"
            || body.contains('.')
            || body.contains(['e', 'E']));
    Kind::Number { text, float }
}

/// Parses an integer literal (decimal, `0x` hex or leading-zero octal).
fn parse_int(text: &str) -> Option<i128> {
    let (neg, body) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (radix, digits) = if let Some(h) = body.strip_prefix("0x").or(body.strip_prefix("0X")) {
        (16, h)
    } else if body.len() > 1 && body.starts_with('0') {
        (8, &body[1..])
    } else {
        (10, body)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let v = u128::from_str_radix(digits, radix).ok()?;
    let v = i128::try_from(v).ok()?;
    Some(if neg { -v } else { v })
}

// ---------------------------------------------------------------------------
// Type inference
// ---------------------------------------------------------------------------

/// What is known of a value's type while inferring it.
#[derive(Clone, Debug)]
enum Pat {
    Any,
    AnyBasic,
    AnyTuple,
    Number(bool),
    Str,
    Basic(u8),
    Variant,
    Maybe(Box<Pat>),
    Array(Box<Pat>),
    Tuple(Vec<Pat>),
    Entry(Box<Pat>, Box<Pat>),
}

fn pat_from_type(t: &str) -> Pat {
    let b = t.as_bytes();
    match b[0] {
        b'*' => Pat::Any,
        b'?' => Pat::AnyBasic,
        b'r' => Pat::AnyTuple,
        b'v' => Pat::Variant,
        b'm' => Pat::Maybe(Box::new(pat_from_type(&t[1..]))),
        b'a' => Pat::Array(Box::new(pat_from_type(&t[1..]))),
        b'(' => Pat::Tuple(types::items(t).into_iter().map(pat_from_type).collect()),
        b'{' => {
            let items = types::items(t);
            Pat::Entry(
                Box::new(pat_from_type(items[0])),
                Box::new(pat_from_type(items[1])),
            )
        }
        c => Pat::Basic(c),
    }
}

fn is_basicish(p: &Pat) -> bool {
    matches!(p, Pat::AnyBasic | Pat::Number(_) | Pat::Str | Pat::Basic(_))
}

fn merge(a: Pat, b: Pat) -> Option<Pat> {
    use Pat::*;
    Some(match (a, b) {
        (Any, x) | (x, Any) => x,
        (AnyBasic, x) | (x, AnyBasic) => {
            if !is_basicish(&x) {
                return None;
            }
            x
        }
        (AnyTuple, AnyTuple) => AnyTuple,
        (AnyTuple, Tuple(t)) | (Tuple(t), AnyTuple) => Tuple(t),
        (Number(a), Number(b)) => Number(a || b),
        (Number(_), Basic(c)) | (Basic(c), Number(_)) if b"ynqiuxthd".contains(&c) => Basic(c),
        (Str, Str) => Str,
        (Str, Basic(c)) | (Basic(c), Str) if b"sog".contains(&c) => Basic(c),
        (Basic(a), Basic(b)) if a == b => Basic(a),
        (Variant, Variant) => Variant,
        (Maybe(a), Maybe(b)) => Maybe(Box::new(merge(*a, *b)?)),
        (Maybe(a), x) | (x, Maybe(a)) => Maybe(Box::new(merge(*a, x)?)),
        (Array(a), Array(b)) => Array(Box::new(merge(*a, *b)?)),
        (Tuple(a), Tuple(b)) if a.len() == b.len() => Tuple(
            a.into_iter()
                .zip(b)
                .map(|(x, y)| merge(x, y))
                .collect::<Option<_>>()?,
        ),
        (Entry(ak, av), Entry(bk, bv)) => {
            Entry(Box::new(merge(*ak, *bk)?), Box::new(merge(*av, *bv)?))
        }
        _ => return None,
    })
}

fn definite(p: &Pat, out: &mut String) -> bool {
    match p {
        Pat::Any | Pat::AnyBasic | Pat::AnyTuple => return false,
        Pat::Number(false) => out.push('i'),
        Pat::Number(true) => out.push('d'),
        Pat::Str => out.push('s'),
        Pat::Basic(c) => out.push(char::from(*c)),
        Pat::Variant => out.push('v'),
        Pat::Maybe(e) => {
            out.push('m');
            return definite(e, out);
        }
        Pat::Array(e) => {
            out.push('a');
            return definite(e, out);
        }
        Pat::Tuple(items) => {
            out.push('(');
            for i in items {
                if !definite(i, out) {
                    return false;
                }
            }
            out.push(')');
        }
        Pat::Entry(k, v) => {
            out.push('{');
            if !definite(k, out) || !definite(v, out) {
                return false;
            }
            out.push('}');
        }
    }
    true
}

fn mismatch(span: &Range<usize>) -> Error {
    err("unable to find a common type", span.clone())
}

fn pattern(ast: &Ast) -> Result<Pat, Error> {
    Ok(match &ast.kind {
        Kind::Number { float, .. } => Pat::Number(*float),
        Kind::Str(_) => Pat::Str,
        Kind::Bytes(_) => Pat::Array(Box::new(Pat::Basic(b'y'))),
        Kind::Bool(_) => Pat::Basic(b'b'),
        Kind::Nothing => Pat::Maybe(Box::new(Pat::Any)),
        Kind::Just(x) => Pat::Maybe(Box::new(pattern(x)?)),
        Kind::Array(items) => {
            let mut p = Pat::Any;
            for i in items {
                p = merge(p, pattern(i)?).ok_or_else(|| mismatch(&i.span))?;
            }
            Pat::Array(Box::new(p))
        }
        Kind::Dict(entries) => {
            let (mut k, mut v) = (Pat::AnyBasic, Pat::Any);
            for (ka, va) in entries {
                k = merge(k, pattern(ka)?).ok_or_else(|| mismatch(&ka.span))?;
                v = merge(v, pattern(va)?).ok_or_else(|| mismatch(&va.span))?;
            }
            Pat::Array(Box::new(Pat::Entry(Box::new(k), Box::new(v))))
        }
        Kind::Entry(k, v) => Pat::Entry(
            Box::new(merge(Pat::AnyBasic, pattern(k)?).ok_or_else(|| mismatch(&k.span))?),
            Box::new(pattern(v)?),
        ),
        Kind::Tuple(items) => Pat::Tuple(items.iter().map(pattern).collect::<Result<_, _>>()?),
        Kind::Variant(_) => Pat::Variant,
        Kind::Typed(t, x) => {
            merge(pat_from_type(t.as_str()), pattern(x)?).ok_or_else(|| mismatch(&ast.span))?
        }
    })
}

fn infer(ast: &Ast, expected: Option<&VariantType>) -> Result<String, Error> {
    let mut p = pattern(ast)?;
    if let Some(t) = expected {
        p = merge(pat_from_type(t.as_str()), p).ok_or_else(|| {
            err(
                format!("value is not of the expected type '{t}'"),
                ast.span.clone(),
            )
        })?;
    }
    let mut out = String::new();
    if !definite(&p, &mut out) {
        return Err(err("unable to infer the type", ast.span.clone()));
    }
    Ok(out)
}

fn build(ast: &Ast, ty: &str) -> Result<Variant, Error> {
    let not_of_type = || {
        err(
            format!("can not parse as a value of type '{ty}'"),
            ast.span.clone(),
        )
    };
    let vt = |s: &str| VariantType(s.to_owned());
    match &ast.kind {
        Kind::Typed(_, x) => return build(x, ty),
        Kind::Nothing => {
            return match ty.strip_prefix('m') {
                Some(e) => Ok(Variant::Maybe(vt(e), None)),
                None => Err(not_of_type()),
            };
        }
        Kind::Just(x) => {
            return match ty.strip_prefix('m') {
                Some(e) => Ok(Variant::Maybe(vt(e), Some(Box::new(build(x, e)?)))),
                None => Err(not_of_type()),
            };
        }
        _ => {}
    }
    if let Some(e) = ty.strip_prefix('m') {
        return Ok(Variant::Maybe(vt(e), Some(Box::new(build(ast, e)?))));
    }
    Ok(match &ast.kind {
        Kind::Number { text, float } => {
            let out_of_range = || {
                err(
                    format!("number out of range for type '{ty}'"),
                    ast.span.clone(),
                )
            };
            if ty == "d" {
                let v = if *float {
                    text.parse::<f64>().map_err(|_| not_of_type())?
                } else {
                    parse_int(text).ok_or_else(not_of_type)? as f64
                };
                return Ok(Variant::Double(v));
            }
            if *float {
                return Err(not_of_type());
            }
            let v = parse_int(text).ok_or_else(|| err("invalid number", ast.span.clone()))?;
            macro_rules! int {
                ($variant:ident, $t:ty) => {
                    Variant::$variant(<$t>::try_from(v).map_err(|_| out_of_range())?)
                };
            }
            match ty {
                "y" => int!(Byte, u8),
                "n" => int!(Int16, i16),
                "q" => int!(Uint16, u16),
                "i" => int!(Int32, i32),
                "h" => int!(Handle, i32),
                "u" => int!(Uint32, u32),
                "x" => int!(Int64, i64),
                "t" => int!(Uint64, u64),
                _ => return Err(not_of_type()),
            }
        }
        Kind::Str(s) => match ty {
            "s" => Variant::String(s.clone()),
            "o" if types::is_object_path(s) => Variant::ObjectPath(s.clone()),
            "g" if types::is_signature(s) => Variant::Signature(s.clone()),
            "o" | "g" => {
                return Err(err(
                    format!("not a valid value of type '{ty}'"),
                    ast.span.clone(),
                ));
            }
            _ => return Err(not_of_type()),
        },
        Kind::Bytes(b) if ty == "ay" => {
            Variant::Array(vt("y"), b.iter().map(|&x| Variant::Byte(x)).collect())
        }
        Kind::Bool(b) if ty == "b" => Variant::Boolean(*b),
        Kind::Array(items) if ty.starts_with('a') => {
            let e = &ty[1..];
            Variant::Array(
                vt(e),
                items
                    .iter()
                    .map(|i| build(i, e))
                    .collect::<Result<_, _>>()?,
            )
        }
        Kind::Dict(entries) if ty.starts_with("a{") => {
            let e = &ty[1..];
            let kv = types::items(e);
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                out.push(Variant::DictEntry(
                    Box::new(build(k, kv[0])?),
                    Box::new(build(v, kv[1])?),
                ));
            }
            Variant::Array(vt(e), out)
        }
        Kind::Entry(k, v) if ty.starts_with('{') => {
            let kv = types::items(ty);
            Variant::DictEntry(Box::new(build(k, kv[0])?), Box::new(build(v, kv[1])?))
        }
        Kind::Tuple(items) if ty.starts_with('(') => {
            let its = types::items(ty);
            if its.len() != items.len() {
                return Err(not_of_type());
            }
            Variant::Tuple(
                items
                    .iter()
                    .zip(its)
                    .map(|(a, t)| build(a, t))
                    .collect::<Result<_, _>>()?,
            )
        }
        Kind::Variant(inner) if ty == "v" => {
            let t = infer(inner, None)?;
            Variant::Variant(Box::new(build(inner, &t)?))
        }
        _ => return Err(not_of_type()),
    })
}

pub(crate) fn parse(text: &str, ty: Option<&VariantType>) -> Result<Variant, Error> {
    let mut p = Parser {
        src: text,
        pos: 0,
        depth: 0,
    };
    let clamp = |mut e: Error| {
        e.position.end = e.position.end.min(text.len());
        e.position.start = e.position.start.min(e.position.end);
        e
    };
    let ast = p.value().map_err(clamp)?;
    p.skip_ws();
    if p.pos != text.len() {
        return Err(err("expected the end of the input", p.pos..text.len()));
    }
    let t = infer(&ast, ty)?;
    build(&ast, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_as_glibc_prints_them() {
        assert_eq!(format_double(0.1), "0.10000000000000001");
        assert_eq!(format_double(0.5), "0.5");
        assert_eq!(format_double(1.0), "1");
        assert_eq!(format_double(1e20), "1e+20");
        assert_eq!(format_double(1e16), "10000000000000000");
        assert_eq!(format_double(1e17), "1e+17");
        assert_eq!(format_double(0.0001), "0.0001");
        assert_eq!(format_double(0.00001), "1.0000000000000001e-05");
        assert_eq!(format_double(-2.5e-300), "-2.5e-300");
        assert_eq!(format_double(-0.0), "-0");
        assert_eq!(format_double(f64::INFINITY), "inf");
    }

    #[test]
    fn integers() {
        assert_eq!(parse_int("0x1F"), Some(31));
        assert_eq!(parse_int("-010"), Some(-8));
        assert_eq!(parse_int("0"), Some(0));
        assert_eq!(parse_int("12a"), None);
    }
}
