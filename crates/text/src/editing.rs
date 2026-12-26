//! HyperTK, no upstream counterpart: cursor movement and selection units
//! for text editing.
//!
//! Every function takes a byte offset and returns a byte offset at a
//! grapheme boundary (UAX #29 extended grapheme clusters, as
//! `unicode-segmentation` implements them). An offset past the end is
//! treated as the end; an offset inside a grapheme (or inside a UTF-8
//! sequence) as the start of that grapheme.
//!
//! Words are UAX #29 word segments that contain at least one alphanumeric
//! character; the other segments are whitespace or punctuation. Word moves
//! skip whitespace first, then go to the edge of the next segment (Qt's
//! behaviour for Ctrl+Left and Ctrl+Right).

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// The kind of a UAX #29 word segment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SegmentKind {
    Word,
    Space,
    Punctuation,
}

fn segment_kind(segment: &str) -> SegmentKind {
    if segment.chars().any(char::is_alphanumeric) {
        SegmentKind::Word
    } else if segment.chars().all(char::is_whitespace) {
        SegmentKind::Space
    } else {
        SegmentKind::Punctuation
    }
}

/// The word segments as (range, kind).
fn segments(text: &str) -> Vec<(Range<usize>, SegmentKind)> {
    text.split_word_bound_indices()
        .map(|(start, s)| (start..start + s.len(), segment_kind(s)))
        .collect()
}

/// The offset clamped to the text and moved back to a char boundary.
fn clamp(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// The start of the grapheme containing `offset` (`offset` itself when it
/// is a boundary; `text.len()` for offsets at or past the end).
pub fn snap_to_grapheme(text: &str, offset: usize) -> usize {
    let offset = clamp(text, offset);
    if offset == text.len() {
        return offset;
    }
    let mut last = 0;
    for (start, _) in text.grapheme_indices(true) {
        if start > offset {
            break;
        }
        last = start;
    }
    last
}

/// The end of the grapheme at `offset` (`text.len()` at the end).
pub fn next_grapheme(text: &str, offset: usize) -> usize {
    let offset = snap_to_grapheme(text, offset);
    text[offset..]
        .graphemes(true)
        .next()
        .map_or(text.len(), |g| offset + g.len())
}

/// The start of the grapheme before `offset` (0 at the start).
pub fn prev_grapheme(text: &str, offset: usize) -> usize {
    let offset = snap_to_grapheme(text, offset);
    text[..offset]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(start, _)| start)
}

/// Ctrl+Right: from `offset`, skip whitespace, then go to the end of the
/// next word (or punctuation) segment; inside a segment, to its end.
pub fn next_word_end(text: &str, offset: usize) -> usize {
    let offset = snap_to_grapheme(text, offset);
    for (range, kind) in segments(text) {
        if range.end <= offset || kind == SegmentKind::Space {
            continue;
        }
        return range.end;
    }
    text.len()
}

/// Ctrl+Left: from `offset`, skip whitespace backwards, then go to the
/// start of the previous word (or punctuation) segment; inside a segment,
/// to its start.
pub fn prev_word_start(text: &str, offset: usize) -> usize {
    let offset = snap_to_grapheme(text, offset);
    for (range, kind) in segments(text).into_iter().rev() {
        if range.start >= offset || kind == SegmentKind::Space {
            continue;
        }
        return range.start;
    }
    0
}

/// Double click: the word at `offset`, or the run of whitespace or of
/// punctuation there (at the end of the text: the last segment).
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let offset = snap_to_grapheme(text, offset);
    let segments = segments(text);
    let Some(index) = segments
        .iter()
        .position(|(r, _)| r.contains(&offset))
        .or_else(|| segments.len().checked_sub(1))
    else {
        return offset..offset;
    };
    let (range, kind) = segments[index].clone();
    if kind == SegmentKind::Word {
        return range;
    }
    // Merge the neighbouring segments of the same kind into one run.
    let mut start = range.start;
    let mut end = range.end;
    for (r, k) in segments[..index].iter().rev() {
        if *k != kind {
            break;
        }
        start = r.start;
    }
    for (r, k) in &segments[index + 1..] {
        if *k != kind {
            break;
        }
        end = r.end;
    }
    start..end
}

/// Triple click: the paragraph containing `offset` (between `'\n'`s, the
/// line breaks excluded).
pub fn line_at(text: &str, offset: usize) -> Range<usize> {
    let offset = clamp(text, offset);
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    // "héllo wörld": h 0, é 1..3, l 3, l 4, o 5, ' ' 6, w 7, ö 8..10,
    // r 10, l 11, d 12; 13 bytes.
    const HELLO: &str = "héllo wörld";

    #[test]
    fn graphemes_of_latin_with_diacritics() {
        assert_eq!(HELLO.len(), 13);
        assert_eq!(next_grapheme(HELLO, 0), 1);
        assert_eq!(next_grapheme(HELLO, 1), 3);
        assert_eq!(
            next_grapheme(HELLO, 2),
            3,
            "inside é: its start, then its end"
        );
        assert_eq!(prev_grapheme(HELLO, 3), 1);
        assert_eq!(prev_grapheme(HELLO, 0), 0);
        assert_eq!(next_grapheme(HELLO, 13), 13);
        assert_eq!(next_grapheme(HELLO, 99), 13);
        assert_eq!(snap_to_grapheme(HELLO, 9), 8);
    }

    #[test]
    fn words_of_latin_with_diacritics() {
        assert_eq!(next_word_end(HELLO, 0), 6);
        assert_eq!(next_word_end(HELLO, 2), 6);
        assert_eq!(next_word_end(HELLO, 6), 13, "skips the space");
        assert_eq!(next_word_end(HELLO, 13), 13);
        assert_eq!(prev_word_start(HELLO, 13), 7);
        assert_eq!(prev_word_start(HELLO, 7), 0, "skips the space");
        assert_eq!(prev_word_start(HELLO, 9), 7);
        assert_eq!(prev_word_start(HELLO, 0), 0);
        assert_eq!(word_at(HELLO, 8), 7..13);
        assert_eq!(word_at(HELLO, 0), 0..6);
        assert_eq!(word_at(HELLO, 5), 0..6);
        assert_eq!(word_at(HELLO, 6), 6..7);
        assert_eq!(word_at(HELLO, 13), 7..13);
    }

    #[test]
    fn punctuation_and_whitespace_runs() {
        // UAX #29: WB3d keeps horizontal whitespace together; each "." is a
        // segment of its own (WB999), merged into one run by word_at.
        let text = "a...  b";
        assert_eq!(word_at(text, 2), 1..4);
        assert_eq!(word_at(text, 5), 4..6);
        assert_eq!(next_word_end(text, 1), 2, "a full stop is a segment");
        assert_eq!(next_word_end(text, 4), 7);
        assert_eq!(prev_word_start(text, 6), 3);
    }

    #[test]
    fn emoji_zwj_sequence_is_one_grapheme() {
        // MAN, ZWJ, WOMAN, ZWJ, GIRL: GB11 joins them into one grapheme of
        // 4 + 3 + 4 + 3 + 4 = 18 bytes.
        let text = "x\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}y";
        assert_eq!(next_grapheme(text, 1), 19);
        assert_eq!(prev_grapheme(text, 19), 1);
        assert_eq!(snap_to_grapheme(text, 6), 1);
        assert_eq!(next_grapheme(text, 0), 1);
    }

    #[test]
    fn thai_graphemes_and_segments() {
        // สวัสดี: SO SO (0..3), WO WAEN (3..6) + MAI HAN-AKAT (Mn, 6..9),
        // SO SO (9..12), DO DEK (12..15) + SARA II (Mn, 15..18). Graphemes
        // (GB9: Extend): 0, 3, 9, 12, 18. Thai letters are not ALetter
        // (UAX #29 excludes Line_Break=SA), so words break everywhere
        // except before Extend (WB4, WB999): the same boundaries.
        let text = "สวัสดี";
        assert_eq!(text.len(), 18);
        let mut bounds = vec![0];
        let mut o = 0;
        while o < text.len() {
            o = next_grapheme(text, o);
            bounds.push(o);
        }
        assert_eq!(bounds, [0, 3, 9, 12, 18]);
        assert_eq!(prev_grapheme(text, 12), 9);
        assert_eq!(prev_grapheme(text, 9), 3);
        assert_eq!(next_word_end(text, 3), 9);
        assert_eq!(prev_word_start(text, 18), 12);
    }

    #[test]
    fn lines() {
        let text = "one\ntwo two\n\nfour";
        assert_eq!(line_at(text, 0), 0..3);
        assert_eq!(line_at(text, 3), 0..3);
        assert_eq!(line_at(text, 4), 4..11);
        assert_eq!(line_at(text, 12), 12..12);
        assert_eq!(line_at(text, 17), 13..17);
        assert_eq!(line_at("", 0), 0..0);
    }
}
