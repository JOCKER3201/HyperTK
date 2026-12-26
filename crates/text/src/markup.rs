//! HyperTK, no upstream counterpart: the rich text subset of desktop
//! notifications (Desktop Notifications Specification, "Markup").

use std::ops::Range;

/// A styled byte range of [`RichText::text`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Span {
    /// Byte range.
    pub range: Range<usize>,
    /// `<b>`.
    pub bold: bool,
    /// `<i>`.
    pub italic: bool,
    /// `<u>`.
    pub underline: bool,
    /// `<a href>`: index into [`RichText::links`].
    pub link: Option<usize>,
}

/// An `<img src alt>`: shown as its alt text unless the caller places an
/// image (the layout reserves no space for images in batch 1). The alt text
/// is part of [`RichText::text`], starting at `position`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InlineImage {
    /// Byte offset in the text where it stands.
    pub position: usize,
    /// `src`.
    pub source: String,
    /// `alt`.
    pub alt: String,
}

/// Text with spans.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RichText {
    /// The plain text (entities decoded, tags removed).
    pub text: String,
    /// Non-overlapping spans, in order; unstyled text has no span.
    pub spans: Vec<Span>,
    /// Link targets.
    pub links: Vec<String>,
    /// Images.
    pub images: Vec<InlineImage>,
}

impl RichText {
    /// Plain text without markup.
    pub fn plain(text: &str) -> RichText {
        RichText {
            text: text.to_owned(),
            ..RichText::default()
        }
    }
}

/// Parses notification markup: `<b>`, `<i>`, `<u>`, `<a href="...">`,
/// `<img src="..." alt="..."/>`; the entities `&amp; &lt; &gt; &quot;
/// &apos;` and numeric ones; `<br>` and newlines as line breaks. Unknown tags
/// are dropped (their text kept); malformed markup is taken as plain text
/// from the first error on, never rejected.
pub fn parse_markup(markup: &str) -> RichText {
    let mut parser = Parser::default();
    let mut rest = markup;
    while let Some(c) = rest.chars().next() {
        match c {
            '<' => {
                let after = &rest[1..];
                let starts_tag = after
                    .chars()
                    .next()
                    .is_some_and(|n| n.is_ascii_alphabetic() || n == '/');
                if !starts_tag {
                    parser.push_text("<");
                    rest = after;
                    continue;
                }
                match find_tag_end(after) {
                    Some(end) => {
                        parser.tag(&after[..end]);
                        rest = &after[end + 1..];
                    }
                    None => {
                        // An unterminated tag: plain text from here on.
                        parser.push_text(rest);
                        rest = "";
                    }
                }
            }
            '&' => {
                let (decoded, len) = decode_entity(rest);
                parser.push_text(&decoded);
                rest = &rest[len..];
            }
            _ => {
                let end = rest.find(['<', '&']).unwrap_or(rest.len());
                parser.push_text(&rest[..end]);
                rest = &rest[end..];
            }
        }
    }
    parser.finish()
}

/// The byte index of the `>` closing a tag, skipping quoted attribute
/// values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

/// Decodes the entity at the start of `s` (which starts with `&`); returns
/// the text and the bytes consumed. Unknown entities stay literal.
fn decode_entity(s: &str) -> (String, usize) {
    let Some(semi) = s[1..].find(';').map(|i| i + 1).filter(|&i| i <= 12) else {
        return ("&".to_owned(), 1);
    };
    let name = &s[1..semi];
    let decoded = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => {
            let code =
                if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = name.strip_prefix('#') {
                    dec.parse::<u32>().ok()
                } else {
                    None
                };
            code.and_then(char::from_u32).filter(|c| *c != '\0')
        }
    };
    match decoded {
        Some(c) => (c.to_string(), semi + 1),
        None => ("&".to_owned(), 1),
    }
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let (d, len) = decode_entity(&rest[i..]);
        out.push_str(&d);
        rest = &rest[i + len..];
    }
    out.push_str(rest);
    out
}

/// Attributes of a tag body (after the name).
fn attributes(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = body.trim_start();
    while !rest.is_empty() {
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        let name = rest[..name_end].to_ascii_lowercase();
        rest = rest[name_end..].trim_start();
        let mut value = String::new();
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            if let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let inner = &r[1..];
                let end = inner.find(q).unwrap_or(inner.len());
                value = decode_entities(&inner[..end]);
                rest = inner.get(end + 1..).unwrap_or("");
            } else {
                let end = r
                    .find(|c: char| c.is_whitespace() || c == '/')
                    .unwrap_or(r.len());
                value = decode_entities(&r[..end]);
                rest = &r[end..];
            }
        } else if name.is_empty() {
            // A stray `/` or `=`.
            rest = rest.get(1..).unwrap_or("");
            continue;
        }
        if !name.is_empty() {
            out.push((name, value));
        }
        rest = rest.trim_start();
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    link: Option<usize>,
}

#[derive(Default)]
struct Parser {
    out: RichText,
    /// Open tags: (name, link index for `a`).
    stack: Vec<(&'static str, Option<usize>)>,
    /// Start of the run with the current style.
    run_start: usize,
}

impl Parser {
    fn style(&self) -> Style {
        let mut style = Style::default();
        for (name, link) in &self.stack {
            match *name {
                "b" => style.bold = true,
                "i" => style.italic = true,
                "u" => style.underline = true,
                "a" => style.link = *link,
                _ => {}
            }
        }
        style
    }

    /// Closes the run with the current style before a style change.
    fn flush(&mut self) {
        let end = self.out.text.len();
        let style = self.style();
        if end > self.run_start && style != Style::default() {
            match self.out.spans.last_mut() {
                Some(last)
                    if last.range.end == self.run_start
                        && (last.bold, last.italic, last.underline, last.link)
                            == (style.bold, style.italic, style.underline, style.link) =>
                {
                    last.range.end = end;
                }
                _ => self.out.spans.push(Span {
                    range: self.run_start..end,
                    bold: style.bold,
                    italic: style.italic,
                    underline: style.underline,
                    link: style.link,
                }),
            }
        }
        self.run_start = end;
    }

    fn push_text(&mut self, s: &str) {
        self.out.text.push_str(s);
    }

    fn tag(&mut self, inner: &str) {
        let inner = inner.trim();
        let (closing, body) = match inner.strip_prefix('/') {
            Some(b) => (true, b.trim_start()),
            None => (false, inner),
        };
        let self_closing = body.ends_with('/');
        let body = body.trim_end_matches('/');
        let name_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
        let name = body[..name_end].to_ascii_lowercase();
        let attrs = &body[name_end..];
        let known: Option<&'static str> = match name.as_str() {
            "b" => Some("b"),
            "i" => Some("i"),
            "u" => Some("u"),
            "a" => Some("a"),
            _ => None,
        };
        if closing {
            if let Some(known) = known
                && let Some(pos) = self.stack.iter().rposition(|(n, _)| *n == known)
            {
                self.flush();
                self.stack.truncate(pos);
            }
            return;
        }
        match name.as_str() {
            "br" => self.push_text("\n"),
            "img" => {
                let attrs = attributes(attrs);
                let get = |key: &str| {
                    attrs
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                let image = InlineImage {
                    position: self.out.text.len(),
                    source: get("src"),
                    alt: get("alt"),
                };
                let alt = image.alt.clone();
                self.out.images.push(image);
                self.push_text(&alt);
            }
            _ => {
                let Some(known) = known else {
                    return;
                };
                if self_closing {
                    return;
                }
                self.flush();
                let link = if known == "a" {
                    let href = attributes(attrs)
                        .into_iter()
                        .find(|(k, _)| k == "href")
                        .map(|(_, v)| v);
                    href.map(|h| {
                        self.out.links.push(h);
                        self.out.links.len() - 1
                    })
                } else {
                    None
                };
                self.stack.push((known, link));
            }
        }
    }

    fn finish(mut self) -> RichText {
        self.flush();
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(range: Range<usize>, b: bool, i: bool, u: bool, link: Option<usize>) -> Span {
        Span {
            range,
            bold: b,
            italic: i,
            underline: u,
            link,
        }
    }

    #[test]
    fn every_tag() {
        let r =
            parse_markup("a<b>b<i>c</i></b><u>d</u><a href=\"https://x.org/?a=1&amp;b=2\">e</a>");
        assert_eq!(r.text, "abcde");
        assert_eq!(
            r.spans,
            vec![
                span(1..2, true, false, false, None),
                span(2..3, true, true, false, None),
                span(3..4, false, false, true, None),
                span(4..5, false, false, false, Some(0)),
            ]
        );
        assert_eq!(r.links, vec!["https://x.org/?a=1&b=2".to_owned()]);
    }

    #[test]
    fn images_and_breaks() {
        let r = parse_markup("x<img src='file:///i.png' alt=\"pic\"/>y<br/>z<br>w");
        assert_eq!(r.text, "xpicy\nz\nw");
        assert_eq!(
            r.images,
            vec![InlineImage {
                position: 1,
                source: "file:///i.png".into(),
                alt: "pic".into()
            }]
        );
    }

    #[test]
    fn entities() {
        let r = parse_markup("&lt;b&gt; &amp; &quot;&apos; &#65;&#x42; &bogus; & x");
        assert_eq!(r.text, "<b> & \"' AB &bogus; & x");
        assert!(r.spans.is_empty());
    }

    #[test]
    fn unknown_tags_and_stray_closers() {
        let r = parse_markup("<span color='red'>red</span> </b>plain <B>BOLD</B>");
        assert_eq!(r.text, "red plain BOLD");
        assert_eq!(r.spans, vec![span(10..14, true, false, false, None)]);
    }

    #[test]
    fn malformed_is_plain_text() {
        let r = parse_markup("ok <b>bold <i unterminated");
        assert_eq!(r.text, "ok bold <i unterminated");
        assert_eq!(r.spans, vec![span(3..23, true, false, false, None)]);
        let r = parse_markup("1 < 2 and 3 > 2");
        assert_eq!(r.text, "1 < 2 and 3 > 2");
        let r = parse_markup("<b>never closed");
        assert_eq!(r.spans, vec![span(0..12, true, false, false, None)]);
    }

    #[test]
    fn overlapping_tags_close_inner_ones() {
        let r = parse_markup("<b>1<i>2</b>3</i>");
        assert_eq!(r.text, "123");
        assert_eq!(
            r.spans,
            vec![
                span(0..1, true, false, false, None),
                span(1..2, true, true, false, None)
            ]
        );
    }

    #[test]
    fn plain() {
        assert_eq!(RichText::plain("a<b>").text, "a<b>");
    }
}
