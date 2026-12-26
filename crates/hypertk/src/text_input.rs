//! HyperTK, no upstream counterpart: `TextInput`, the editable text field
//! (QML `TextInput`, and `TextEdit` with `multiline`). Group D (tk-text).
//!
//! # Text and positions
//!
//! `text` is UTF-8; every position (`cursor_position`, `selection_start`,
//! `selection_end`, the arguments of the methods) is a byte offset at a
//! grapheme boundary (`unicode-segmentation`; a position inside a grapheme
//! is moved to its start). Single-line fields turn inserted line breaks
//! into spaces; `max_length` (graphemes) truncates insertions.
//! Programmatic `text.set` puts the cursor at the end and clears the
//! selection and the undo history (QML).
//!
//! # Display
//!
//! The text is laid out like `Text` (font props, alignment; `multiline`:
//! `wrap_mode` within the width; single line: no wrapping, scrolled
//! horizontally so the cursor stays visible, `clip` on by default). Echo
//! modes: `Normal`; `Password`: every grapheme shown as `password_character`
//! (default U+25CF), the last typed one shown for `password_mask_delay`
//! when set (Qt's `passwordMaskDelay`); `NoEcho`: nothing;
//! `PasswordEchoOnEdit`: shown while editing (active focus), masked
//! otherwise. Selection rectangles (`selection_color`) under the text,
//! selected glyphs in `selected_text_color`; the caret a `cursor_width`
//! wide rectangle in `color` at `TextLayout::cursor_rect`, blinking 500 ms
//! on, 500 ms off while the field has active focus and is not read-only
//! (restarted visible on every edit or move), on a `crate::Timer`.
//! `placeholder_text` in `placeholder_color` while the text is empty.
//!
//! # Keyboard (while it has active focus, through `Item::on_key`)
//!
//! Text: `KeyEvent::text` is inserted (replacing the selection) unless
//! `read_only`; keys whose event is `composing` insert nothing. Moves (with
//! Shift: extend the selection; without: collapse it, Left/Right to the
//! selection's edge): Left/Right by grapheme (visual order is logical
//! order in batch 2), Ctrl+Left/Right by word (`unicode-segmentation` word
//! boundaries, skipping whitespace: Qt's behaviour), Home/End to the line's
//! start/end (single line: the text's), Ctrl+Home/End to the text's,
//! Up/Down by line at the same x (multi-line; single line: start/end),
//! PageUp/PageDown by the visible height (multi-line). Edits: Backspace
//! and Delete remove the selection or one grapheme (Ctrl: one word);
//! Ctrl+A selects all; Ctrl+C / Ctrl+Insert copy, Ctrl+X / Shift+Delete
//! cut, Ctrl+V / Shift+Insert paste (the clipboard's text, line breaks
//! replaced in single-line fields); Ctrl+Z undo, Ctrl+Shift+Z / Ctrl+Y redo;
//! Return and KP_Enter emit `accepted` (single line) or insert `\n`
//! (multi-line; Ctrl+Return emits `accepted`). Tab, Shift+Tab and Escape
//! are not accepted (focus navigation and shortcuts get them), nor are
//! keys with Alt or Logo. Copy and cut do nothing in password modes.
//!
//! # Pointer (a `crate::handlers::Handler` on the item)
//!
//! Mouse, touchpad, stylus: a primary press places the cursor
//! (`TextLayout::hit_test`) and takes focus (`force_active_focus`);
//! dragging selects (`select_by_mouse`, default true); a double click
//! selects the word, a triple click the line (paragraph); Shift+press
//! extends the selection; a middle press (`Button::Tertiary`) pastes the
//! primary selection at the pressed position (unless `read_only`).
//! Touch: a tap places the cursor and takes focus; a long press selects
//! the word; dragging is left to an enclosing flickable (Android). The
//! handler answers `Exclusive` once a mouse selection drag starts.
//! Hovering shows `CursorShape::Text` (an internal hover handler).
//!
//! # Selections
//!
//! Every non-empty selection made by the user is offered as the primary
//! selection (`Clipboard::set_text(SelectionKind::Primary, ...)`, not in
//! password modes); losing active focus keeps the selection when
//! `persistent_selection`, else clears it (QML).
//!
//! # Undo
//!
//! A stack of at most 100 edits; consecutive typed insertions without
//! cursor moves merge into one step until a space or a pause of 1 s;
//! deletions merge the same way; paste, cut and replace are one step each.
//! Undo restores text, cursor and selection; a new edit clears the redo
//! stack.
//!
//! # Accessibility
//!
//! Semantics: role `TextInput`, `MultilineTextInput` or `PasswordInput`;
//! the text as `TextContent` with the selection (not for passwords),
//! `placeholder`, `READ_ONLY`, `FOCUSABLE`; it handles the `SetValue`,
//! `SetTextSelection` and `ReplaceSelectedText` requests from
//! `Accessible::action`.
//!
//! # Secrets
//!
//! A password field's text leaves it through [`TextInput::take_text`]: a
//! [`SecretText`] (overwritten when dropped, never printed) taken out of the
//! edit buffer without a copy; the field is emptied and its undo and redo
//! history overwritten. While the text is typed every copy the field owns is
//! overwritten before its memory is given back: the edit buffer's text (each
//! edit builds the new text in a new allocation, and dropping the field
//! overwrites the last one), the undo and redo snapshots, the admitted
//! insertions and the displayed text. Out of the
//! field's reach: the values the `text` prop held before (the prop frees a
//! replaced value as it is), clones readers make with `text.get()` (read a
//! password with `text.with`), the glyph runs of a shown password, and the
//! input method's and clipboard's copies (copy and cut do nothing in password
//! modes).
//!
//! # Input methods
//!
//! `zwp_text_input_v3` (vendored) is batch 6: `input_method_hints` is kept
//! for it and does nothing in batch 2.

mod buffer;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_a11y::{Action, Actions, Role, States, TextContent, TextSelection};
use hypertk_core::geom::{Color, CornerRadii, Point, Rect};
use hypertk_input::{
    Button, CursorShape, DeviceClass, DeviceSet, KeyEvent, KeyState, Keysym, MotionAction,
    SelectionKind, Transfer, ViewConfiguration,
};
use hypertk_scene::{ClipNode, Fill, NodeId, NodeKind, RectNode, TextNode};
use hypertk_text::{
    Align, Family, ParagraphStyle, RichText, Shaper, TextLayout, TextStyle, Weight, Wrap,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::App;
use crate::elements::{HAlign, VAlign};
use crate::handlers::{Handler, HoverHandler, PointerEvent, Response};
use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, Signal, batch, untracked};
use crate::semantics::Semantics;
use crate::timer::Timer;

use buffer::{EditBuffer, EditKind, wipe_string};

/// The caret blinks this long on and this long off (Qt's default
/// `cursorFlashTime` of 1000 ms per cycle).
const BLINK_HALF_PERIOD: Duration = Duration::from_millis(500);

/// How the text is shown (QML `echoMode`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum EchoMode {
    /// As typed.
    #[default]
    Normal,
    /// Masked.
    Password,
    /// Nothing shown.
    NoEcho,
    /// Shown while editing, masked otherwise.
    PasswordEchoOnEdit,
}

/// A field's text taken out by [`TextInput::take_text`] (a password, a PIN):
/// its buffer is overwritten when dropped; `Debug` and `Display` print
/// `SecretText(..)` only; neither `Clone` nor comparable. Hand it on without
/// a copy with [`SecretText::into_string`] (`hypertk_dbus::Secret::new` takes
/// that `String` without copying it either).
pub struct SecretText {
    text: String,
}

impl SecretText {
    /// The text, for the one place that must use it.
    pub fn expose(&self) -> &str {
        &self.text
    }

    /// The length in bytes.
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The buffer itself, moved out (no copy): the caller takes over clearing
    /// it.
    pub fn into_string(mut self) -> String {
        std::mem::take(&mut self.text)
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        wipe_string(&mut self.text);
    }
}

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(..)")
    }
}

impl std::fmt::Display for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(..)")
    }
}

/// How a cursor move treats the selection.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SelectionMode {
    /// Collapse the selection at the new position.
    #[default]
    Move,
    /// Keep the anchor, move the other end (QML `TextInput.SelectCharacters`).
    Extend,
}

/// Hints for input methods (QML `inputMethodHints`; batch 6).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct InputMethodHints(pub u32);

impl InputMethodHints {
    /// None.
    pub const NONE: InputMethodHints = InputMethodHints(0);
    /// No automatic capitalisation.
    pub const NO_AUTO_UPPERCASE: InputMethodHints = InputMethodHints(1);
    /// No predictive text.
    pub const NO_PREDICTIVE_TEXT: InputMethodHints = InputMethodHints(2);
    /// Sensitive data (passwords).
    pub const SENSITIVE_DATA: InputMethodHints = InputMethodHints(4);
    /// Digits only.
    pub const DIGITS_ONLY: InputMethodHints = InputMethodHints(8);
}

/// The props of a [`TextInput`].
pub struct TextInputData {
    /// The item.
    pub item: Item,
    /// The text.
    pub text: Prop<String>,
    /// Text colour (default black).
    pub color: Prop<Color>,
    /// Selection background (default `#3399ff`).
    pub selection_color: Prop<Color>,
    /// Selected text colour (default white).
    pub selected_text_color: Prop<Color>,
    /// Shown while empty.
    pub placeholder_text: Prop<String>,
    /// Placeholder colour (default `#808080`).
    pub placeholder_color: Prop<Color>,
    /// Font families (default `[SansSerif]`).
    pub font_families: Prop<Vec<Family>>,
    /// Pixel size (default 14).
    pub font_size: Prop<f32>,
    /// Weight.
    pub font_weight: Prop<Weight>,
    /// Horizontal alignment.
    pub horizontal_alignment: Prop<HAlign>,
    /// Vertical alignment.
    pub vertical_alignment: Prop<VAlign>,
    /// Several lines (QML `TextEdit`; default false).
    pub multiline: Prop<bool>,
    /// Wrapping of multi-line fields (default `Word`).
    pub wrap_mode: Prop<Wrap>,
    /// Echo mode.
    pub echo_mode: Prop<EchoMode>,
    /// The mask character (default `'●'`, U+25CF).
    pub password_character: Prop<char>,
    /// Show the last typed character for this long (default `None`).
    pub password_mask_delay: Prop<Option<Duration>>,
    /// No editing (default false; selecting and copying still work).
    pub read_only: Prop<bool>,
    /// At most this many graphemes (default `None`).
    pub max_length: Prop<Option<usize>>,
    /// Select with the mouse (default true).
    pub select_by_mouse: Prop<bool>,
    /// Keep the selection without focus (default false).
    pub persistent_selection: Prop<bool>,
    /// The caret's width in px (default 2).
    pub cursor_width: Prop<f32>,
    /// The cursor (byte offset; writing it moves the cursor and collapses
    /// the selection).
    pub cursor_position: Prop<usize>,
    /// Hints for input methods (batch 6).
    pub input_method_hints: Prop<InputMethodHints>,
    /// The selection's start (read-only).
    pub selection_start: Memo<usize>,
    /// The selection's end (read-only).
    pub selection_end: Memo<usize>,
    /// The selected text (read-only; empty in password modes).
    pub selected_text: Memo<String>,
    /// The caret's rectangle in item coordinates (read-only).
    pub cursor_rectangle: Memo<Rect>,
    /// Whether undo is possible (read-only).
    pub can_undo: Memo<bool>,
    /// Whether redo is possible (read-only).
    pub can_redo: Memo<bool>,
    /// Return pressed (single line) or Ctrl+Return (multi-line).
    pub accepted: Signal<()>,
    /// Return pressed or focus lost after the text changed (QML
    /// `editingFinished`).
    pub editing_finished: Signal<()>,
    /// The user changed the text (not emitted for `text.set`).
    pub text_edited: Signal<()>,
    state: State,
}

element_handle! {
    /// An editable text field (QML `TextInput`; `TextEdit` with
    /// `multiline`).
    TextInput => TextInputData
}

/// The private state of a text field.
struct State {
    buffer: RefCell<EditBuffer>,
    /// The selection anchor as a prop (the memos read it).
    anchor: Prop<usize>,
    undo_available: Prop<bool>,
    redo_available: Prop<bool>,
    /// The caret's blink phase.
    caret_on: Prop<bool>,
    /// A password field shows the grapheme typed last at this offset.
    reveal: Prop<Option<usize>>,
    /// What is drawn (masks applied) and the layouts.
    display: Memo<Rc<DisplayText>>,
    layout: Memo<Rc<TextLayout>>,
    natural: Memo<Rc<TextLayout>>,
    placeholder_layout: Memo<Rc<TextLayout>>,
    /// The height of one line of the font (caret and empty fields).
    line_height: Memo<f32>,
    /// The single-line horizontal scroll.
    scroll: Memo<f32>,
    blink: RefCell<Option<Timer>>,
    mask_timer: RefCell<Option<Timer>>,
    paste: RefCell<Option<Transfer>>,
    /// The text changed since focus came or `editing_finished` was emitted.
    edited: Cell<bool>,
    hover: RefCell<Option<HoverHandler>>,
    /// The pointer handler attached to the item.
    pointer: RefCell<Option<Rc<TextInputPointer>>>,
}

/// The displayed text and its mapping to the real text's offsets.
#[derive(Clone, PartialEq, Debug, Default)]
struct DisplayText {
    text: String,
    /// (text offset, display offset) at every grapheme boundary of a
    /// masked text; `None` when the display is the text itself.
    map: Option<Vec<(usize, usize)>>,
}

impl Drop for DisplayText {
    fn drop(&mut self) {
        // A password shown while editing, or its revealed grapheme.
        wipe_string(&mut self.text);
    }
}

impl DisplayText {
    fn plain(text: &str) -> DisplayText {
        DisplayText {
            text: text.to_owned(),
            map: None,
        }
    }

    /// Every grapheme as `mask`, except the one starting at `reveal`.
    fn masked(text: &str, mask: char, reveal: Option<usize>) -> DisplayText {
        let mut out = String::new();
        let mut map = vec![(0, 0)];
        for (start, g) in text.grapheme_indices(true) {
            if Some(start) == reveal {
                out.push_str(g);
            } else {
                out.push(mask);
            }
            map.push((start + g.len(), out.len()));
        }
        DisplayText {
            text: out,
            map: Some(map),
        }
    }

    /// Nothing shown: every offset maps to 0.
    fn hidden(text: &str) -> DisplayText {
        DisplayText {
            text: String::new(),
            map: Some(vec![(0, 0), (text.len(), 0)]),
        }
    }

    fn to_display(&self, pos: usize) -> usize {
        match &self.map {
            None => pos.min(self.text.len()),
            Some(map) => map
                .iter()
                .rev()
                .find(|(t, _)| *t <= pos)
                .map_or(0, |(_, d)| *d),
        }
    }

    fn to_text(&self, pos: usize) -> usize {
        match &self.map {
            None => pos,
            Some(map) => map
                .iter()
                .find(|(_, d)| *d >= pos)
                .or(map.last())
                .map_or(0, |(t, _)| *t),
        }
    }
}

thread_local! {
    /// The shaper of every text field's layouts on this thread.
    static SHAPER: RefCell<Shaper> = RefCell::new(Shaper::new());
    /// Selections when there is no app (headless use and tests):
    /// clipboard and primary.
    static LOCAL_SELECTIONS: RefCell<[Option<String>; 2]> = const { RefCell::new([None, None]) };
}

fn kind_index(kind: SelectionKind) -> usize {
    match kind {
        SelectionKind::Clipboard => 0,
        SelectionKind::Primary => 1,
    }
}

/// Puts text on a selection (the app's clipboard, else a thread-local
/// one).
fn set_selection_text(kind: SelectionKind, text: &str) {
    match App::current() {
        Some(app) => {
            app.clipboard().set_text(kind, text);
        }
        None => LOCAL_SELECTIONS.with(|s| s.borrow_mut()[kind_index(kind)] = Some(text.to_owned())),
    }
}

/// Reads a selection's text: through the app's clipboard (asynchronous;
/// the returned transfer must be kept), else at once from the
/// thread-local selections.
fn receive_selection_text(
    kind: SelectionKind,
    done: impl FnOnce(Option<String>) + 'static,
) -> Option<Transfer> {
    match App::current() {
        Some(app) => Some(app.clipboard().receive_text(kind, done)),
        None => {
            let text = LOCAL_SELECTIONS.with(|s| s.borrow()[kind_index(kind)].clone());
            done(text);
            None
        }
    }
}

/// Lays out `text` with the thread's fonts.
fn layout_text(text: &str, style: &TextStyle, paragraph: &ParagraphStyle) -> TextLayout {
    let Some(fonts) = crate::elements::font_db() else {
        return TextLayout::default();
    };
    let fonts = fonts.borrow();
    SHAPER.with(|shaper| {
        hypertk_text::layout(
            &fonts,
            &mut shaper.borrow_mut(),
            &RichText::plain(text),
            style,
            paragraph,
        )
    })
}

fn align_of(h: HAlign) -> Align {
    match h {
        HAlign::Start => Align::Start,
        HAlign::Left => Align::Left,
        HAlign::Right => Align::Right,
        HAlign::Center => Align::Center,
        HAlign::Justify => Align::Justify,
    }
}

/// Whether a key event is a press or a repeat.
fn is_press(event: &KeyEvent) -> bool {
    matches!(event.state, KeyState::Pressed | KeyState::Repeated)
}

impl TextInput {
    /// An empty single-line field (`active_focus_on_tab` true).
    pub fn new() -> TextInput {
        let item = Item::new();
        let text = Prop::new(String::new());
        let echo_mode = Prop::new(EchoMode::Normal);
        let password_character = Prop::new('\u{25CF}');
        let font_families = Prop::new(vec![Family::SansSerif]);
        let font_size = Prop::new(14.0f32);
        let font_weight = Prop::new(Weight::NORMAL);
        let horizontal_alignment = Prop::new(HAlign::Start);
        let multiline = Prop::new(false);
        let wrap_mode = Prop::new(Wrap::Word);
        let cursor_width = Prop::new(2.0f32);
        let cursor_position = Prop::new(0usize);
        let placeholder_text = Prop::new(String::new());
        let anchor = Prop::new(0usize);
        let undo_available = Prop::new(false);
        let redo_available = Prop::new(false);
        let reveal: Prop<Option<usize>> = Prop::new(None);
        let active_focus = item.active_focus();

        let style = {
            let (families, size, weight) = (
                font_families.clone(),
                font_size.clone(),
                font_weight.clone(),
            );
            move || TextStyle {
                families: families.get(),
                size: size.get(),
                weight: weight.get(),
                ..TextStyle::default()
            }
        };
        let style = Rc::new(style);

        let display = {
            let (text, echo, mask, reveal, focus) = (
                text.clone(),
                echo_mode.clone(),
                password_character.clone(),
                reveal.clone(),
                active_focus.clone(),
            );
            Memo::new(move || {
                let (echo, mask, reveal) = (echo.get(), mask.get(), reveal.get());
                let focused = echo == EchoMode::PasswordEchoOnEdit && focus.get();
                // Read in place: a clone of a password would be freed as it is.
                Rc::new(text.with(|text| match echo {
                    EchoMode::Normal => DisplayText::plain(text),
                    EchoMode::NoEcho => DisplayText::hidden(text),
                    EchoMode::Password => DisplayText::masked(text, mask, reveal),
                    EchoMode::PasswordEchoOnEdit => {
                        if focused {
                            DisplayText::plain(text)
                        } else {
                            DisplayText::masked(text, mask, None)
                        }
                    }
                }))
            })
        };
        let natural = {
            let (display, style, align) =
                (display.clone(), style.clone(), horizontal_alignment.clone());
            Memo::new(move || {
                let paragraph = ParagraphStyle {
                    align: align_of(align.get()),
                    ..ParagraphStyle::default()
                };
                Rc::new(layout_text(&display.get().text, &style(), &paragraph))
            })
        };
        let layout = {
            let (display, style, align, multiline, wrap, natural, width) = (
                display.clone(),
                style.clone(),
                horizontal_alignment.clone(),
                multiline.clone(),
                wrap_mode.clone(),
                natural.clone(),
                item.width.clone(),
            );
            Memo::new(move || {
                if !multiline.get() {
                    return natural.get();
                }
                let width = width.get();
                let paragraph = ParagraphStyle {
                    max_width: (width > 0.0).then_some(width),
                    wrap: wrap.get(),
                    align: align_of(align.get()),
                    ..ParagraphStyle::default()
                };
                Rc::new(layout_text(&display.get().text, &style(), &paragraph))
            })
        };
        let placeholder_layout = {
            let (placeholder, style, align, multiline, wrap, width) = (
                placeholder_text.clone(),
                style.clone(),
                horizontal_alignment.clone(),
                multiline.clone(),
                wrap_mode.clone(),
                item.width.clone(),
            );
            Memo::new(move || {
                let text = placeholder.get();
                if text.is_empty() {
                    return Rc::new(TextLayout::default());
                }
                let width = width.get();
                let paragraph = ParagraphStyle {
                    max_width: (multiline.get() && width > 0.0).then_some(width),
                    wrap: if multiline.get() {
                        wrap.get()
                    } else {
                        Wrap::NoWrap
                    },
                    align: align_of(align.get()),
                    ..ParagraphStyle::default()
                };
                Rc::new(layout_text(&text, &style(), &paragraph))
            })
        };
        let line_height = {
            let style = style.clone();
            Memo::new(move || {
                let l = layout_text("x", &style(), &ParagraphStyle::default());
                let h = l.size.height;
                if h > 0.0 { h } else { style().size * 1.2 }
            })
        };
        let scroll_last = Rc::new(Cell::new(0.0f32));
        let scroll = {
            let (natural, multiline, width, cursor, cw, display, last) = (
                natural.clone(),
                multiline.clone(),
                item.width.clone(),
                cursor_position.clone(),
                cursor_width.clone(),
                display.clone(),
                scroll_last.clone(),
            );
            Memo::new(move || {
                if multiline.get() {
                    last.set(0.0);
                    return 0.0;
                }
                let layout = natural.get();
                let w = width.get();
                let cw = cw.get();
                let content = layout.size.width + cw;
                if content <= w {
                    last.set(0.0);
                    return 0.0;
                }
                let x = layout.cursor_rect(display.get().to_display(cursor.get())).x;
                let mut s = last.get();
                if x - s < 0.0 {
                    s = x;
                }
                if x + cw - s > w {
                    s = x + cw - w;
                }
                let s = s.clamp(0.0, (content - w).max(0.0));
                last.set(s);
                s
            })
        };

        let selection_start = {
            let (c, a) = (cursor_position.clone(), anchor.clone());
            Memo::new(move || c.get().min(a.get()))
        };
        let selection_end = {
            let (c, a) = (cursor_position.clone(), anchor.clone());
            Memo::new(move || c.get().max(a.get()))
        };
        let selected_text = {
            let (text, s, e, echo) = (
                text.clone(),
                selection_start.clone(),
                selection_end.clone(),
                echo_mode.clone(),
            );
            Memo::new(move || {
                if echo.get() != EchoMode::Normal {
                    return String::new();
                }
                let (s, e) = (s.get(), e.get());
                text.with(|t| t.get(s..e).map(str::to_owned).unwrap_or_default())
            })
        };
        let can_undo = undo_available.read_only();
        let can_redo = redo_available.read_only();

        let data = Rc::new_cyclic(|weak: &Weak<TextInputData>| {
            let cursor_rectangle = {
                let weak = weak.clone();
                let (cursor, layout, scroll) =
                    (cursor_position.clone(), layout.clone(), scroll.clone());
                let (width, height, cw) = (
                    item.width.clone(),
                    item.height.clone(),
                    cursor_width.clone(),
                );
                let (halign, multiline) = (horizontal_alignment.clone(), multiline.clone());
                Memo::new(move || {
                    // Everything position_to_rectangle reads untracked.
                    let _ = (
                        layout.get(),
                        scroll.get(),
                        width.get(),
                        height.get(),
                        cw.get(),
                        halign.get(),
                        multiline.get(),
                    );
                    let pos = cursor.get();
                    weak.upgrade().map_or(Rect::ZERO, |d| {
                        let _ = d.vertical_alignment.get();
                        d.position_to_rectangle(pos)
                    })
                })
            };
            TextInputData {
                item: item.clone(),
                text,
                color: Prop::new(Color::BLACK),
                selection_color: Prop::new(Color::from_rgba8(0x33, 0x99, 0xff, 0xff)),
                selected_text_color: Prop::new(Color::WHITE),
                placeholder_text,
                placeholder_color: Prop::new(Color::from_rgba8(0x80, 0x80, 0x80, 0xff)),
                font_families,
                font_size,
                font_weight,
                horizontal_alignment,
                vertical_alignment: Prop::new(VAlign::Top),
                multiline,
                wrap_mode,
                echo_mode,
                password_character,
                password_mask_delay: Prop::new(None),
                read_only: Prop::new(false),
                max_length: Prop::new(None),
                select_by_mouse: Prop::new(true),
                persistent_selection: Prop::new(false),
                cursor_width,
                cursor_position,
                input_method_hints: Prop::new(InputMethodHints::NONE),
                selection_start,
                selection_end,
                selected_text,
                cursor_rectangle,
                can_undo,
                can_redo,
                accepted: Signal::new(),
                editing_finished: Signal::new(),
                text_edited: Signal::new(),
                state: State {
                    buffer: RefCell::new(EditBuffer::single_line()),
                    anchor,
                    undo_available,
                    redo_available,
                    caret_on: Prop::new(true),
                    reveal,
                    display,
                    layout,
                    natural,
                    placeholder_layout,
                    line_height,
                    scroll,
                    blink: RefCell::new(None),
                    mask_timer: RefCell::new(None),
                    paste: RefCell::new(None),
                    edited: Cell::new(false),
                    hover: RefCell::new(None),
                    pointer: RefCell::new(None),
                },
            }
        });
        TextInputData::wire(&data);
        TextInput(data)
    }

    /// Selects `start..end` (the cursor at `end`).
    pub fn select(&self, start: usize, end: usize) {
        self.0.operate(|b| b.select(start, end));
    }

    /// Selects everything.
    pub fn select_all(&self) {
        self.0.operate(|b| b.select_all());
    }

    /// Selects the word at the cursor.
    pub fn select_word(&self) {
        self.0.operate(|b| b.select_word_at(b.cursor()));
    }

    /// Clears the selection (the cursor stays).
    pub fn deselect(&self) {
        self.0.operate(|b| b.deselect());
    }

    /// Moves the cursor to `position`, collapsing or extending the
    /// selection (QML `moveCursorSelection`).
    pub fn move_cursor_selection(&self, position: usize, mode: SelectionMode) {
        self.0
            .operate(|b| b.move_to(position, mode == SelectionMode::Extend));
    }

    /// Inserts `text` at `position` (an edit: undoable, `text_edited`).
    pub fn insert(&self, position: usize, text: &str) {
        let changed = self.0.operate(|b| b.insert(position, text));
        self.0.edited(changed);
    }

    /// Removes `start..end` (an edit).
    pub fn remove(&self, start: usize, end: usize) {
        let changed = self
            .0
            .operate(|b| b.remove(start, end, EditKind::Other, None));
        self.0.edited(changed);
    }

    /// Copies the selection to the clipboard.
    pub fn copy(&self) {
        self.0.copy();
    }

    /// Cuts the selection to the clipboard.
    pub fn cut(&self) {
        self.0.cut();
    }

    /// Pastes the clipboard's text (asynchronously: it arrives through the
    /// loop).
    pub fn paste(&self) {
        TextInputData::paste_from(&self.0, SelectionKind::Clipboard, None);
    }

    /// Undoes the last edit (nothing while `read_only`).
    pub fn undo(&self) {
        if self.0.read_only.get_untracked() {
            return;
        }
        let changed = self.0.operate(|b| b.undo());
        self.0.edited(changed);
    }

    /// Redoes the last undone edit (nothing while `read_only`).
    pub fn redo(&self) {
        if self.0.read_only.get_untracked() {
            return;
        }
        let changed = self.0.operate(|b| b.redo());
        self.0.edited(changed);
    }

    /// The position at `point` (item coordinates; QML `positionAt`).
    pub fn position_at(&self, point: Point) -> usize {
        self.0.position_at(point)
    }

    /// The caret rectangle at `position` (QML `positionToRectangle`).
    pub fn position_to_rectangle(&self, position: usize) -> Rect {
        self.0.position_to_rectangle(position)
    }

    /// Takes the text out as a [`SecretText`] (a password leaving its
    /// field): the edit buffer's text is moved into it without a copy, the
    /// undo and redo history is overwritten and dropped, and the field is
    /// empty afterwards (`text` "", the cursor at 0; not an edit: no
    /// `text_edited`). See "Secrets" in the module documentation for the
    /// copies out of the field's reach.
    pub fn take_text(&self) -> SecretText {
        self.0.sync_text_from_prop();
        let text = self.0.state.buffer.borrow_mut().take_text();
        batch(|| {
            self.0.state.reveal.set(None);
            self.0.publish();
        });
        SecretText { text }
    }
}

impl Default for TextInput {
    fn default() -> Self {
        TextInput::new()
    }
}

/// The pointer handler of a text field.
struct PointerState {
    /// The press being handled: (device, start offset, anchor of the
    /// selection unit at the press).
    press: Option<Press>,
    /// For multi-click: the last press's time, position and count.
    last_click: Option<(Duration, Point, u32)>,
}

#[derive(Clone, Copy)]
struct Press {
    device: DeviceClass,
    position: Point,
    down_time: Duration,
    /// A mouse selection drag started (answered `Exclusive`).
    dragging: bool,
    /// The press selected words or lines: the unit's range at the press.
    unit: Option<(usize, usize)>,
    /// A touch press moved past the slop (left to a flickable).
    moved: bool,
    /// The long press fired.
    long_pressed: bool,
}

struct TextInputPointer {
    data: Weak<TextInputData>,
    state: RefCell<PointerState>,
}

impl TextInputPointer {
    fn config(&self, data: &TextInputData) -> ViewConfiguration {
        untracked(|| data.item.window())
            .map(|w| ViewConfiguration::new(w.dp().get_untracked()))
            .unwrap_or_default()
    }
}

impl Handler for TextInputPointer {
    fn devices(&self) -> DeviceSet {
        DeviceSet::ALL
    }

    fn is_enabled(&self) -> bool {
        self.data
            .upgrade()
            .is_some_and(|d| d.item.enabled.get_untracked())
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        let Some(data) = self.data.upgrade() else {
            return Response::Ignore;
        };
        let motion = event.motion;
        let touch = motion.device == DeviceClass::TouchScreen;
        let config = self.config(&data);
        match motion.action {
            MotionAction::Down | MotionAction::ButtonPress => {
                let button = motion.action_button.unwrap_or(Button::Primary);
                if button == Button::Tertiary && !touch {
                    // Middle click: paste the primary selection there.
                    if !data.read_only.get_untracked() {
                        let pos = data.position_at(event.position);
                        TextInputData::paste_from(&data, SelectionKind::Primary, Some(pos));
                    }
                    return Response::Take;
                }
                if button != Button::Primary || motion.action == MotionAction::ButtonPress {
                    return Response::Ignore;
                }
                let mut st = self.state.borrow_mut();
                let count = match st.last_click {
                    Some((t, p, n))
                        if !touch
                            && motion.time.saturating_sub(t) <= config.double_tap_timeout
                            && (p - event.position).x.hypot((p - event.position).y)
                                <= config.double_tap_slop =>
                    {
                        if n >= 3 {
                            1
                        } else {
                            n + 1
                        }
                    }
                    _ => 1,
                };
                st.last_click = Some((motion.time, event.position, count));
                st.press = Some(Press {
                    device: motion.device,
                    position: event.position,
                    down_time: motion.down_time,
                    dragging: false,
                    unit: None,
                    moved: false,
                    long_pressed: false,
                });
                drop(st);
                if touch {
                    // A tap decides on release; dragging belongs to an
                    // enclosing flickable (Android).
                    return Response::Take;
                }
                let pos = data.position_at(event.position);
                let shift = motion.modifiers.shift();
                data.item.force_active_focus();
                match count {
                    2 => {
                        data.operate(|b| b.select_word_at(pos));
                        let r = data.state.buffer.borrow().selection();
                        if let Some(p) = self.state.borrow_mut().press.as_mut() {
                            p.unit = Some((r.start, r.end));
                        }
                        data.offer_primary();
                    }
                    3 => {
                        data.operate(|b| b.select_line_at(pos));
                        let r = data.state.buffer.borrow().selection();
                        if let Some(p) = self.state.borrow_mut().press.as_mut() {
                            p.unit = Some((r.start, r.end));
                        }
                        data.offer_primary();
                    }
                    _ => {
                        data.operate(|b| b.move_to(pos, shift));
                        if shift {
                            data.offer_primary();
                        }
                    }
                }
                Response::Take
            }
            MotionAction::Move => {
                let press = self.state.borrow().press;
                let Some(mut press) = press else {
                    return Response::Ignore;
                };
                if touch {
                    let d = event.position - press.position;
                    if d.x.hypot(d.y) > config.touch_slop {
                        press.moved = true;
                        self.state.borrow_mut().press = Some(press);
                    }
                    return Response::Take;
                }
                if !data.select_by_mouse.get_untracked() {
                    return Response::Take;
                }
                let pos = data.position_at(event.position);
                let first = !press.dragging;
                if first {
                    // The drag starts when the pointer reaches another
                    // position of the text or leaves the slop.
                    let d = event.position - press.position;
                    let moved_off = pos != data.state.buffer.borrow().cursor();
                    if d.x.hypot(d.y) < config.slop_for(press.device) && !moved_off {
                        return Response::Take;
                    }
                    press.dragging = true;
                    self.state.borrow_mut().press = Some(press);
                }
                match press.unit {
                    // Word or line selection grows by its unit.
                    Some((us, ue)) => {
                        let by_line = self.state.borrow().last_click.is_some_and(|c| c.2 == 3);
                        let r = {
                            let b = data.state.buffer.borrow();
                            if by_line {
                                hypertk_text::editing::line_at(b.text(), pos)
                            } else {
                                hypertk_text::editing::word_at(b.text(), pos)
                            }
                        };
                        if pos < us {
                            data.operate(|b| b.select(ue, r.start));
                        } else {
                            data.operate(|b| b.select(us, r.end.max(ue)));
                        }
                    }
                    None => data.operate(|b| b.move_to(pos, true)),
                }
                if first {
                    Response::Exclusive
                } else {
                    Response::Take
                }
            }
            MotionAction::Up => {
                let press = self.state.borrow_mut().press.take();
                let Some(press) = press else {
                    return Response::Ignore;
                };
                if touch {
                    if !press.moved && !press.long_pressed {
                        let pos = data.position_at(event.position);
                        data.item.force_active_focus();
                        data.operate(|b| b.move_to(pos, false));
                    }
                    return Response::Take;
                }
                if data.state.buffer.borrow().has_selection() {
                    data.offer_primary();
                }
                Response::Take
            }
            _ => Response::Ignore,
        }
    }

    fn cancel(&self) {
        self.state.borrow_mut().press = None;
    }

    fn deadline(&self) -> Option<Duration> {
        let st = self.state.borrow();
        let press = st.press?;
        if press.device != DeviceClass::TouchScreen || press.moved || press.long_pressed {
            return None;
        }
        let data = self.data.upgrade()?;
        Some(press.down_time + self.config(&data).long_press_timeout)
    }

    fn on_time(&self, now: Duration) {
        let Some(data) = self.data.upgrade() else {
            return;
        };
        let press = {
            let mut st = self.state.borrow_mut();
            let Some(p) = st.press.as_mut() else {
                return;
            };
            if p.moved
                || p.long_pressed
                || now < p.down_time + self.config(&data).long_press_timeout
            {
                return;
            }
            p.long_pressed = true;
            *p
        };
        // A long press selects the word.
        data.item.force_active_focus();
        let pos = data.position_at(press.position);
        data.operate(|b| b.select_word_at(pos));
        data.offer_primary();
    }
}

/// The scene content of a text field.
struct TextInputContent {
    data: Weak<TextInputData>,
    nodes: RefCell<Vec<NodeId>>,
}

impl ItemContent for TextInputContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        for id in self.nodes.borrow_mut().drain(..) {
            if cx.scene.contains(id) {
                cx.scene.remove(id);
            }
        }
        let Some(data) = self.data.upgrade() else {
            return;
        };
        let mut nodes = self.nodes.borrow_mut();
        let size = (item.width.get_untracked(), item.height.get_untracked());
        let parent = if item.clip.get_untracked() {
            let clip = cx.scene.append(
                cx.content,
                NodeKind::Clip(ClipNode {
                    rect: Rect::new(0.0, 0.0, size.0, size.1),
                    radii: CornerRadii::ZERO,
                }),
            );
            nodes.push(clip);
            clip
        } else {
            cx.content
        };
        let mut add = |kind: NodeKind, parent: NodeId, top: bool| {
            let id = cx.scene.append(parent, kind);
            if top {
                nodes.push(id);
            }
            id
        };
        let origin = data.origin();
        let text = data.text.get_untracked();
        if text.is_empty() {
            let placeholder = data.state.placeholder_layout.get_untracked();
            if !placeholder.runs.is_empty() {
                let o = data.origin_for(&placeholder);
                add(
                    NodeKind::Text(TextNode {
                        origin: o,
                        runs: placeholder.runs.clone().into(),
                        color: data.placeholder_color.get_untracked(),
                        decorations: Vec::new(),
                    }),
                    parent,
                    parent == cx.content,
                );
            }
        }
        let layout = data.state.layout.get_untracked();
        let display = data.state.display.get_untracked();
        let selection = data.state.buffer.borrow().selection();
        let rects: Vec<Rect> = if selection.is_empty() {
            Vec::new()
        } else {
            layout
                .selection_rects(
                    display.to_display(selection.start)..display.to_display(selection.end),
                )
                .into_iter()
                .map(|r| r.translate(origin.x, origin.y))
                .collect()
        };
        let top = parent == cx.content;
        for r in &rects {
            add(
                NodeKind::Rect(RectNode {
                    rect: *r,
                    fill: Fill::Solid(data.selection_color.get_untracked()),
                    radii: CornerRadii::ZERO,
                    border: None,
                    antialiasing: false,
                }),
                parent,
                top,
            );
        }
        if !layout.runs.is_empty() {
            let runs: Rc<[hypertk_text::GlyphRun]> = layout.runs.clone().into();
            add(
                NodeKind::Text(TextNode {
                    origin,
                    runs: runs.clone(),
                    color: data.color.get_untracked(),
                    decorations: layout.decorations.clone(),
                }),
                parent,
                top,
            );
            // The selected glyphs again, clipped to the selection, in the
            // selected-text colour.
            for r in &rects {
                let clip = add(
                    NodeKind::Clip(ClipNode {
                        rect: *r,
                        radii: CornerRadii::ZERO,
                    }),
                    parent,
                    top,
                );
                add(
                    NodeKind::Text(TextNode {
                        origin,
                        runs: runs.clone(),
                        color: data.selected_text_color.get_untracked(),
                        decorations: layout.decorations.clone(),
                    }),
                    clip,
                    false,
                );
            }
        }
        if data.caret_visible() {
            let r = data.position_to_rectangle(data.cursor_position.get_untracked());
            add(
                NodeKind::Rect(RectNode {
                    rect: r,
                    fill: Fill::Solid(data.color.get_untracked()),
                    radii: CornerRadii::ZERO,
                    border: None,
                    antialiasing: false,
                }),
                parent,
                top,
            );
        }
    }

    fn detach_nodes(&self) {
        self.nodes.borrow_mut().clear();
    }

    fn semantics(&self, _item: &Item, out: &mut Semantics) {
        let Some(data) = self.data.upgrade() else {
            return;
        };
        data.semantics(out);
    }

    fn baseline(&self, _item: &Item) -> Option<f32> {
        let data = self.data.upgrade()?;
        let layout = data.state.layout.get_untracked();
        let line = layout.lines.first()?;
        Some(data.origin().y + line.baseline)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl TextInputData {
    /// Connects props, keys, the pointer, focus and semantics (once, from
    /// `TextInput::new`).
    fn wire(this: &Rc<TextInputData>) {
        let item = &this.item;
        item.set_content(Rc::new(TextInputContent {
            data: Rc::downgrade(this),
            nodes: RefCell::new(Vec::new()),
        }));
        item.clip.set(true);
        item.active_focus_on_tab().set(true);

        // Implicit size: the natural text plus the caret; one line high
        // when empty.
        {
            let (natural, cw) = (this.state.natural.clone(), this.cursor_width.clone());
            item.implicit_width
                .bind(move || natural.get().size.width + cw.get());
            let (layout, lh) = (this.state.layout.clone(), this.state.line_height.clone());
            item.implicit_height
                .bind(move || layout.get().size.height.max(lh.get()));
        }

        let scope = item.scope();
        // The item owns the field's data until it is destroyed (as every
        // element lives with its item): a field added to a tree keeps
        // working after its handle is dropped.
        let keep = this.clone();
        scope.on_drop(move || drop(keep));
        // Programmatic text and cursor writes.
        let weak = Rc::downgrade(this);
        scope.on_change(&this.text, move |text| {
            if let Some(d) = weak.upgrade() {
                let differs = d.state.buffer.borrow().text() != text;
                if differs {
                    d.state.buffer.borrow_mut().set_text(text);
                    d.state.reveal.set(None);
                    d.publish();
                }
            }
        });
        let weak = Rc::downgrade(this);
        scope.on_change(&this.cursor_position, move |pos| {
            if let Some(d) = weak.upgrade() {
                d.sync_text_from_prop();
                let differs = d.state.buffer.borrow().cursor() != *pos;
                if differs {
                    d.state.buffer.borrow_mut().move_to(*pos, false);
                    d.publish();
                    d.restart_blink();
                }
            }
        });
        let weak = Rc::downgrade(this);
        scope.on_change(&this.multiline, move |multi| {
            if let Some(d) = weak.upgrade() {
                d.state.buffer.borrow_mut().single_line = !*multi;
            }
        });
        let weak = Rc::downgrade(this);
        scope.on_change(&this.max_length, move |max| {
            if let Some(d) = weak.upgrade() {
                d.state.buffer.borrow_mut().max_length = *max;
            }
        });
        // Focus: blink, selection, editing_finished, masks.
        let weak = Rc::downgrade(this);
        let focus = item.active_focus();
        scope.add(focus.on_change(move |focused| {
            let Some(d) = weak.upgrade() else {
                return;
            };
            if *focused {
                d.state.edited.set(false);
                d.restart_blink();
            } else {
                d.stop_blink();
                d.state.reveal.set(None);
                if !d.persistent_selection.get_untracked() {
                    d.operate(|b| b.deselect());
                }
                if d.state.edited.replace(false) {
                    d.editing_finished.emit(());
                }
            }
        }));
        let weak = Rc::downgrade(this);
        scope.on_change(&this.read_only, move |_| {
            if let Some(d) = weak.upgrade() {
                d.restart_blink();
            }
        });

        // Redraw on everything that is drawn.
        let weak = Rc::downgrade(this);
        let focus = item.active_focus();
        scope.effect(move || {
            let Some(d) = weak.upgrade() else {
                return;
            };
            let _ = (
                d.state.layout.get(),
                d.state.placeholder_layout.get(),
                d.text.with(|_| ()),
                d.color.get(),
                d.selection_color.get(),
                d.selected_text_color.get(),
                d.placeholder_color.get(),
                d.vertical_alignment.get(),
                d.cursor_width.get(),
                d.cursor_position.get(),
                d.state.anchor.get(),
                d.state.caret_on.get(),
                d.state.scroll.get(),
                d.read_only.get(),
                d.item.width.get(),
                d.item.height.get(),
                d.item.clip.get(),
                focus.get(),
            );
            untracked(|| d.item.request_sync());
        });

        // Keys.
        let weak = Rc::downgrade(this);
        scope.add(item.on_key(move |event| {
            weak.upgrade()
                .is_some_and(|d| TextInputData::key(&d, event))
        }));

        // Pointer and hover.
        let pointer = Rc::new(TextInputPointer {
            data: Rc::downgrade(this),
            state: RefCell::new(PointerState {
                press: None,
                last_click: None,
            }),
        });
        *this.state.pointer.borrow_mut() = Some(pointer.clone());
        item.handlers().add(pointer);
        let hover = HoverHandler::new(item);
        hover.cursor_shape.set(Some(CursorShape::Text));
        *this.state.hover.borrow_mut() = Some(hover);

        // Accessibility requests.
        let weak = Rc::downgrade(this);
        scope.add(item.accessible().action.connect(move |action| {
            if let Some(d) = weak.upgrade() {
                TextInputData::accessibility_action(&d, action);
            }
        }));
    }

    /// Adopts a programmatic `text.set` made in the current batch whose
    /// handler has not run yet.
    fn sync_text_from_prop(&self) {
        // Read in place: a clone of a password would be freed as it is.
        untracked(|| {
            self.text.with(|text| {
                let differs = self.state.buffer.borrow().text() != text;
                if differs {
                    self.state.buffer.borrow_mut().set_text(text);
                }
            })
        });
    }

    /// Mirrors the buffer into the props.
    fn publish(&self) {
        let (text, cursor, anchor, undo, redo) = {
            let b = self.state.buffer.borrow();
            (
                b.text().to_owned(),
                b.cursor(),
                b.anchor(),
                b.can_undo(),
                b.can_redo(),
            )
        };
        batch(|| {
            let differs = untracked(|| self.text.with(|current| *current != text));
            if differs {
                self.text.set(text);
            }
            self.cursor_position.set(cursor);
            self.state.anchor.set(anchor);
            self.state.undo_available.set(undo);
            self.state.redo_available.set(redo);
        });
    }

    /// Runs an operation on the buffer and publishes the result; returns
    /// the operation's result. Every move and edit restarts the caret.
    fn operate<R>(&self, f: impl FnOnce(&mut EditBuffer) -> R) -> R {
        self.sync_text_from_prop();
        let r = {
            let mut b = self.state.buffer.borrow_mut();
            b.single_line = !self.multiline.get_untracked();
            b.max_length = self.max_length.get_untracked();
            f(&mut b)
        };
        self.publish();
        self.restart_blink();
        r
    }

    /// After an edit: `text_edited` and the editing flag.
    fn edited(&self, changed: bool) {
        if changed {
            self.state.edited.set(true);
            self.text_edited.emit(());
        }
    }

    fn is_password(&self) -> bool {
        self.echo_mode.get_untracked() != EchoMode::Normal
    }

    /// Offers a non-empty user selection as the primary selection.
    fn offer_primary(&self) {
        if self.is_password() {
            return;
        }
        let text = self.state.buffer.borrow().selected_text().to_owned();
        if !text.is_empty() {
            set_selection_text(SelectionKind::Primary, &text);
        }
    }

    fn copy(&self) {
        if self.is_password() {
            return;
        }
        let text = self.state.buffer.borrow().selected_text().to_owned();
        if !text.is_empty() {
            set_selection_text(SelectionKind::Clipboard, &text);
        }
    }

    fn cut(&self) {
        if self.is_password() || self.read_only.get_untracked() {
            return;
        }
        let range = self.state.buffer.borrow().selection();
        if range.is_empty() {
            return;
        }
        self.copy();
        let changed = self.operate(|b| b.remove(range.start, range.end, EditKind::Other, None));
        self.edited(changed);
    }

    /// Pastes a selection's text at the cursor (or at `at`, moving the
    /// cursor there first: middle click).
    fn paste_from(this: &Rc<TextInputData>, kind: SelectionKind, at: Option<usize>) {
        if this.read_only.get_untracked() {
            return;
        }
        let weak = Rc::downgrade(this);
        let transfer = receive_selection_text(kind, move |text| {
            let (Some(d), Some(text)) = (weak.upgrade(), text) else {
                return;
            };
            batch(|| {
                if let Some(pos) = at {
                    d.operate(|b| b.move_to(pos, false));
                }
                let changed = d.operate(|b| b.replace_selection(&text, EditKind::Other, None));
                d.edited(changed);
            });
        });
        *this.state.paste.borrow_mut() = transfer;
    }

    // ------------------------------------------------------------------
    // Geometry
    // ------------------------------------------------------------------

    /// Where a layout's origin lies in item coordinates.
    fn origin_for(&self, layout: &TextLayout) -> Point {
        let w = self.item.width.get_untracked();
        let h = self.item.height.get_untracked();
        let lh = layout
            .size
            .height
            .max(self.state.line_height.get_untracked());
        let y = match self.vertical_alignment.get_untracked() {
            VAlign::Top => 0.0,
            VAlign::Center => ((h - lh) / 2.0).max(0.0),
            VAlign::Bottom => (h - lh).max(0.0),
        };
        if self.multiline.get_untracked() {
            return Point::new(0.0, y);
        }
        let cw = self.cursor_width.get_untracked();
        let content = layout.size.width + cw;
        let x = if content <= w {
            match self.horizontal_alignment.get_untracked() {
                HAlign::Start | HAlign::Left | HAlign::Justify => 0.0,
                HAlign::Right => w - content,
                HAlign::Center => (w - content) / 2.0,
            }
        } else {
            -self.state.scroll.get_untracked()
        };
        Point::new(x, y)
    }

    /// The text layout's origin in item coordinates.
    fn origin(&self) -> Point {
        let layout = self.state.layout.get_untracked();
        self.origin_for(&layout)
    }

    fn position_at(&self, point: Point) -> usize {
        let layout = self.state.layout.get_untracked();
        let o = self.origin_for(&layout);
        let display = self.state.display.get_untracked();
        let d = layout.hit_test(Point::new(point.x - o.x, point.y - o.y));
        let pos = display.to_text(d);
        hypertk_text::editing::snap_to_grapheme(self.state.buffer.borrow().text(), pos)
    }

    fn position_to_rectangle(&self, position: usize) -> Rect {
        let layout = self.state.layout.get_untracked();
        let o = self.origin_for(&layout);
        let display = self.state.display.get_untracked();
        let mut r = layout.cursor_rect(display.to_display(position));
        if r.height <= 0.0 {
            r.height = self.state.line_height.get_untracked();
        }
        Rect::new(
            r.x + o.x,
            r.y + o.y,
            self.cursor_width.get_untracked(),
            r.height,
        )
    }

    /// Whether the caret is drawn now.
    fn caret_visible(&self) -> bool {
        self.item.active_focus().get_untracked()
            && !self.read_only.get_untracked()
            && self.state.caret_on.get_untracked()
    }

    // ------------------------------------------------------------------
    // Caret blink and password reveal
    // ------------------------------------------------------------------

    /// Shows the caret and restarts its blink while it may blink.
    fn restart_blink(&self) {
        self.state.caret_on.set(true);
        let blinking = self.item.active_focus().get_untracked() && !self.read_only.get_untracked();
        if !blinking {
            self.stop_blink();
            return;
        }
        let mut blink = self.state.blink.borrow_mut();
        if blink.is_none() {
            let timer = Timer::with_interval(BLINK_HALF_PERIOD);
            timer.repeat.set(true);
            let caret = self.state.caret_on.clone();
            timer
                .triggered
                .connect(move |_| caret.set(!caret.get_untracked()))
                .detach();
            *blink = Some(timer);
        }
        if let Some(timer) = blink.as_ref() {
            timer.restart();
        }
    }

    fn stop_blink(&self) {
        if let Some(timer) = self.state.blink.borrow().as_ref() {
            timer.stop();
        }
        self.state.caret_on.set(true);
    }

    /// In `Password` mode with a mask delay, shows the grapheme just typed
    /// (ending at the cursor) until the delay passes.
    fn reveal_typed(&self) {
        let Some(delay) = self.password_mask_delay.get_untracked() else {
            return;
        };
        if self.echo_mode.get_untracked() != EchoMode::Password {
            return;
        }
        let start = {
            let b = self.state.buffer.borrow();
            hypertk_text::editing::prev_grapheme(b.text(), b.cursor())
        };
        self.state.reveal.set(Some(start));
        let mut timer = self.state.mask_timer.borrow_mut();
        if timer.is_none() {
            let t = Timer::new();
            let reveal = self.state.reveal.clone();
            t.triggered.connect(move |_| reveal.set(None)).detach();
            *timer = Some(t);
        }
        if let Some(t) = timer.as_ref() {
            t.interval.set(delay);
            t.restart();
        }
    }

    // ------------------------------------------------------------------
    // Keys
    // ------------------------------------------------------------------

    /// The key bindings of the module documentation; returns whether the
    /// key was accepted.
    fn key(this: &Rc<TextInputData>, event: &KeyEvent) -> bool {
        if !is_press(event) {
            return false;
        }
        let m = event.modifiers;
        if m.alt() || m.logo() {
            return false;
        }
        let (ctrl, shift) = (m.ctrl(), m.shift());
        let sym = event.keysym;
        let multiline = this.multiline.get_untracked();
        let read_only = this.read_only.get_untracked();
        let time = Some(event.time);
        let letter = sym.to_lower();
        let is = |c: char| letter == Keysym(c as u32);
        match sym {
            Keysym::TAB | Keysym::ISO_LEFT_TAB | Keysym::ESCAPE => return false,
            Keysym::LEFT | Keysym::RIGHT => {
                let forward = sym == Keysym::RIGHT;
                this.operate(|b| {
                    if !shift && !ctrl && b.has_selection() {
                        let r = b.selection();
                        b.move_to(if forward { r.end } else { r.start }, false);
                    } else {
                        let pos = if forward {
                            b.next_position(ctrl)
                        } else {
                            b.prev_position(ctrl)
                        };
                        b.move_to(pos, shift);
                    }
                });
                this.after_move(shift);
                return true;
            }
            Keysym::HOME | Keysym::END => {
                let end = sym == Keysym::END;
                let target = if ctrl || !multiline {
                    if end { this.text_len() } else { 0 }
                } else {
                    let r = this.visual_line_range();
                    if end { r.end } else { r.start }
                };
                this.operate(|b| b.move_to(target, shift));
                this.after_move(shift);
                return true;
            }
            Keysym::UP | Keysym::DOWN => {
                let down = sym == Keysym::DOWN;
                let target = if multiline {
                    this.vertical_target(if down { 1.0 } else { -1.0 }, None)
                } else if down {
                    this.text_len()
                } else {
                    0
                };
                this.operate(|b| b.move_to(target, shift));
                this.after_move(shift);
                return true;
            }
            Keysym::PAGE_UP | Keysym::PAGE_DOWN => {
                if !multiline {
                    return false;
                }
                let down = sym == Keysym::PAGE_DOWN;
                let page = this.item.height.get_untracked();
                let target = this.vertical_target(if down { 1.0 } else { -1.0 }, Some(page));
                this.operate(|b| b.move_to(target, shift));
                this.after_move(shift);
                return true;
            }
            Keysym::BACKSPACE => {
                if read_only {
                    return false;
                }
                let changed = this.operate(|b| b.delete_backward(ctrl, time));
                this.state.reveal.set(None);
                this.edited(changed);
                return true;
            }
            Keysym::DELETE => {
                if read_only {
                    return false;
                }
                if shift && !ctrl {
                    this.cut();
                    return true;
                }
                let changed = this.operate(|b| b.delete_forward(ctrl, time));
                this.state.reveal.set(None);
                this.edited(changed);
                return true;
            }
            Keysym::INSERT => {
                if ctrl && !shift {
                    this.copy();
                    return true;
                }
                if shift && !ctrl && !read_only {
                    TextInputData::paste_from(this, SelectionKind::Clipboard, None);
                    return true;
                }
                return false;
            }
            Keysym::RETURN | Keysym::KP_ENTER => {
                if multiline && !ctrl {
                    if read_only {
                        return false;
                    }
                    let changed =
                        this.operate(|b| b.replace_selection("\n", EditKind::Typing, time));
                    this.edited(changed);
                    return true;
                }
                this.accepted.emit(());
                this.state.edited.set(false);
                this.editing_finished.emit(());
                return true;
            }
            _ => {}
        }
        if ctrl {
            if is('a') && !shift {
                this.operate(|b| b.select_all());
                this.offer_primary();
                return true;
            }
            if is('c') && !shift {
                this.copy();
                return true;
            }
            // The rest edit: a read-only field leaves them to shortcuts.
            if read_only {
                return false;
            }
            if is('x') && !shift {
                this.cut();
                return true;
            }
            if is('v') && !shift {
                TextInputData::paste_from(this, SelectionKind::Clipboard, None);
                return true;
            }
            if is('z') {
                let changed = this.operate(|b| if shift { b.redo() } else { b.undo() });
                this.edited(changed);
                return true;
            }
            if is('y') && !shift {
                let changed = this.operate(|b| b.redo());
                this.edited(changed);
                return true;
            }
            return false;
        }
        if event.composing {
            // Consumed by a compose sequence: nothing to insert.
            return !read_only;
        }
        let Some(text) = event.text.as_deref() else {
            return false;
        };
        if read_only {
            return false;
        }
        let changed = this.operate(|b| b.replace_selection(text, EditKind::Typing, time));
        if changed {
            this.reveal_typed();
        }
        this.edited(changed);
        true
    }

    /// After a key move: a Shift selection is offered as primary; a reveal
    /// ends.
    fn after_move(&self, extended: bool) {
        self.state.reveal.set(None);
        if extended {
            self.offer_primary();
        }
    }

    fn text_len(&self) -> usize {
        self.state.buffer.borrow().text().len()
    }

    /// The text range of the layout line of the cursor (multi-line Home
    /// and End).
    fn visual_line_range(&self) -> Range<usize> {
        let layout = self.state.layout.get_untracked();
        let display = self.state.display.get_untracked();
        let cursor = self.state.buffer.borrow().cursor();
        let Some(line) = layout
            .lines
            .get(layout.line_index(display.to_display(cursor)))
        else {
            return 0..self.text_len();
        };
        let start = display.to_text(line.text_range.start);
        let mut end = display.to_text(line.text_range.end);
        // A wrapped line's trailing space stays before the caret.
        let b = self.state.buffer.borrow();
        let text = b.text();
        if end > start && end < text.len() && text[..end].ends_with(' ') {
            end -= 1;
        }
        start..end
    }

    /// Up/Down (`dir` −1/+1) by one line, or by `page` pixels, at the
    /// caret's x.
    fn vertical_target(&self, dir: f32, page: Option<f32>) -> usize {
        let layout = self.state.layout.get_untracked();
        let display = self.state.display.get_untracked();
        let cursor = self.state.buffer.borrow().cursor();
        let dcursor = display.to_display(cursor);
        let caret = layout.cursor_rect(dcursor);
        let index = layout.line_index(dcursor);
        let target = match page {
            None => {
                let next = index as isize + dir as isize;
                if next < 0 {
                    return 0;
                }
                if next as usize >= layout.lines.len() {
                    return self.text_len();
                }
                layout.offset_at_x(next as usize, caret.x)
            }
            Some(page) => {
                let y = caret.y + caret.height / 2.0 + dir * page;
                if y < 0.0 {
                    return 0;
                }
                if y > layout.size.height {
                    return self.text_len();
                }
                layout.hit_test(Point::new(caret.x, y))
            }
        };
        display.to_text(target)
    }

    // ------------------------------------------------------------------
    // Accessibility
    // ------------------------------------------------------------------

    fn semantics(&self, out: &mut Semantics) {
        let echo = self.echo_mode.get_untracked();
        out.role = if echo != EchoMode::Normal {
            Role::PasswordInput
        } else if self.multiline.get_untracked() {
            Role::MultilineTextInput
        } else {
            Role::TextInput
        };
        let (text, cursor, anchor) = {
            let b = self.state.buffer.borrow();
            (b.text().to_owned(), b.cursor(), b.anchor())
        };
        if echo == EchoMode::Normal {
            let focused = self.item.active_focus().get_untracked();
            out.text = Some(TextContent {
                text: text.clone(),
                selection: focused.then_some(TextSelection {
                    anchor,
                    focus: cursor,
                }),
            });
            out.value = Some(text);
        }
        let placeholder = self.placeholder_text.get_untracked();
        if !placeholder.is_empty() {
            out.placeholder = Some(placeholder);
        }
        let mut states = States::FOCUSABLE;
        if self.read_only.get_untracked() {
            states = states | States::READ_ONLY;
        }
        out.states = out.states | states;
        let mut actions = Actions::FOCUS | Actions::SET_TEXT_SELECTION;
        if !self.read_only.get_untracked() {
            actions = actions | Actions::SET_VALUE | Actions::REPLACE_SELECTED_TEXT;
        }
        out.actions = out.actions | actions;
    }

    fn accessibility_action(this: &Rc<TextInputData>, action: &Action) {
        match action {
            Action::SetValue(value) if !this.read_only.get_untracked() => {
                let value = value.clone();
                let changed = this.operate(|b| {
                    b.select_all();
                    b.replace_selection(&value, EditKind::Other, None)
                });
                this.edited(changed);
            }
            Action::SetTextSelection(sel) => {
                let (anchor, focus) = (sel.anchor, sel.focus);
                this.operate(|b| b.select(anchor, focus));
            }
            Action::ReplaceSelectedText(text) if !this.read_only.get_untracked() => {
                let text = text.clone();
                let changed = this.operate(|b| b.replace_selection(&text, EditKind::Other, None));
                this.edited(changed);
            }
            _ => {}
        }
    }
}
