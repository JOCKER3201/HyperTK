//! HyperTK, no upstream counterpart: image formats by their magic bytes.

/// The formats [`crate::decode`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
    /// SVG text.
    Svg,
    /// gzip-compressed SVG.
    Svgz,
    Xpm,
}

/// How far into the data the SVG sniffing looks.
const SVG_SNIFF_LEN: usize = 4096;

/// The format of encoded bytes: PNG `89 50 4E 47 0D 0A 1A 0A`; JPEG
/// `FF D8 FF`; WebP `RIFF` + 4 bytes + `WEBP`; SVGZ `1F 8B`; XPM `/* XPM */`
/// (after leading whitespace) or `! XPM2`; SVG: text whose first 4 KiB,
/// after a UTF-8 BOM and whitespace, start with `<` and contain `<svg`.
pub fn detect_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::WebP);
    }
    if bytes.starts_with(&[0x1F, 0x8B]) {
        return Some(ImageFormat::Svgz);
    }
    if bytes.starts_with(b"! XPM2") {
        return Some(ImageFormat::Xpm);
    }
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let start = text
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(text.len());
    let text = &text[start..];
    if text.starts_with(b"/* XPM */") {
        return Some(ImageFormat::Xpm);
    }
    if text.starts_with(b"<") {
        let head = &bytes[..bytes.len().min(SVG_SNIFF_LEN)];
        if head.windows(4).any(|window| window == b"<svg") {
            return Some(ImageFormat::Svg);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_bytes() {
        assert_eq!(
            detect_format(b"\x89PNG\r\n\x1a\nrest"),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            detect_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            detect_format(b"RIFF\x10\0\0\0WEBPVP8 "),
            Some(ImageFormat::WebP)
        );
        assert_eq!(detect_format(b"RIFF\x10\0\0\0WAVE"), None);
        assert_eq!(detect_format(&[0x1F, 0x8B, 8, 0]), Some(ImageFormat::Svgz));
        assert_eq!(detect_format(b"! XPM2\n1 1 1 1"), Some(ImageFormat::Xpm));
        assert_eq!(
            detect_format(b"\n  /* XPM */\nstatic char *x[] = {"),
            Some(ImageFormat::Xpm)
        );
        assert_eq!(
            detect_format(b"\xEF\xBB\xBF <?xml version=\"1.0\"?>\n<svg xmlns=\"\"/>"),
            Some(ImageFormat::Svg)
        );
        assert_eq!(detect_format(b"<html><body></body></html>"), None);
        assert_eq!(detect_format(b"plain text <svg"), None);
        assert_eq!(detect_format(b""), None);
    }

    #[test]
    fn svg_tag_must_be_in_the_first_4_kib() {
        let mut late = b"<?xml version=\"1.0\"?>".to_vec();
        late.extend(std::iter::repeat_n(b' ', 5000));
        late.extend_from_slice(b"<svg/>");
        assert_eq!(detect_format(&late), None);
    }
}
