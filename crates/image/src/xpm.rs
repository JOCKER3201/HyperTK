//! HyperTK, no upstream counterpart: XPM3 and XPM2 images (legacy icons in
//! `pixmaps` directories), written from the XPM Manual (version 3.4).

use std::collections::HashMap;

use crate::decode::check_size;
use crate::{ImageError, Pixmap};

fn malformed(what: &str) -> ImageError {
    ImageError::Format(format!("XPM: {what}"))
}

/// The strings of an XPM image: the values line, the colour lines and the
/// pixel rows, in order.
fn strings(bytes: &[u8]) -> Result<Vec<Vec<u8>>, ImageError> {
    if let Some(rest) = bytes.strip_prefix(b"! XPM2") {
        // XPM2: one string per line after the header line.
        let mut lines = rest.split(|&b| b == b'\n');
        lines.next();
        return Ok(lines
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec())
            .collect());
    }
    // XPM3: the C string literals of the array, comments skipped.
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = bytes[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .ok_or_else(|| malformed("unterminated comment"))?;
                i += 2 + end + 2;
            }
            b'"' => {
                let mut literal = Vec::new();
                i += 1;
                loop {
                    match bytes.get(i) {
                        None => return Err(malformed("unterminated string")),
                        Some(b'"') => break,
                        Some(b'\\') => {
                            let escaped = *bytes
                                .get(i + 1)
                                .ok_or_else(|| malformed("unterminated string"))?;
                            literal.push(escaped);
                            i += 2;
                        }
                        Some(&b) => {
                            literal.push(b);
                            i += 1;
                        }
                    }
                }
                i += 1;
                out.push(literal);
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

struct Header {
    width: u32,
    height: u32,
    colors: usize,
    chars_per_pixel: usize,
}

fn header(line: &[u8]) -> Result<Header, ImageError> {
    let text = std::str::from_utf8(line).map_err(|_| malformed("values line"))?;
    let mut fields = text.split_ascii_whitespace().map(str::parse::<u32>);
    let mut next = || -> Result<u32, ImageError> {
        fields
            .next()
            .and_then(Result::ok)
            .ok_or_else(|| malformed("values line"))
    };
    let width = next()?;
    let height = next()?;
    let colors = next()? as usize;
    let chars_per_pixel = next()? as usize;
    if chars_per_pixel == 0 || chars_per_pixel > 8 || colors == 0 {
        return Err(malformed("values line"));
    }
    Ok(Header {
        width,
        height,
        colors,
        chars_per_pixel,
    })
}

/// The size from the values line.
pub(crate) fn size(bytes: &[u8]) -> Result<(u32, u32), ImageError> {
    let strings = strings(bytes)?;
    let first = strings.first().ok_or_else(|| malformed("no values line"))?;
    let header = header(first)?;
    Ok((header.width, header.height))
}

/// One colour value as RGBA, `None` for an unknown name.
fn parse_color(value: &str) -> Option<[u8; 4]> {
    if let Some(hex) = value.strip_prefix('#') {
        // Only hex digits: the components are cut at byte offsets, which
        // must not fall inside a multi-byte character.
        if hex.is_empty()
            || hex.len() % 3 != 0
            || hex.len() > 12
            || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        let digits = hex.len() / 3;
        let mut rgb = [0u8; 3];
        for (c, out) in rgb.iter_mut().enumerate() {
            let part = u32::from_str_radix(&hex[c * digits..(c + 1) * digits], 16).ok()?;
            *out = if digits == 1 {
                // `#RGB`: each digit repeated (`#f80` = `#ff8800`).
                (part * 17) as u8
            } else {
                // The high byte of the component.
                (part >> (4 * digits - 8)) as u8
            };
        }
        return Some([rgb[0], rgb[1], rgb[2], 255]);
    }
    let rgb = match value.to_ascii_lowercase().as_str() {
        "none" => return Some([0, 0, 0, 0]),
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "green" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "cyan" => [0, 255, 255],
        "magenta" => [255, 0, 255],
        "gray" | "grey" => [190, 190, 190],
        _ => return None,
    };
    Some([rgb[0], rgb[1], rgb[2], 255])
}

/// The colour value of a colour line's keys, by preference `c`, `g`, `g4`,
/// `m`, `s`.
fn color_value(keys: &str) -> Option<String> {
    const KEYS: [&str; 5] = ["c", "g", "g4", "m", "s"];
    let mut values: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut current: Option<&str> = None;
    for token in keys.split_ascii_whitespace() {
        if let Some(key) = KEYS.iter().find(|key| **key == token) {
            current = Some(key);
            values.entry(key).or_default();
        } else if let Some(key) = current {
            values.entry(key).or_default().push(token);
        }
    }
    KEYS.iter()
        .filter_map(|key| values.get(key))
        .find(|words| !words.is_empty())
        .map(|words| words.join(" "))
}

/// Decodes an XPM3 or XPM2 image.
pub(crate) fn decode(bytes: &[u8]) -> Result<Pixmap, ImageError> {
    let strings = strings(bytes)?;
    let first = strings.first().ok_or_else(|| malformed("no values line"))?;
    let header = header(first)?;
    check_size(header.width, header.height)?;
    let cpp = header.chars_per_pixel;
    let color_lines = strings
        .get(1..1 + header.colors)
        .ok_or_else(|| malformed("missing colour lines"))?;
    let mut palette: HashMap<&[u8], [u8; 4]> = HashMap::with_capacity(header.colors);
    let mut warned = false;
    for line in color_lines {
        if line.len() < cpp {
            return Err(malformed("short colour line"));
        }
        let (key, rest) = line.split_at(cpp);
        let rest = std::str::from_utf8(rest).map_err(|_| malformed("colour line"))?;
        let value = color_value(rest).ok_or_else(|| malformed("colour line without colour"))?;
        let rgba = parse_color(&value).unwrap_or_else(|| {
            if !warned {
                log::warn!("XPM: unknown colour {value:?}, using black");
                warned = true;
            }
            [0, 0, 0, 255]
        });
        palette.insert(key, rgba);
    }
    let rows = strings
        .get(1 + header.colors..1 + header.colors + header.height as usize)
        .ok_or_else(|| malformed("missing pixel rows"))?;
    let width = header.width as usize;
    let mut data = Vec::with_capacity(width * header.height as usize * 4);
    for row in rows {
        if row.len() < width * cpp {
            return Err(malformed("short pixel row"));
        }
        for key in row[..width * cpp].chunks_exact(cpp) {
            let rgba = palette
                .get(key)
                .ok_or_else(|| malformed("pixel with an undefined colour"))?;
            data.extend_from_slice(rgba);
        }
    }
    Ok(Pixmap::from_straight_rgba(
        header.width,
        header.height,
        data,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#f80"), Some([255, 136, 0, 255]));
        assert_eq!(parse_color("#FF8000"), Some([255, 128, 0, 255]));
        assert_eq!(parse_color("#12345678abcd"), Some([0x12, 0x56, 0xab, 255]));
        assert_eq!(parse_color("None"), Some([0, 0, 0, 0]));
        assert_eq!(parse_color("Red"), Some([255, 0, 0, 255]));
        assert_eq!(parse_color("salmon"), None);
        assert_eq!(parse_color("#12"), None);
        // Review regression: a multi-byte character among the digits used to
        // panic when the components were sliced at byte offsets.
        assert_eq!(parse_color("#a\u{e9}aab"), None);
        assert_eq!(parse_color("#+1-2+3"), None);
    }

    #[test]
    fn key_preference() {
        assert_eq!(
            color_value(" c #ff0000 m black").as_deref(),
            Some("#ff0000")
        );
        assert_eq!(color_value(" m white g4 black").as_deref(), Some("black"));
        assert_eq!(color_value(" s mask c None").as_deref(), Some("None"));
        assert_eq!(color_value(" c light gray").as_deref(), Some("light gray"));
        assert_eq!(color_value(""), None);
    }
}
