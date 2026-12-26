//! HyperTK, no upstream counterpart: the editing state of a `TextInput`
//! (text, cursor, selection anchor, undo and redo), free of items and
//! props so it can be tested on its own.
//!
//! Positions are byte offsets at grapheme boundaries
//! (`hypertk_text::editing`). Undo steps hold the state before and after
//! the edit. Typed insertions merge into one step while they follow each
//! other at the cursor within [`MERGE_PAUSE`], until a typed whitespace
//! closes the step; backspaces and deletes merge the same way among
//! themselves; any cursor move, paste, cut or programmatic edit closes the
//! open step. At most [`UNDO_LIMIT`] steps are kept.
//!
//! The text may be a password: every copy the buffer owns (the text, the
//! undo and redo snapshots, the admitted insertion) is overwritten before its
//! memory is given back ([`wipe_string`]); an edit builds the new text in a
//! new allocation instead of growing the old one in place (a reallocation
//! would free the old copy as it is).

use std::ops::Range;
use std::time::Duration;

use hypertk_text::editing::{
    line_at, next_grapheme, next_word_end, prev_grapheme, prev_word_start, snap_to_grapheme,
    word_at,
};
use unicode_segmentation::UnicodeSegmentation;

/// The most undo steps kept.
pub(crate) const UNDO_LIMIT: usize = 100;

/// Typing pauses longer than this start a new undo step.
pub(crate) const MERGE_PAUSE: Duration = Duration::from_secs(1);

/// What an edit was, for merging.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EditKind {
    /// Typed text (merges).
    Typing,
    /// Backspace (merges with backspaces).
    DeleteBackward,
    /// Delete (merges with deletes).
    DeleteForward,
    /// Paste, cut, replace, programmatic insert or remove (one step each).
    Other,
}

#[derive(Clone, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// The text is never printed (it may be a password): its length only.
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("len", &self.text.len())
            .field("cursor", &self.cursor)
            .field("anchor", &self.anchor)
            .finish()
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        wipe_string(&mut self.text);
    }
}

/// Overwrites the whole allocation of `bytes` (its spare capacity too) with
/// zeros, in a way the optimiser may not drop as a dead store, and empties it.
pub(crate) fn wipe_bytes(bytes: &mut Vec<u8>) {
    zero_allocation(bytes);
    bytes.clear();
}

/// Overwrites the whole allocation of `bytes` with zeros and leaves it at its
/// full capacity (no reallocation).
fn zero_allocation(bytes: &mut Vec<u8>) {
    let capacity = bytes.capacity();
    bytes.resize(capacity, 0);
    bytes.fill(0);
    std::hint::black_box(&*bytes);
}

/// Overwrites `text`'s whole allocation and leaves it empty (the allocation
/// is given back).
pub(crate) fn wipe_string(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    wipe_bytes(&mut bytes);
}

#[derive(Clone, Debug)]
struct Step {
    before: Snapshot,
    after: Snapshot,
    kind: EditKind,
    /// When the step was last extended (typed edits).
    time: Option<Duration>,
    /// Whether later edits of the same kind may extend it.
    open: bool,
}

/// The editing state.
#[derive(Clone, Default)]
pub(crate) struct EditBuffer {
    text: String,
    cursor: usize,
    anchor: usize,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Replace line breaks with spaces (single-line fields).
    pub single_line: bool,
    /// At most this many graphemes.
    pub max_length: Option<usize>,
}

/// The text is never printed (it may be a password): its length only.
impl std::fmt::Debug for EditBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditBuffer")
            .field("len", &self.text.len())
            .field("cursor", &self.cursor)
            .field("anchor", &self.anchor)
            .field("undo", &self.undo.len())
            .field("redo", &self.redo.len())
            .finish_non_exhaustive()
    }
}

impl Drop for EditBuffer {
    fn drop(&mut self) {
        // The undo and redo snapshots wipe themselves; the text is the buffer's own.
        wipe_string(&mut self.text);
    }
}

/// Replaces `\r\n`, `\n` and `\r` with spaces (in one new allocation: no
/// intermediate copy is left behind).
pub(crate) fn flatten_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

impl EditBuffer {
    /// An empty single-line buffer.
    pub fn single_line() -> EditBuffer {
        EditBuffer {
            text: String::new(),
            cursor: 0,
            anchor: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            single_line: true,
            max_length: None,
        }
    }

    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The cursor.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The selection's anchor (equal to the cursor without a selection).
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// The selection as an ordered range (empty without one).
    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    /// Whether there is a non-empty selection.
    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    /// The selected text.
    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Whether undo is possible.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether redo is possible.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn snap(&self, pos: usize) -> usize {
        snap_to_grapheme(&self.text, pos)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, s: &Snapshot) {
        self.replace_text(s.text.clone());
        self.cursor = s.cursor;
        self.anchor = s.anchor;
    }

    /// Puts `text` in place of the text, overwriting the old one.
    fn replace_text(&mut self, text: String) {
        let mut old = std::mem::replace(&mut self.text, text);
        wipe_string(&mut old);
    }

    /// The text with `range` replaced by `with`, in a new allocation.
    fn spliced(&self, range: Range<usize>, with: &str) -> String {
        let mut out = String::with_capacity(self.text.len() - range.len() + with.len());
        out.push_str(&self.text[..range.start]);
        out.push_str(with);
        out.push_str(&self.text[range.end..]);
        out
    }

    /// Takes the text out (without a copy) and empties the buffer: cursor and
    /// anchor at 0, the undo and redo snapshots overwritten and dropped (a
    /// password field's text leaving it: `TextInput::take_text`).
    pub fn take_text(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.anchor = 0;
        self.undo.clear();
        self.redo.clear();
        text
    }

    /// Closes the open undo step (a cursor move or a non-merging edit).
    pub fn close_step(&mut self) {
        if let Some(last) = self.undo.last_mut() {
            last.open = false;
        }
    }

    /// Programmatic text: the cursor at the end, no selection, no history
    /// (QML's `text` assignment). Line breaks and the length limit apply
    /// to edits only.
    pub fn set_text(&mut self, text: &str) {
        self.replace_text(text.to_owned());
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.undo.clear();
        self.redo.clear();
    }

    /// Moves the cursor; `extend` keeps the anchor (a selection), else the
    /// selection collapses at the new position.
    pub fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = self.snap(pos);
        self.cursor = pos;
        if !extend {
            self.anchor = pos;
        }
        self.close_step();
    }

    /// Selects `start..end` with the cursor at `end`.
    pub fn select(&mut self, start: usize, end: usize) {
        self.anchor = self.snap(start);
        self.cursor = self.snap(end);
        self.close_step();
    }

    /// Selects everything (cursor at the end).
    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// Selects the word (or run of spaces or punctuation) at `pos`.
    pub fn select_word_at(&mut self, pos: usize) {
        let r = word_at(&self.text, pos);
        self.select(r.start, r.end);
    }

    /// Selects the paragraph at `pos`.
    pub fn select_line_at(&mut self, pos: usize) {
        let r = line_at(&self.text, pos);
        self.select(r.start, r.end);
    }

    /// Clears the selection; the cursor stays.
    pub fn deselect(&mut self) {
        self.anchor = self.cursor;
    }

    /// The next grapheme boundary after the cursor (`word`: the word end).
    pub fn next_position(&self, word: bool) -> usize {
        if word {
            next_word_end(&self.text, self.cursor)
        } else {
            next_grapheme(&self.text, self.cursor)
        }
    }

    /// The previous boundary before the cursor (`word`: the word start).
    pub fn prev_position(&self, word: bool) -> usize {
        if word {
            prev_word_start(&self.text, self.cursor)
        } else {
            prev_grapheme(&self.text, self.cursor)
        }
    }

    /// `text` with line breaks flattened (single line) and cut to what the
    /// length limit leaves after replacing `replaced`.
    fn admit(&self, text: &str, replaced: Range<usize>) -> String {
        let text = if self.single_line {
            flatten_line_breaks(text)
        } else {
            text.to_owned()
        };
        let Some(max) = self.max_length else {
            return text;
        };
        let kept = self.text[..replaced.start].graphemes(true).count()
            + self.text[replaced.end..].graphemes(true).count();
        let room = max.saturating_sub(kept);
        let mut text = text;
        let cut = text
            .grapheme_indices(true)
            .nth(room)
            .map_or(text.len(), |(at, _)| at);
        // In place: the cut-off part is overwritten before the shorter text
        // is handed on.
        let mut tail = text.split_off(cut);
        wipe_string(&mut tail);
        text
    }

    /// Records an edit from `before` to the current state, merging into
    /// the open step when allowed.
    fn record(&mut self, before: Snapshot, kind: EditKind, time: Option<Duration>, close: bool) {
        self.redo.clear();
        let after = self.snapshot();
        if let Some(last) = self.undo.last_mut()
            && last.open
            && last.kind == kind
            && kind != EditKind::Other
            && last.after == before
            && match (last.time, time) {
                (Some(t0), Some(t1)) => t1.saturating_sub(t0) < MERGE_PAUSE,
                _ => false,
            }
        {
            last.after = after;
            last.time = time;
            last.open = !close;
            return;
        }
        if let Some(last) = self.undo.last_mut() {
            last.open = false;
        }
        self.undo.push(Step {
            before,
            after,
            kind,
            time,
            open: kind != EditKind::Other && !close,
        });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
    }

    /// Replaces the selection (or inserts at the cursor) with `text`.
    /// Returns whether the text changed.
    pub fn replace_selection(
        &mut self,
        text: &str,
        kind: EditKind,
        time: Option<Duration>,
    ) -> bool {
        let range = self.selection();
        let mut text = self.admit(text, range.clone());
        if text.is_empty() && range.is_empty() {
            return false;
        }
        let before = self.snapshot();
        let spliced = self.spliced(range.clone(), &text);
        self.replace_text(spliced);
        self.cursor = range.start + text.len();
        self.anchor = self.cursor;
        // A typed space ends the step (it belongs to the word before it).
        let close = kind == EditKind::Typing && text.chars().any(char::is_whitespace);
        wipe_string(&mut text);
        self.record(before, kind, time, close);
        true
    }

    /// Inserts `text` at `pos` (programmatic: one step). The cursor moves
    /// with the text after it.
    pub fn insert(&mut self, pos: usize, text: &str) -> bool {
        let pos = self.snap(pos);
        let mut text = self.admit(text, pos..pos);
        if text.is_empty() {
            return false;
        }
        let before = self.snapshot();
        let spliced = self.spliced(pos..pos, &text);
        self.replace_text(spliced);
        let len = text.len();
        wipe_string(&mut text);
        let shift = |p: usize| if p >= pos { p + len } else { p };
        self.cursor = shift(self.cursor);
        self.anchor = shift(self.anchor);
        self.record(before, EditKind::Other, None, true);
        true
    }

    /// Removes `start..end` (programmatic or a deletion key).
    pub fn remove(
        &mut self,
        start: usize,
        end: usize,
        kind: EditKind,
        time: Option<Duration>,
    ) -> bool {
        let (start, end) = (self.snap(start.min(end)), self.snap(start.max(end)));
        if start >= end {
            return false;
        }
        let before = self.snapshot();
        let spliced = self.spliced(start..end, "");
        self.replace_text(spliced);
        let len = end - start;
        let shift = |p: usize| {
            if p >= end {
                p - len
            } else if p > start {
                start
            } else {
                p
            }
        };
        self.cursor = shift(self.cursor);
        self.anchor = shift(self.anchor);
        self.record(before, kind, time, kind == EditKind::Other);
        true
    }

    /// Backspace: the selection, else one grapheme (or word) before the
    /// cursor.
    pub fn delete_backward(&mut self, word: bool, time: Option<Duration>) -> bool {
        if self.has_selection() {
            let r = self.selection();
            return self.remove(r.start, r.end, EditKind::Other, None);
        }
        let start = self.prev_position(word);
        self.remove(start, self.cursor, EditKind::DeleteBackward, time)
    }

    /// Delete: the selection, else one grapheme (or word) after the cursor.
    pub fn delete_forward(&mut self, word: bool, time: Option<Duration>) -> bool {
        if self.has_selection() {
            let r = self.selection();
            return self.remove(r.start, r.end, EditKind::Other, None);
        }
        let end = self.next_position(word);
        self.remove(self.cursor, end, EditKind::DeleteForward, time)
    }

    /// Undoes the last step; returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(mut step) = self.undo.pop() else {
            return false;
        };
        step.open = false;
        self.restore(&step.before.clone());
        self.redo.push(step);
        true
    }

    /// Redoes the last undone step.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        self.restore(&step.after.clone());
        self.undo.push(step);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Option<Duration> {
        Some(Duration::from_millis(v))
    }

    fn typed(b: &mut EditBuffer, text: &str, time: u64) {
        assert!(b.replace_selection(text, EditKind::Typing, ms(time)));
    }

    #[test]
    fn typing_and_selection_replacement() {
        let mut b = EditBuffer::default();
        typed(&mut b, "h", 0);
        typed(&mut b, "é", 10);
        typed(&mut b, "llo", 20);
        assert_eq!(b.text(), "héllo");
        assert_eq!(b.cursor(), 6);
        b.select(1, 3);
        assert_eq!(b.selected_text(), "é");
        typed(&mut b, "e", 30);
        assert_eq!(b.text(), "hello");
        assert_eq!((b.cursor(), b.anchor()), (2, 2));
    }

    #[test]
    fn positions_snap_to_graphemes() {
        let mut b = EditBuffer::default();
        b.set_text("ae\u{301}b");
        b.move_to(2, false);
        assert_eq!(b.cursor(), 1, "inside e + combining acute: its start");
        assert_eq!(b.next_position(false), 4);
        b.move_to(4, false);
        assert_eq!(b.prev_position(false), 1);
    }

    #[test]
    fn single_line_and_max_length() {
        let mut b = EditBuffer::single_line();
        b.max_length = Some(5);
        b.replace_selection("a\nb\r\nc", EditKind::Other, None);
        assert_eq!(b.text(), "a b c");
        assert!(!b.replace_selection("x", EditKind::Typing, ms(0)), "full");
        assert_eq!(b.text(), "a b c");
        b.select(0, 2);
        // Replacing 2 graphemes leaves room for 2 of "xyz".
        b.replace_selection("xyz", EditKind::Other, None);
        assert_eq!(b.text(), "xyb c");
        // Graphemes, not chars: a flag (two regional indicators) is one.
        let mut b = EditBuffer::single_line();
        b.single_line = false;
        b.max_length = Some(2);
        b.replace_selection("a\u{1F1F5}\u{1F1F1}b", EditKind::Other, None);
        assert_eq!(b.text(), "a\u{1F1F5}\u{1F1F1}");
        // Multi-line keeps line breaks.
        let mut b = EditBuffer::default();
        b.replace_selection("a\nb", EditKind::Other, None);
        assert_eq!(b.text(), "a\nb");
    }

    #[test]
    fn programmatic_text_clears_history() {
        let mut b = EditBuffer::default();
        typed(&mut b, "abc", 0);
        b.select(0, 1);
        b.set_text("new");
        assert_eq!((b.cursor(), b.anchor()), (3, 3));
        assert!(!b.can_undo());
        assert!(!b.can_redo());
    }

    #[test]
    fn typing_merges_until_space_pause_or_move() {
        let mut b = EditBuffer::default();
        for (i, c) in "hello".chars().enumerate() {
            typed(&mut b, &c.to_string(), i as u64 * 100);
        }
        typed(&mut b, " ", 600);
        for (i, c) in "world".chars().enumerate() {
            typed(&mut b, &c.to_string(), 700 + i as u64 * 100);
        }
        assert_eq!(b.text(), "hello world");
        assert!(b.undo());
        assert_eq!(b.text(), "hello ", "the word after the space is one step");
        assert!(b.undo());
        assert_eq!(b.text(), "", "the word with its space is one step");
        assert!(!b.undo());
        assert!(b.redo());
        assert_eq!(b.text(), "hello ");
        assert!(b.redo());
        assert_eq!(b.text(), "hello world");
        assert_eq!(b.cursor(), 11);

        // A pause of 1 s or more starts a new step.
        let mut b = EditBuffer::default();
        typed(&mut b, "a", 0);
        typed(&mut b, "b", 999);
        typed(&mut b, "c", 1999);
        b.undo();
        assert_eq!(b.text(), "ab");
        b.undo();
        assert_eq!(b.text(), "");

        // A cursor move starts a new step.
        let mut b = EditBuffer::default();
        typed(&mut b, "ab", 0);
        b.move_to(1, false);
        typed(&mut b, "x", 10);
        assert_eq!(b.text(), "axb");
        b.undo();
        assert_eq!(b.text(), "ab");
        assert_eq!(b.cursor(), 1, "undo restores the cursor");
    }

    #[test]
    fn deletions_merge_by_kind() {
        let mut b = EditBuffer::default();
        b.set_text("abcdef");
        b.move_to(4, false);
        assert!(b.delete_backward(false, ms(0)));
        assert!(b.delete_backward(false, ms(50)));
        assert_eq!(b.text(), "abef");
        assert!(b.delete_forward(false, ms(100)));
        assert_eq!(b.text(), "abf");
        b.undo();
        assert_eq!(
            b.text(),
            "abef",
            "deletes and backspaces are separate steps"
        );
        b.undo();
        assert_eq!(b.text(), "abcdef");
        assert_eq!(b.cursor(), 4);
        // Word deletion.
        let mut b = EditBuffer::default();
        b.set_text("one two three");
        assert!(b.delete_backward(true, ms(0)));
        assert_eq!(b.text(), "one two ");
        b.move_to(0, false);
        assert!(b.delete_forward(true, ms(0)));
        assert_eq!(b.text(), " two ");
        // Selection deletion.
        b.select(1, 4);
        assert!(b.delete_forward(false, ms(0)));
        assert_eq!(b.text(), "  ");
        // Nothing to delete.
        b.move_to(0, false);
        assert!(!b.delete_backward(false, ms(0)));
    }

    #[test]
    fn undo_limit_and_redo_cleared_by_edit() {
        let mut b = EditBuffer::default();
        for i in 0..(UNDO_LIMIT + 20) {
            b.insert(b.text().len(), "x");
            let _ = i;
        }
        let mut n = 0;
        while b.undo() {
            n += 1;
        }
        assert_eq!(n, UNDO_LIMIT);
        assert_eq!(b.text().len(), 20, "the oldest steps were dropped");
        b.redo();
        assert!(b.can_redo());
        typed(&mut b, "y", 0);
        assert!(!b.can_redo(), "a new edit clears redo");
    }

    #[test]
    fn programmatic_insert_and_remove_shift_the_cursor() {
        let mut b = EditBuffer::default();
        b.set_text("abc");
        b.select(1, 2);
        b.insert(0, "xx");
        assert_eq!(b.text(), "xxabc");
        assert_eq!(b.selection(), 3..4);
        b.remove(0, 3, EditKind::Other, None);
        assert_eq!(b.text(), "bc");
        assert_eq!(b.selection(), 0..1);
        b.undo();
        assert_eq!(b.text(), "xxabc");
        assert_eq!(b.selection(), 3..4);
    }

    #[test]
    fn word_and_line_selection() {
        let mut b = EditBuffer::default();
        b.set_text("one two\nthree four");
        b.select_word_at(5);
        assert_eq!(b.selected_text(), "two");
        b.select_line_at(10);
        assert_eq!(b.selected_text(), "three four");
        b.deselect();
        assert!(!b.has_selection());
        b.select_all();
        assert_eq!(b.selected_text(), "one two\nthree four");
    }

    #[test]
    fn wiping_overwrites_the_whole_allocation() {
        let mut bytes = Vec::with_capacity(32);
        bytes.extend_from_slice(b"hunter2");
        let (capacity, start) = (bytes.capacity(), bytes.as_ptr());
        zero_allocation(&mut bytes);
        assert_eq!(bytes.len(), capacity, "the whole allocation");
        assert_eq!(bytes.as_ptr(), start, "the same allocation");
        assert!(bytes.iter().all(|&byte| byte == 0));
        wipe_bytes(&mut bytes);
        assert!(bytes.is_empty());
        let mut text = String::from("password");
        wipe_string(&mut text);
        assert!(text.is_empty());
    }

    #[test]
    fn debug_output_never_holds_the_text() {
        let mut b = EditBuffer::single_line();
        typed(&mut b, "hunter2", 0);
        b.undo();
        b.redo();
        let printed = format!("{b:?} {:?}", b.snapshot());
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(printed.contains("len: 7"), "{printed}");
    }

    #[test]
    fn taking_the_text_empties_the_buffer_and_its_history() {
        let mut b = EditBuffer::single_line();
        typed(&mut b, "se", 0);
        typed(&mut b, "cret", 2000);
        assert!(b.can_undo());
        let text = b.take_text();
        assert_eq!(text, "secret");
        assert_eq!(b.text(), "");
        assert_eq!((b.cursor(), b.anchor()), (0, 0));
        assert!(!b.can_undo() && !b.can_redo());
    }

    #[test]
    fn edits_do_not_change_behaviour_by_copying() {
        let mut b = EditBuffer::single_line();
        b.max_length = Some(4);
        typed(&mut b, "ab\ncdef", 0);
        assert_eq!(b.text(), "ab c");
        assert!(!b.insert(0, "x"), "no room left");
        assert_eq!(b.text(), "ab c");
        assert!(b.remove(1, 3, EditKind::Other, None));
        assert_eq!(b.text(), "ac");
        assert!(b.insert(1, "\r\nz"));
        assert_eq!(b.text(), "a zc");
        assert!(b.undo());
        assert_eq!(b.text(), "ac");
        assert_eq!(flatten_line_breaks("a\r\nb\rc\nd"), "a b c d");
    }
}
