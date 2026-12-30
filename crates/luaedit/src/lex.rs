// HyperTK, no upstream counterpart.
//
// Lua 5.5 lexer with exact spans and trivia. Written from the Lua 5.5
// reference manual (section 3.1, lexical conventions): every byte of the
// source belongs to exactly one token, whitespace and comments included, so
// the token stream reproduces the text byte for byte.

use crate::ParseError;

/// What a token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokKind {
    /// Spaces, tabs, form feeds, vertical tabs and line breaks.
    Whitespace,
    /// A short (`-- ...`) or long (`--[==[ ... ]==]`) comment.
    Comment,
    /// A name; `global` is always lexed as a name (the parser decides).
    Name,
    /// One of the reserved words.
    Keyword,
    /// An integer numeral.
    Int,
    /// A float numeral.
    Float,
    /// A quoted string.
    ShortStr,
    /// A long-bracket string.
    LongStr,
    /// An operator or punctuation mark.
    Punct,
}

impl TokKind {
    /// Whitespace and comments.
    pub(crate) fn is_trivia(self) -> bool {
        matches!(self, TokKind::Whitespace | TokKind::Comment)
    }
}

/// One token: kind, byte span and the line it starts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: TokKind,
    pub start: usize,
    pub end: usize,
    pub line: u32,
}

/// The reserved words of Lua 5.5 (`global` is contextual, see the parser).
pub(crate) const KEYWORDS: [&str; 22] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

/// True for a reserved word.
pub(crate) fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

/// True when `s` is a Lua name that is not a reserved word.
pub(crate) fn is_identifier(s: &str) -> bool {
    let mut bytes = s.bytes();
    match bytes.next() {
        Some(b) if b.is_ascii_alphabetic() || b == b'_' => {}
        _ => return false,
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') && !is_keyword(s)
}

/// Line starts, counted the way Lua counts lines: `\n`, `\r`, `\r\n` and
/// `\n\r` are one line break each.
pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut starts = vec![0];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            c @ (b'\n' | b'\r') => {
                i += 1;
                if i < b.len() && (b[i] == b'\n' || b[i] == b'\r') && b[i] != c {
                    i += 1;
                }
                starts.push(i);
            }
            _ => i += 1,
        }
    }
    starts
}

/// The 1-based line of a byte offset over a line-start table.
pub(crate) fn line_at(starts: &[usize], offset: usize) -> u32 {
    let idx = match starts.binary_search(&offset) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    u32::try_from(idx + 1).unwrap_or(u32::MAX)
}

/// Length of the line break at `i` (0 when there is none).
pub(crate) fn newline_len(b: &[u8], i: usize) -> usize {
    match b.get(i) {
        Some(&c @ (b'\n' | b'\r')) => match b.get(i + 1) {
            Some(&d @ (b'\n' | b'\r')) if d != c => 2,
            _ => 1,
        },
        _ => 0,
    }
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Lexes a whole source. The text is valid UTF-8 (checked by the caller).
pub(crate) fn lex(text: &str, starts: &[usize]) -> Result<Vec<Token>, ParseError> {
    Lexer {
        b: text.as_bytes(),
        text,
        starts,
        i: 0,
        out: Vec::new(),
    }
    .run()
}

struct Lexer<'a> {
    b: &'a [u8],
    text: &'a str,
    starts: &'a [usize],
    i: usize,
    out: Vec<Token>,
}

impl Lexer<'_> {
    fn line(&self, offset: usize) -> u32 {
        line_at(self.starts, offset)
    }

    fn peek(&self, k: usize) -> u8 {
        self.b.get(self.i + k).copied().unwrap_or(0)
    }

    fn push(&mut self, kind: TokKind, start: usize) {
        let line = self.line(start);
        self.out.push(Token {
            kind,
            start,
            end: self.i,
            line,
        });
    }

    fn run(mut self) -> Result<Vec<Token>, ParseError> {
        while self.i < self.b.len() {
            let start = self.i;
            let c = self.b[self.i];
            match c {
                c if is_space(c) => {
                    while self.i < self.b.len() && is_space(self.b[self.i]) {
                        self.i += 1;
                    }
                    self.push(TokKind::Whitespace, start);
                }
                b'-' if self.peek(1) == b'-' => {
                    self.i += 2;
                    match self.long_bracket_level(self.i, true)? {
                        Some(level) => self.long_bracket_body(start, level)?,
                        None => {
                            while self.i < self.b.len() && !matches!(self.b[self.i], b'\n' | b'\r')
                            {
                                self.i += 1;
                            }
                        }
                    }
                    self.push(TokKind::Comment, start);
                }
                b'[' => match self.long_bracket_level(self.i, false)? {
                    Some(level) => {
                        self.long_bracket_body(start, level)?;
                        self.push(TokKind::LongStr, start);
                    }
                    None => {
                        self.i += 1;
                        self.push(TokKind::Punct, start);
                    }
                },
                b'"' | b'\'' => {
                    self.short_string(c)?;
                    self.push(TokKind::ShortStr, start);
                }
                b'.' if self.peek(1).is_ascii_digit() => {
                    let kind = self.numeral()?;
                    self.push(kind, start);
                }
                b'0'..=b'9' => {
                    let kind = self.numeral()?;
                    self.push(kind, start);
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    while self.i < self.b.len()
                        && (self.b[self.i].is_ascii_alphanumeric() || self.b[self.i] == b'_')
                    {
                        self.i += 1;
                    }
                    let kind = if is_keyword(&self.text[start..self.i]) {
                        TokKind::Keyword
                    } else {
                        TokKind::Name
                    };
                    self.push(kind, start);
                }
                _ => {
                    let len = self.punct_len()?;
                    self.i += len;
                    self.push(TokKind::Punct, start);
                }
            }
        }
        Ok(self.out)
    }

    /// The operator at the cursor: its length, or an unexpected byte.
    fn punct_len(&self) -> Result<usize, ParseError> {
        let (c, d, e) = (self.peek(0), self.peek(1), self.peek(2));
        let len = match c {
            b'.' if d == b'.' && e == b'.' => 3,
            b'.' if d == b'.' => 2,
            b'=' | b'~' if d == b'=' => 2,
            b'<' if d == b'=' || d == b'<' => 2,
            b'>' if d == b'=' || d == b'>' => 2,
            b'/' if d == b'/' => 2,
            b':' if d == b':' => 2,
            b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'#' | b'&' | b'~' | b'|' | b'<' | b'>'
            | b'=' | b'(' | b')' | b'{' | b'}' | b']' | b';' | b':' | b',' | b'.' => 1,
            _ => {
                return Err(ParseError::UnexpectedByte {
                    line: self.line(self.i),
                });
            }
        };
        Ok(len)
    }

    /// At `[`: `Some(level)` for a well-formed opening long bracket
    /// `[==[`, `None` for anything that is not one (a plain `[`, or a
    /// comment's `--[` without a long bracket). A `[=` without the second
    /// bracket is an error, as in Lua, except after `--` (a short comment).
    fn long_bracket_level(&self, at: usize, in_comment: bool) -> Result<Option<usize>, ParseError> {
        if self.b.get(at) != Some(&b'[') {
            return Ok(None);
        }
        let mut j = at + 1;
        while self.b.get(j) == Some(&b'=') {
            j += 1;
        }
        let level = j - at - 1;
        if self.b.get(j) == Some(&b'[') {
            return Ok(Some(level));
        }
        if level > 0 && !in_comment {
            return Err(ParseError::UnterminatedLongBracket {
                line: self.line(at),
            });
        }
        Ok(None)
    }

    /// Consumes a long bracket of `level` starting at the cursor (which is
    /// on its first `[`) up to and including the closing bracket.
    fn long_bracket_body(&mut self, token_start: usize, level: usize) -> Result<(), ParseError> {
        let mut j = self.i + level + 2;
        while j < self.b.len() {
            if self.b[j] == b']' {
                let mut k = j + 1;
                while k < self.b.len() && self.b[k] == b'=' {
                    k += 1;
                }
                if k - j - 1 == level && self.b.get(k) == Some(&b']') {
                    self.i = k + 1;
                    return Ok(());
                }
                j = k;
            } else {
                j += 1;
            }
        }
        Err(ParseError::UnterminatedLongBracket {
            line: self.line(token_start),
        })
    }

    /// Consumes a quoted string, validating every escape.
    fn short_string(&mut self, delim: u8) -> Result<(), ParseError> {
        let start = self.i;
        let unterminated = |l: &Self| ParseError::UnterminatedString {
            line: l.line(start),
        };
        self.i += 1;
        loop {
            let Some(&c) = self.b.get(self.i) else {
                return Err(unterminated(self));
            };
            match c {
                c if c == delim => {
                    self.i += 1;
                    return Ok(());
                }
                b'\n' | b'\r' => return Err(unterminated(self)),
                b'\\' => {
                    let esc_line = self.line(self.i);
                    let invalid = ParseError::InvalidEscape { line: esc_line };
                    self.i += 1;
                    let Some(&e) = self.b.get(self.i) else {
                        return Err(unterminated(self));
                    };
                    match e {
                        b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'\\' | b'"' | b'\'' => {
                            self.i += 1;
                        }
                        b'\n' | b'\r' => self.i += newline_len(self.b, self.i),
                        b'x' => {
                            let ok = self.peek(1).is_ascii_hexdigit()
                                && self.peek(2).is_ascii_hexdigit();
                            if !ok {
                                return Err(invalid);
                            }
                            self.i += 3;
                        }
                        b'z' => {
                            self.i += 1;
                            while self.i < self.b.len() && is_space(self.b[self.i]) {
                                self.i += 1;
                            }
                        }
                        b'u' => {
                            self.i += 1;
                            if self.peek(0) != b'{' || !self.peek(1).is_ascii_hexdigit() {
                                return Err(invalid);
                            }
                            self.i += 1;
                            let mut value: u64 = 0;
                            while self.peek(0).is_ascii_hexdigit() {
                                value = value * 16 + u64::from(hex_value(self.peek(0)));
                                if value > 0x7FFF_FFFF {
                                    return Err(invalid);
                                }
                                self.i += 1;
                            }
                            if self.peek(0) != b'}' {
                                return Err(invalid);
                            }
                            self.i += 1;
                        }
                        b'0'..=b'9' => {
                            let mut value = 0u32;
                            let mut n = 0;
                            while n < 3 && self.peek(0).is_ascii_digit() {
                                value = value * 10 + u32::from(self.peek(0) - b'0');
                                self.i += 1;
                                n += 1;
                            }
                            if value > 255 {
                                return Err(invalid);
                            }
                        }
                        _ => return Err(invalid),
                    }
                }
                _ => self.i += 1,
            }
        }
    }

    /// Consumes a numeral the way Lua's lexer delimits it, then checks
    /// its form.
    fn numeral(&mut self) -> Result<TokKind, ParseError> {
        let start = self.i;
        if self.b[self.i] == b'.' {
            self.i += 1;
        }
        let first = self.b[self.i];
        self.i += 1;
        let mut expo = *b"eE";
        if first == b'0' && matches!(self.peek(0), b'x' | b'X') && self.b[start] != b'.' {
            self.i += 1;
            expo = *b"pP";
        }
        loop {
            let c = self.peek(0);
            if expo.contains(&c) {
                self.i += 1;
                if matches!(self.peek(0), b'+' | b'-') {
                    self.i += 1;
                }
            } else if c.is_ascii_hexdigit() || c == b'.' {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.peek(0).is_ascii_alphabetic() || self.peek(0) == b'_' {
            self.i += 1;
        }
        number_kind(&self.text[start..self.i]).ok_or(ParseError::InvalidNumber {
            line: self.line(start),
        })
    }
}

fn hex_value(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

/// Integer or float for a well-formed numeral, `None` otherwise (Lua's
/// `luaO_str2num` rules: hexadecimal integers wrap, decimal integers that
/// do not fit become floats).
pub(crate) fn number_kind(s: &str) -> Option<TokKind> {
    let b = s.as_bytes();
    let (hex, mut i) = if b.len() > 1 && b[0] == b'0' && matches!(b[1], b'x' | b'X') {
        (true, 2)
    } else {
        (false, 0)
    };
    let is_digit = |c: u8| {
        if hex {
            c.is_ascii_hexdigit()
        } else {
            c.is_ascii_digit()
        }
    };
    let mut digits = 0;
    while i < b.len() && is_digit(b[i]) {
        i += 1;
        digits += 1;
    }
    let mut float = false;
    if i < b.len() && b[i] == b'.' {
        float = true;
        i += 1;
        while i < b.len() && is_digit(b[i]) {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    let expo: &[u8] = if hex { b"pP" } else { b"eE" };
    if i < b.len() && expo.contains(&b[i]) {
        float = true;
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    if float {
        Some(TokKind::Float)
    } else if hex || s.parse::<i64>().is_ok() {
        Some(TokKind::Int)
    } else {
        Some(TokKind::Float)
    }
}

/// The value of a string token's text (quoted or long bracket), with
/// escapes decoded. Bytes that are not UTF-8 (from `\x` or `\ddd`
/// escapes) are replaced, which is enough for comparing keys.
pub(crate) fn string_value(tok: &str) -> String {
    let b = tok.as_bytes();
    if b.first() == Some(&b'[') {
        let level = b[1..].iter().take_while(|&&c| c == b'=').count();
        let open = level + 2;
        let mut body = &b[open..b.len() - open];
        let nl = newline_len(body, 0);
        body = &body[nl..];
        // Line breaks inside long strings read as "\n".
        let mut out = Vec::with_capacity(body.len());
        let mut i = 0;
        while i < body.len() {
            let n = newline_len(body, i);
            if n > 0 {
                out.push(b'\n');
                i += n;
            } else {
                out.push(body[i]);
                i += 1;
            }
        }
        return String::from_utf8_lossy(&out).into_owned();
    }
    let body = &b[1..b.len() - 1];
    let mut out: Vec<u8> = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] != b'\\' {
            out.push(body[i]);
            i += 1;
            continue;
        }
        i += 1;
        let e = body[i];
        match e {
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            b'\\' | b'"' | b'\'' => out.push(e),
            b'\n' | b'\r' => {
                out.push(b'\n');
                i += newline_len(body, i);
                continue;
            }
            b'x' => {
                out.push(hex_value(body[i + 1]) * 16 + hex_value(body[i + 2]));
                i += 3;
                continue;
            }
            b'z' => {
                i += 1;
                while i < body.len() && is_space(body[i]) {
                    i += 1;
                }
                continue;
            }
            b'u' => {
                let mut j = i + 2;
                let mut value: u32 = 0;
                while body[j] != b'}' {
                    value = value * 16 + u32::from(hex_value(body[j]));
                    j += 1;
                }
                push_utf8_extended(&mut out, value);
                i = j + 1;
                continue;
            }
            _ => {
                let mut value = 0u32;
                let mut n = 0;
                while n < 3 && i < body.len() && body[i].is_ascii_digit() {
                    value = value * 10 + u32::from(body[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push(u8::try_from(value).unwrap_or(u8::MAX));
                continue;
            }
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Lua's `luaO_utf8esc`: the extended UTF-8 form for values up to 2^31.
fn push_utf8_extended(out: &mut Vec<u8>, value: u32) {
    if value < 0x80 {
        out.push(value as u8);
        return;
    }
    let mut buf = [0u8; 8];
    let mut n = 0;
    let mut x = value;
    let mut mfb: u32 = 0x3f;
    loop {
        buf[7 - n] = 0x80 | (x & 0x3f) as u8;
        n += 1;
        x >>= 6;
        mfb >>= 1;
        if x <= mfb {
            break;
        }
    }
    buf[7 - n] = ((!mfb << 1) | x) as u8;
    n += 1;
    out.extend_from_slice(&buf[8 - n..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<(TokKind, &str)> {
        let starts = line_starts(src);
        lex(src, &starts)
            .unwrap()
            .into_iter()
            .filter(|t| t.kind != TokKind::Whitespace)
            .map(|t| (t.kind, &src[t.start..t.end]))
            .collect()
    }

    fn err(src: &str) -> ParseError {
        let starts = line_starts(src);
        lex(src, &starts).unwrap_err()
    }

    #[test]
    fn numbers_are_classified() {
        for (s, k) in [
            ("3", TokKind::Int),
            ("345", TokKind::Int),
            ("0xff", TokKind::Int),
            ("0xBEBADA", TokKind::Int),
            ("0xffffffffffffffffff", TokKind::Int),
            ("9223372036854775807", TokKind::Int),
            ("9223372036854775808", TokKind::Float),
            ("3.0", TokKind::Float),
            ("3.1416", TokKind::Float),
            ("314.16e-2", TokKind::Float),
            ("0.31416E1", TokKind::Float),
            ("34e1", TokKind::Float),
            ("0x0.1E", TokKind::Float),
            ("0xA23p-4", TokKind::Float),
            ("0X1.921FB54442D18P+1", TokKind::Float),
            (".5", TokKind::Float),
            ("3.", TokKind::Float),
        ] {
            assert_eq!(kinds(s), vec![(k, s)], "{s}");
        }
    }

    #[test]
    fn malformed_numbers_are_refused() {
        for s in [
            "3x", "0x", "1e", "1e+", "0xp1", "3..2", "08_1", "1.2.3", "0x1p",
        ] {
            assert!(
                matches!(err(s), ParseError::InvalidNumber { line: 1 }),
                "{s}"
            );
        }
    }

    #[test]
    fn minus_after_number_is_an_operator() {
        assert_eq!(
            kinds("3-4"),
            vec![
                (TokKind::Int, "3"),
                (TokKind::Punct, "-"),
                (TokKind::Int, "4")
            ]
        );
        assert_eq!(
            kinds("0xe+1"),
            vec![
                (TokKind::Int, "0xe"),
                (TokKind::Punct, "+"),
                (TokKind::Int, "1")
            ]
        );
    }

    #[test]
    fn operators_take_the_longest_match() {
        let src = "a//b ... .. . == ~= <= >= << >> :: ~ < > = :";
        let ops: Vec<&str> = kinds(src)
            .into_iter()
            .filter(|(k, _)| *k == TokKind::Punct)
            .map(|(_, s)| s)
            .collect();
        assert_eq!(
            ops,
            [
                "//", "...", "..", ".", "==", "~=", "<=", ">=", "<<", ">>", "::", "~", "<", ">",
                "=", ":"
            ]
        );
    }

    #[test]
    fn every_escape_is_accepted_and_decoded() {
        let src = r#""\a\b\f\n\r\t\v\\\"\'\x41\65\u{48}\u{7FFFFFFF}\z
              end\
x""#;
        let toks = kinds(src);
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].0, TokKind::ShortStr);
        let v = string_value(src);
        assert!(v.starts_with("\x07\x08\x0c\n\r\t\x0b\\\"'AAH"));
        assert!(v.ends_with("end\nx"));
    }

    #[test]
    fn invalid_escapes_are_refused() {
        for s in [
            r#""\q""#,
            r#""\x4""#,
            r#""\256""#,
            r#""\u{80000000}""#,
            r#""\u{}""#,
            r#""\u41""#,
        ] {
            assert!(
                matches!(err(s), ParseError::InvalidEscape { line: 1 }),
                "{s}"
            );
        }
    }

    #[test]
    fn unterminated_strings_are_refused() {
        assert_eq!(err("x = 'abc"), ParseError::UnterminatedString { line: 1 });
        assert_eq!(
            err("x = 1\ny = \"abc\nz"),
            ParseError::UnterminatedString { line: 2 }
        );
        assert_eq!(
            err("x = [==[ abc ]=]"),
            ParseError::UnterminatedLongBracket { line: 1 }
        );
        assert_eq!(
            err("\n--[[ abc"),
            ParseError::UnterminatedLongBracket { line: 2 }
        );
        assert_eq!(
            err("x = [= abc"),
            ParseError::UnterminatedLongBracket { line: 1 }
        );
    }

    #[test]
    fn long_brackets_of_any_level() {
        let src = "--[==[ a ]] ]=] ]==] x = [[a]] .. [=[ ]] ]=] --[ short\n--[=x short";
        let toks = kinds(src);
        assert_eq!(toks[0], (TokKind::Comment, "--[==[ a ]] ]=] ]==]"));
        assert_eq!(toks[3], (TokKind::LongStr, "[[a]]"));
        assert_eq!(toks[5], (TokKind::LongStr, "[=[ ]] ]=]"));
        assert_eq!(toks[6], (TokKind::Comment, "--[ short"));
        assert_eq!(toks[7], (TokKind::Comment, "--[=x short"));
        assert_eq!(string_value("[==[\nline\r\nnext]==]"), "line\nnext");
    }

    #[test]
    fn unexpected_bytes_are_refused() {
        assert_eq!(err("x = 1 @"), ParseError::UnexpectedByte { line: 1 });
        assert_eq!(err("x = 1\n$"), ParseError::UnexpectedByte { line: 2 });
        assert_eq!(err("caf\u{e9} = 1"), ParseError::UnexpectedByte { line: 1 });
    }

    #[test]
    fn lines_follow_lua() {
        let starts = line_starts("a\r\nb\n\rc\n\nd\re");
        assert_eq!(starts, vec![0, 3, 6, 8, 9, 11]);
        assert_eq!(line_at(&starts, 0), 1);
        assert_eq!(line_at(&starts, 3), 2);
        assert_eq!(line_at(&starts, 11), 6);
    }

    #[test]
    fn identifiers() {
        assert!(is_identifier("gaps_in"));
        assert!(is_identifier("global"));
        assert!(!is_identifier("end"));
        assert!(!is_identifier("1a"));
        assert!(!is_identifier("org.example"));
        assert!(!is_identifier(""));
    }
}
