// HyperTK, no upstream counterpart.
//
// Literal values, their Lua spelling, and the style (quotes, indentation,
// inline tables) detected from a document.

use crate::Document;
use crate::lex::{TokKind, is_identifier};

/// A value the editor can write.
#[derive(Clone, Debug, PartialEq)]
pub enum Literal {
    /// `nil`.
    Nil,
    /// `true` or `false`.
    Bool(bool),
    /// An integer, written in decimal.
    Int(i64),
    /// A float, written with a fraction or an exponent (`1.0`).
    Float(f64),
    /// A string, quoted per [`Style::quote`].
    Str(String),
    /// A sequence `{ a, b }`.
    Array(Vec<Literal>),
    /// Keyed fields `{ k = v }`, in this order.
    Table(Vec<(String, Literal)>),
}

/// The quote character of strings.
#[derive(Clone, Copy, Debug)]
pub enum Quote {
    /// `"..."`.
    Double,
    /// `'...'`.
    Single,
}

/// How new text is spelled: quotes, one indentation unit, inline tables.
#[derive(Clone, Debug)]
pub struct Style {
    /// Quote character for strings and string keys.
    pub quote: Quote,
    /// One level of indentation (`"  "`, `"    "` or `"\t"`).
    pub indent: String,
    /// Tables on one line (`{ a = 1, b = 2 }`) instead of one field per line.
    pub inline_tables: bool,
}

impl Default for Style {
    fn default() -> Style {
        Style {
            quote: Quote::Double,
            indent: "  ".to_owned(),
            inline_tables: false,
        }
    }
}

impl Literal {
    /// Floats keep a fraction (1.0); keys as identifiers or ["..."].
    ///
    /// Multi-line tables start at column 0: the caller indents every line
    /// after the first to where the value goes.
    pub fn render(&self, style: &Style) -> String {
        let mut out = String::new();
        self.render_into(style, 0, &mut out);
        out
    }

    fn is_scalar(&self) -> bool {
        !matches!(self, Literal::Array(_) | Literal::Table(_))
    }

    fn render_into(&self, style: &Style, depth: usize, out: &mut String) {
        match self {
            Literal::Nil => out.push_str("nil"),
            Literal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Literal::Int(i) => out.push_str(&render_int(*i)),
            Literal::Float(f) => out.push_str(&render_float(*f)),
            Literal::Str(s) => out.push_str(&quote_string(s, style.quote)),
            Literal::Array(items) => {
                if items.is_empty() {
                    out.push_str("{}");
                } else if style.inline_tables || items.iter().all(Literal::is_scalar) {
                    out.push_str("{ ");
                    for (n, item) in items.iter().enumerate() {
                        if n > 0 {
                            out.push_str(", ");
                        }
                        item.render_into(style, depth, out);
                    }
                    out.push_str(" }");
                } else {
                    out.push('{');
                    for item in items {
                        out.push('\n');
                        push_indent(out, style, depth + 1);
                        item.render_into(style, depth + 1, out);
                        out.push(',');
                    }
                    out.push('\n');
                    push_indent(out, style, depth);
                    out.push('}');
                }
            }
            Literal::Table(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                } else if style.inline_tables {
                    out.push_str("{ ");
                    for (n, (key, value)) in fields.iter().enumerate() {
                        if n > 0 {
                            out.push_str(", ");
                        }
                        out.push_str(&render_key(key, style.quote));
                        out.push_str(" = ");
                        value.render_into(style, depth, out);
                    }
                    out.push_str(" }");
                } else {
                    out.push('{');
                    for (key, value) in fields {
                        out.push('\n');
                        push_indent(out, style, depth + 1);
                        out.push_str(&render_key(key, style.quote));
                        out.push_str(" = ");
                        value.render_into(style, depth + 1, out);
                        out.push(',');
                    }
                    out.push('\n');
                    push_indent(out, style, depth);
                    out.push('}');
                }
            }
        }
    }
}

fn push_indent(out: &mut String, style: &Style, depth: usize) {
    for _ in 0..depth {
        out.push_str(&style.indent);
    }
}

/// Decimal; the minimum integer as hexadecimal, because `-9223372036854775808`
/// reads as a float in Lua.
pub(crate) fn render_int(i: i64) -> String {
    if i == i64::MIN {
        "0x8000000000000000".to_owned()
    } else {
        i.to_string()
    }
}

/// The shortest text that reads back as the same float, always with a
/// fraction or an exponent. NaN and infinities are not numerals: they get
/// the expressions `(0/0)` and `math.huge`.
pub(crate) fn render_float(f: f64) -> String {
    if f.is_nan() {
        "(0/0)".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "math.huge" } else { "-math.huge" }.to_owned()
    } else {
        let s = format!("{f:?}");
        if s.contains(['.', 'e', 'E']) {
            s
        } else {
            format!("{s}.0")
        }
    }
}

/// A Lua string literal.
pub(crate) fn quote_string(s: &str, quote: Quote) -> String {
    let q = match quote {
        Quote::Double => '"',
        Quote::Single => '\'',
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

/// A table key: an identifier, or `["..."]`.
pub(crate) fn render_key(key: &str, quote: Quote) -> String {
    if is_identifier(key) {
        key.to_owned()
    } else {
        format!("[{}]", quote_string(key, quote))
    }
}

/// Re-indents a rendered value: every line after the first gets `base`.
pub(crate) fn indent_lines(rendered: &str, base: &str) -> String {
    rendered.replace('\n', &format!("\n{base}"))
}

impl Document {
    /// Quote and indentation near an offset.
    ///
    /// `quote` is the quote of the nearest quoted string in the same
    /// top-level statement, else the most common quote of the document,
    /// else double. `indent` is the document's indentation unit (a tab when
    /// lines are indented with tabs, else the smallest indentation step,
    /// else two spaces). `inline_tables` is true when the innermost table
    /// constructor around `offset` sits on one line (when there is none:
    /// when the last constructor of the document does).
    pub fn style_at(&self, offset: usize) -> Style {
        Style {
            quote: self.quote_near(offset),
            indent: self.indent_unit(),
            inline_tables: self.inline_near(offset),
        }
    }

    fn quote_of(&self, i: usize) -> Option<Quote> {
        let t = &self.sig()[i];
        if t.kind != TokKind::ShortStr {
            return None;
        }
        Some(if self.text().as_bytes()[t.start] == b'\'' {
            Quote::Single
        } else {
            Quote::Double
        })
    }

    fn quote_near(&self, offset: usize) -> Quote {
        if let Some(stmt) = self
            .statements()
            .iter()
            .find(|s| s.span.start <= offset && offset <= s.span.end)
        {
            let nearest = self
                .sig()
                .iter()
                .enumerate()
                .filter(|(_, t)| t.start >= stmt.span.start && t.end <= stmt.span.end)
                .filter_map(|(i, t)| {
                    let distance = if t.end <= offset {
                        offset - t.end
                    } else {
                        t.start.saturating_sub(offset)
                    };
                    self.quote_of(i).map(|q| (distance, q))
                })
                .min_by_key(|(d, _)| *d);
            if let Some((_, q)) = nearest {
                return q;
            }
        }
        let (mut single, mut double) = (0usize, 0usize);
        for i in 0..self.sig().len() {
            match self.quote_of(i) {
                Some(Quote::Single) => single += 1,
                Some(Quote::Double) => double += 1,
                None => {}
            }
        }
        if single > double {
            Quote::Single
        } else {
            Quote::Double
        }
    }

    /// The indentation unit of the document.
    pub(crate) fn indent_unit(&self) -> String {
        let mut smallest: Option<usize> = None;
        let mut tabs = 0usize;
        let mut spaces = 0usize;
        for t in self.sig() {
            if !self.starts_line(t.start) {
                continue;
            }
            let indent = self.line_indent(t.start);
            if indent.is_empty() {
                continue;
            }
            if indent.starts_with('\t') {
                tabs += 1;
            } else {
                spaces += 1;
                let n = indent.bytes().take_while(|&c| c == b' ').count();
                smallest = Some(smallest.map_or(n, |s| s.min(n)));
            }
        }
        if tabs > spaces {
            "\t".to_owned()
        } else {
            " ".repeat(smallest.unwrap_or(2).clamp(1, 8))
        }
    }

    fn inline_near(&self, offset: usize) -> bool {
        let sig = self.sig();
        let around = self
            .ctors()
            .iter()
            .filter(|c| sig[c.open].start <= offset && offset < sig[c.close].end)
            .max_by_key(|c| sig[c.open].start);
        let ctor = around.or_else(|| self.ctors().iter().max_by_key(|c| sig[c.open].start));
        match ctor {
            Some(c) => sig[c.open].line == sig[c.close].line,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_keep_a_fraction() {
        assert_eq!(render_float(1.0), "1.0");
        assert_eq!(render_float(-2.5), "-2.5");
        assert_eq!(render_float(0.1), "0.1");
        assert_eq!(render_float(1e21), "1e21");
        assert_eq!(render_float(1e-7), "1e-7");
        assert_eq!(render_float(f64::INFINITY), "math.huge");
        assert_eq!(render_int(-3), "-3");
        assert_eq!(render_int(i64::MIN), "0x8000000000000000");
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(
            quote_string("a\"b'c\\\n\t\u{1}9", Quote::Double),
            "\"a\\\"b'c\\\\\\n\\t\\0019\""
        );
        assert_eq!(quote_string("it's", Quote::Single), "'it\\'s'");
        assert_eq!(quote_string("caf\u{e9}", Quote::Double), "\"caf\u{e9}\"");
    }

    #[test]
    fn keys_are_identifiers_or_brackets() {
        assert_eq!(render_key("gaps_in", Quote::Double), "gaps_in");
        assert_eq!(
            render_key("org.example.App", Quote::Double),
            "[\"org.example.App\"]"
        );
        assert_eq!(render_key("end", Quote::Single), "['end']");
    }

    #[test]
    fn tables_render_per_style() {
        let lit = Literal::Table(vec![
            ("a".to_owned(), Literal::Int(1)),
            (
                "b".to_owned(),
                Literal::Table(vec![("c".to_owned(), Literal::Bool(true))]),
            ),
            (
                "d".to_owned(),
                Literal::Array(vec![Literal::Str("x".to_owned()), Literal::Float(2.0)]),
            ),
        ]);
        let inline = Style {
            inline_tables: true,
            ..Style::default()
        };
        assert_eq!(
            lit.render(&inline),
            "{ a = 1, b = { c = true }, d = { \"x\", 2.0 } }"
        );
        assert_eq!(
            lit.render(&Style::default()),
            "{\n  a = 1,\n  b = {\n    c = true,\n  },\n  d = { \"x\", 2.0 },\n}"
        );
    }
}
