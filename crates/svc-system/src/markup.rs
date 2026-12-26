//! HyperTK, no upstream counterpart: the body markup of the Desktop
//! Notifications Specification 1.2 (section "Markup": `<b>`, `<i>`, `<u>`,
//! `<a href="...">`, `<img src="..." alt="..."/>`, XML entities). Owner:
//! svc-system-notify.
//!
//! [`parse`] is lenient as servers must be: tags are matched
//! case-insensitively, unknown tags are dropped with their text kept,
//! unbalanced closing tags are ignored and open tags end at the end of the
//! text; the entities `&amp; &lt; &gt; &quot; &apos;` and numeric ones
//! (`&#38;`, `&#x26;`) are decoded, an unknown or broken entity stays as
//! written; a `<` that does not start a tag is text. Attribute values may
//! use either quote. Newlines are kept; `<br>` and `<br/>` become `\n`
//! (servers accept them although the specification does not list them).

/// A run of text with one style.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Span {
    /// The text, entities decoded.
    pub text: String,
    /// Inside `<b>`.
    pub bold: bool,
    /// Inside `<i>`.
    pub italic: bool,
    /// Inside `<u>`.
    pub underline: bool,
    /// Inside `<a href>`: the target.
    pub link: Option<String>,
}

/// An `<img>` of the body.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BodyImage {
    /// `src`.
    pub src: String,
    /// `alt` (shown where images are not supported).
    pub alt: String,
    /// The byte offset in the plain text where it stands.
    pub offset: usize,
}

/// A parsed body.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Body {
    /// The text runs, adjacent runs of equal style merged.
    pub spans: Vec<Span>,
    /// The images.
    pub images: Vec<BodyImage>,
}

impl Body {
    /// The text without markup (images as their `alt` text omitted).
    pub fn plain(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Parses a body (module docs).
pub fn parse(body: &str) -> Body {
    let mut builder = Builder::default();
    let mut rest = body;
    while !rest.is_empty() {
        let Some(special) = rest.find(['<', '&']) else {
            builder.text(rest);
            break;
        };
        builder.text(&rest[..special]);
        rest = &rest[special..];
        if rest.starts_with('<') {
            if let Some((tag, length)) = parse_tag(rest) {
                builder.tag(tag);
                rest = &rest[length..];
                continue;
            }
            builder.text("<");
            rest = &rest[1..];
        } else if let Some((character, length)) = parse_entity(rest) {
            let mut buffer = [0u8; 4];
            builder.text(character.encode_utf8(&mut buffer));
            rest = &rest[length..];
        } else {
            builder.text("&");
            rest = &rest[1..];
        }
    }
    builder.finish()
}

/// The text of a body without markup (`parse(body).plain()`).
pub fn to_plain(body: &str) -> String {
    parse(body).plain()
}

/// Escapes `&`, `<`, `>`, `"` and `'` for markup.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// The tags the parser knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Style {
    Bold,
    Italic,
    Underline,
    Link,
}

/// A tag of the text, found by [`parse_tag`].
enum Tag {
    /// `<b>`, `<i>`, `<u>` and `<a href>`.
    Open(Style, Option<String>),
    /// `</b>`, `</i>`, `</u>` and `</a>`.
    Close(Style),
    /// `<br>`.
    LineBreak,
    /// `<img src alt/>`.
    Image { src: String, alt: String },
    /// Anything else (dropped, its text kept).
    Ignored,
}

#[derive(Default)]
struct Builder {
    spans: Vec<Span>,
    images: Vec<BodyImage>,
    /// The open style tags, innermost last.
    open: Vec<(Style, Option<String>)>,
    /// The bytes of plain text so far.
    length: usize,
}

impl Builder {
    fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let has = |style: Style| self.open.iter().any(|(open, _)| *open == style);
        let (bold, italic, underline) =
            (has(Style::Bold), has(Style::Italic), has(Style::Underline));
        let link = self
            .open
            .iter()
            .rev()
            .find(|(style, _)| *style == Style::Link)
            .and_then(|(_, href)| href.clone());
        self.length += text.len();
        if let Some(last) = self.spans.last_mut()
            && last.bold == bold
            && last.italic == italic
            && last.underline == underline
            && last.link == link
        {
            last.text.push_str(text);
            return;
        }
        self.spans.push(Span {
            text: text.to_owned(),
            bold,
            italic,
            underline,
            link,
        });
    }

    fn tag(&mut self, tag: Tag) {
        match tag {
            Tag::Open(style, href) => self.open.push((style, href)),
            Tag::Close(style) => {
                // An unbalanced closing tag closes nothing.
                if let Some(index) = self.open.iter().rposition(|(open, _)| *open == style) {
                    self.open.remove(index);
                }
            }
            Tag::LineBreak => self.text("\n"),
            Tag::Image { src, alt } => self.images.push(BodyImage {
                src,
                alt,
                offset: self.length,
            }),
            Tag::Ignored => {}
        }
    }

    fn finish(self) -> Body {
        Body {
            spans: self.spans,
            images: self.images,
        }
    }
}

/// A tag at the start of `text` (which starts with `<`) and its length in
/// bytes; `None` when the `<` starts no tag.
fn parse_tag(text: &str) -> Option<(Tag, usize)> {
    let bytes = text.as_bytes();
    let mut index = 1;
    let closing = bytes.get(index) == Some(&b'/');
    if closing {
        index += 1;
    }
    if !bytes.get(index)?.is_ascii_alphabetic() {
        return None;
    }
    let name_start = index;
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
    {
        index += 1;
    }
    let name = text[name_start..index].to_ascii_lowercase();
    // The name ends at white space, `/` or `>`; anything else is text.
    if !matches!(
        bytes.get(index)?,
        b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>'
    ) {
        return None;
    }
    let mut attributes: Vec<(String, String)> = Vec::new();
    let mut self_closing = false;
    loop {
        while bytes.get(index)?.is_ascii_whitespace() {
            index += 1;
        }
        match bytes[index] {
            b'>' => {
                index += 1;
                break;
            }
            b'/' => {
                index += 1;
                if bytes.get(index) == Some(&b'>') {
                    self_closing = true;
                    index += 1;
                    break;
                }
                continue;
            }
            // A new tag starts before this one ended: this `<` is text.
            b'<' => return None,
            _ => {}
        }
        let key_start = index;
        while bytes
            .get(index)
            .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'=' | b'>' | b'/'))
        {
            index += 1;
        }
        if index == key_start {
            // A stray `=`: skip it.
            index += 1;
            continue;
        }
        let key = text[key_start..index].to_ascii_lowercase();
        while bytes
            .get(index)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            index += 1;
        }
        let mut value = String::new();
        if bytes.get(index) == Some(&b'=') {
            index += 1;
            while bytes
                .get(index)
                .is_some_and(|byte| byte.is_ascii_whitespace())
            {
                index += 1;
            }
            match bytes.get(index)? {
                quote @ (b'"' | b'\'') => {
                    let start = index + 1;
                    let length = text[start..].find(char::from(*quote))?;
                    value = decode_entities(&text[start..start + length]);
                    index = start + length + 1;
                }
                _ => {
                    let start = index;
                    while bytes
                        .get(index)
                        .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b'>')
                    {
                        index += 1;
                    }
                    let mut raw = &text[start..index];
                    // `src=a.png/>`: the slash belongs to the tag.
                    if bytes.get(index) == Some(&b'>') && raw.ends_with('/') {
                        raw = &raw[..raw.len() - 1];
                        index -= 1;
                    }
                    value = decode_entities(raw);
                }
            }
        }
        attributes.push((key, value));
    }
    let attribute = |wanted: &str| {
        attributes
            .iter()
            .find(|(key, _)| key == wanted)
            .map(|(_, value)| value.clone())
    };
    let style = match name.as_str() {
        "b" => Some(Style::Bold),
        "i" => Some(Style::Italic),
        "u" => Some(Style::Underline),
        "a" => Some(Style::Link),
        _ => None,
    };
    let tag = match (style, closing) {
        (Some(style), true) => Tag::Close(style),
        // A self-closing style tag encloses nothing.
        (Some(_), false) if self_closing => Tag::Ignored,
        (Some(style), false) => Tag::Open(style, attribute("href")),
        (None, true) => Tag::Ignored,
        (None, false) => match name.as_str() {
            "br" => Tag::LineBreak,
            "img" => Tag::Image {
                src: attribute("src").unwrap_or_default(),
                alt: attribute("alt").unwrap_or_default(),
            },
            _ => Tag::Ignored,
        },
    };
    Some((tag, index))
}

/// The character of the entity at the start of `text` (which starts with
/// `&`) and its length in bytes; `None` for an unknown or broken entity.
fn parse_entity(text: &str) -> Option<(char, usize)> {
    // The longest entity worth reading: `&#x10FFFF;`.
    let end = text.bytes().take(12).position(|byte| byte == b';')?;
    let name = &text[1..end];
    let character = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            let digits = name.strip_prefix('#')?;
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex)
                    if !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    u32::from_str_radix(hex, 16).ok()?
                }
                Some(_) => return None,
                None if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) => {
                    digits.parse().ok()?
                }
                None => return None,
            };
            char::from_u32(code).filter(|character| *character != '\0')?
        }
    };
    Some((character, end + 1))
}

/// Decodes the entities of an attribute value.
fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        decoded.push_str(&rest[..position]);
        rest = &rest[position..];
        match parse_entity(rest) {
            Some((character, length)) => {
                decoded.push(character);
                rest = &rest[length..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}
