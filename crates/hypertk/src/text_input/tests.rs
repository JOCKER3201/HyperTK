//! HyperTK, no upstream counterpart: headless tests of `TextInput`.
//!
//! Keys and pointer events go through a headless window
//! (`Window::new_headless`, `headless_input`) as the app delivers them;
//! acceptance is checked on `TextInputData::key` directly. There is no
//! app, so copy and paste use the thread-local selections. Layout-dependent
//! cases use the system's font directories (not the fontconfig file, which
//! reads the home directory) and print
//! "skipped" without them. Expected behaviour: the module documentation
//! (Qt's documented `TextInput`/`TextEdit` behaviour) and the AOSP
//! `ViewConfiguration` constants for multi-click and long press.

use std::cell::{Cell, RefCell};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use hypertk_a11y::{Action, Actions, Role, States, TextSelection};
use hypertk_core::geom::{Point, Size};
use hypertk_input::{
    Button, Buttons, DeviceClass, InputEvent, KeyEvent, KeyState, Keysym, Modifiers, MotionAction,
    MotionEvent, PointerCoords, SelectionKind,
};
use hypertk_text::FontDb;
use hypertk_wayland_client::{Connection, Proxy};

use super::*;
use crate::window::Window;

const SHIFT: u32 = 1;
const CTRL: u32 = 4;
const ALT: u32 = 8;

/// Installs the system's fonts for the thread; `false` without fonts.
/// Only the system font directories are scanned: the system fontconfig
/// file includes `~/.fonts` and the XDG directories from `$HOME`, which
/// tests must not read.
fn install_fonts() -> bool {
    let mut db = FontDb::new();
    for dir in ["/usr/share/fonts", "/usr/local/share/fonts"] {
        if Path::new(dir).is_dir() {
            let _ = db.add_dir(Path::new(dir));
        }
    }
    let any = !db.faces().is_empty();
    crate::elements::set_font_db(Rc::new(RefCell::new(db)));
    any
}

fn local_selection(kind: SelectionKind) -> Option<String> {
    LOCAL_SELECTIONS.with(|s| s.borrow()[kind_index(kind)].clone())
}

fn set_local_selection(kind: SelectionKind, text: &str) {
    LOCAL_SELECTIONS.with(|s| s.borrow_mut()[kind_index(kind)] = Some(text.to_owned()));
}

struct Env {
    window: Window,
    input: TextInput,
    _conn: Connection,
    surface: Proxy,
    time: Cell<u64>,
    edits: Rc<Cell<u32>>,
    accepted: Rc<Cell<u32>>,
    finished: Rc<Cell<u32>>,
}

impl Env {
    fn new(multiline: bool) -> Env {
        let window = Window::new_headless(Size::new(400.0, 300.0));
        let input = TextInput::new();
        input.multiline.set(multiline);
        input.item.width.set(200.0);
        input.item.height.set(if multiline { 200.0 } else { 30.0 });
        window.add(&input);
        input.item.force_active_focus();
        let (a, _b) = UnixStream::pair().expect("socketpair");
        let conn = Connection::connect_to_fd(a.into()).expect("connection");
        let surface = conn.display();
        let edits = Rc::new(Cell::new(0));
        let accepted = Rc::new(Cell::new(0));
        let finished = Rc::new(Cell::new(0));
        {
            let e = edits.clone();
            input
                .text_edited
                .connect(move |_| e.set(e.get() + 1))
                .detach();
            let a = accepted.clone();
            input.accepted.connect(move |_| a.set(a.get() + 1)).detach();
            let f = finished.clone();
            input
                .editing_finished
                .connect(move |_| f.set(f.get() + 1))
                .detach();
        }
        Env {
            window,
            input,
            _conn: conn,
            surface,
            time: Cell::new(10_000),
            edits,
            accepted,
            finished,
        }
    }

    fn key_event(&self, sym: u32, text: Option<&str>, mods: u32, composing: bool) -> KeyEvent {
        self.time.set(self.time.get() + 100);
        KeyEvent {
            time: Duration::from_millis(self.time.get()),
            keycode: 0,
            state: KeyState::Pressed,
            modifiers: Modifiers {
                depressed: mods,
                ..Modifiers::default()
            },
            keysym: Keysym(sym),
            text: text.map(str::to_owned),
            composing,
            surface: self.surface.clone(),
            serial: 1,
        }
    }

    /// Delivers a key press through the window (focus chain).
    fn key(&self, sym: u32, mods: u32) {
        let event = self.key_event(sym, None, mods, false);
        self.window.headless_input(&InputEvent::Key(event));
    }

    /// Whether the field accepts a key press.
    fn accepts(&self, sym: u32, text: Option<&str>, mods: u32) -> bool {
        let event = self.key_event(sym, text, mods, false);
        TextInputData::key(&self.input.0, &event)
    }

    /// Types text, one key per char (the keysym of the char).
    fn type_text(&self, text: &str) {
        for c in text.chars() {
            let event = self.key_event(c as u32, Some(&c.to_string()), 0, false);
            self.window.headless_input(&InputEvent::Key(event));
        }
    }

    fn text(&self) -> String {
        self.input.text.get()
    }

    fn cursor(&self) -> usize {
        self.input.cursor_position.get()
    }

    fn selection(&self) -> (usize, usize) {
        (
            self.input.selection_start.get(),
            self.input.selection_end.get(),
        )
    }

    fn motion(
        &self,
        action: MotionAction,
        button: Option<Button>,
        at: Point,
        mods: u32,
    ) -> MotionEvent {
        self.motion_on(DeviceClass::Mouse, action, button, at, mods)
    }

    fn motion_on(
        &self,
        device: DeviceClass,
        action: MotionAction,
        button: Option<Button>,
        at: Point,
        mods: u32,
    ) -> MotionEvent {
        self.time.set(self.time.get() + 16);
        let time = Duration::from_millis(self.time.get());
        // The field sits at the window's origin: item = window coordinates.
        let held = matches!(action, MotionAction::Down | MotionAction::Move);
        MotionEvent {
            action,
            action_index: 0,
            device,
            time,
            down_time: time,
            pointers: vec![PointerCoords {
                id: 0,
                position: at,
                pressure: 1.0,
                ..PointerCoords::default()
            }],
            buttons: if held { Buttons(1) } else { Buttons(0) },
            action_button: button,
            modifiers: Modifiers {
                depressed: mods,
                ..Modifiers::default()
            },
            surface: self.surface.clone(),
            scroll: None,
            serial: 1,
        }
    }

    fn pointer(&self, event: MotionEvent) {
        self.window.headless_input(&InputEvent::Motion(event));
    }

    /// The middle of the caret at `pos` (item coordinates).
    fn point_of(&self, pos: usize) -> Point {
        let r = self.input.position_to_rectangle(pos);
        Point::new(r.x + 0.5, r.y + r.height / 2.0)
    }

    fn click(&self, pos: usize, mods: u32) {
        let p = self.point_of(pos);
        self.pointer(self.motion(MotionAction::Down, Some(Button::Primary), p, mods));
        self.pointer(self.motion(MotionAction::Up, Some(Button::Primary), p, mods));
    }
}

#[test]
fn typing_inserts_text() {
    install_fonts();
    let env = Env::new(false);
    assert!(env.input.item.active_focus().get());
    env.type_text("héllo");
    assert_eq!(env.text(), "héllo");
    assert_eq!(env.cursor(), 6);
    assert_eq!(env.edits.get(), 5);
    // A key consumed by compose inserts nothing but is accepted.
    let dead = env.key_event(0xfe51, None, 0, true);
    assert!(TextInputData::key(&env.input.0, &dead));
    assert_eq!(env.text(), "héllo");
    // Releases are not handled.
    let mut release = env.key_event(0x61, Some("a"), 0, false);
    release.state = KeyState::Released;
    assert!(!TextInputData::key(&env.input.0, &release));
    // Repeats insert like presses.
    let mut repeat = env.key_event(0x61, Some("a"), 0, false);
    repeat.state = KeyState::Repeated;
    env.window.headless_input(&InputEvent::Key(repeat));
    assert_eq!(env.text(), "hélloa");
    // Read-only: no text.
    env.input.read_only.set(true);
    assert!(!env.accepts(0x62, Some("b"), 0));
    assert_eq!(env.text(), "hélloa");
}

#[test]
fn single_line_key_bindings() {
    install_fonts();
    let env = Env::new(false);
    env.input.text.set("one two three".into());
    assert_eq!(env.cursor(), 13, "text.set puts the cursor at the end");
    assert!(!env.input.can_undo.get());

    env.key(Keysym::LEFT.0, 0);
    assert_eq!(env.cursor(), 12);
    env.key(Keysym::LEFT.0, CTRL);
    assert_eq!(env.cursor(), 8, "Ctrl+Left: word start");
    env.key(Keysym::LEFT.0, CTRL | SHIFT);
    assert_eq!(env.selection(), (4, 8));
    assert_eq!(env.input.selected_text.get(), "two ");
    assert_eq!(
        local_selection(SelectionKind::Primary).as_deref(),
        Some("two ")
    );
    env.key(Keysym::RIGHT.0, 0);
    assert_eq!(
        (env.cursor(), env.selection()),
        (8, (8, 8)),
        "collapse to the end"
    );
    env.key(Keysym::LEFT.0, SHIFT);
    env.key(Keysym::LEFT.0, 0);
    assert_eq!(env.cursor(), 7, "collapse to the start");
    env.key(Keysym::RIGHT.0, CTRL);
    assert_eq!(env.cursor(), 13, "Ctrl+Right: skip the space, word end");
    env.key(Keysym::HOME.0, 0);
    assert_eq!(env.cursor(), 0);
    env.key(Keysym::END.0, SHIFT);
    assert_eq!(env.selection(), (0, 13));
    env.key(Keysym::UP.0, 0);
    assert_eq!(env.cursor(), 0, "single line: Up goes to the start");
    env.key(Keysym::DOWN.0, 0);
    assert_eq!(env.cursor(), 13, "Down to the end");
    assert!(
        !env.accepts(Keysym::PAGE_UP.0, None, 0),
        "no paging in one line"
    );

    env.key(Keysym::BACKSPACE.0, 0);
    assert_eq!(env.text(), "one two thre");
    env.key(Keysym::BACKSPACE.0, CTRL);
    assert_eq!(env.text(), "one two ");
    env.key(Keysym::DELETE.0, 0);
    assert_eq!(env.text(), "one two ", "nothing after the cursor");
    env.key(Keysym::HOME.0, 0);
    env.key(Keysym::DELETE.0, 0);
    assert_eq!(env.text(), "ne two ");
    env.key(Keysym::DELETE.0, CTRL);
    assert_eq!(env.text(), " two ");

    // Clipboard keys (thread-local selections: no app).
    env.key('a' as u32, CTRL);
    assert_eq!(env.selection(), (0, 5));
    env.key('c' as u32, CTRL);
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some(" two ")
    );
    env.key(Keysym::END.0, 0);
    env.key('v' as u32, CTRL);
    assert_eq!(env.text(), " two  two ");
    env.key(Keysym::HOME.0, 0);
    env.key(Keysym::RIGHT.0, SHIFT);
    env.key('x' as u32, CTRL);
    assert_eq!(env.text(), "two  two ");
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some(" ")
    );
    env.key(Keysym::RIGHT.0, SHIFT);
    env.key(Keysym::INSERT.0, CTRL);
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some("t")
    );
    env.key(Keysym::DELETE.0, SHIFT);
    assert_eq!(env.text(), "wo  two ", "Shift+Delete cuts");
    env.key(Keysym::INSERT.0, SHIFT);
    assert_eq!(env.text(), "two  two ", "Shift+Insert pastes");

    // Undo and redo.
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "wo  two ");
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "two  two ");
    env.key('z' as u32, CTRL | SHIFT);
    assert_eq!(env.text(), "wo  two ");
    env.key('z' as u32, CTRL);
    env.key('y' as u32, CTRL);
    assert_eq!(env.text(), "wo  two ");
    assert!(env.input.can_undo.get());

    // Return accepts; Tab, Escape, Alt and Logo combinations are left to
    // navigation and shortcuts.
    env.key(Keysym::RETURN.0, 0);
    assert_eq!((env.accepted.get(), env.finished.get()), (1, 1));
    env.key(Keysym::KP_ENTER.0, 0);
    assert_eq!(env.accepted.get(), 2);
    assert!(!env.accepts(Keysym::TAB.0, None, 0));
    assert!(!env.accepts(Keysym::ISO_LEFT_TAB.0, None, SHIFT));
    assert!(!env.accepts(Keysym::ESCAPE.0, None, 0));
    assert!(!env.accepts('f' as u32, Some("f"), ALT));
    assert!(!env.accepts('f' as u32, Some("f"), 64), "Logo");
    assert!(!env.accepts(Keysym::F1.0, None, 0));
    assert_eq!(env.text(), "wo  two ");
}

#[test]
fn single_line_replaces_line_breaks_and_limits_length() {
    install_fonts();
    let env = Env::new(false);
    set_local_selection(SelectionKind::Clipboard, "a\nb\r\nc");
    env.input.paste();
    assert_eq!(env.text(), "a b c");
    env.input.max_length.set(Some(7));
    env.type_text("xyz");
    assert_eq!(env.text(), "a b cxy", "cut at 7 graphemes");
    env.input.select(0, 2);
    env.type_text("€");
    assert_eq!(env.text(), "€b cxy");
    // A programmatic text is taken as is.
    env.input.text.set("0123456789".into());
    assert_eq!(env.text(), "0123456789");
}

#[test]
fn undo_merges_typing() {
    install_fonts();
    let env = Env::new(false);
    env.type_text("hello world");
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "hello ");
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "");
    assert!(!env.input.can_undo.get());
    assert!(env.input.can_redo.get());
    // A pause of 1 s splits a word.
    env.type_text("ab");
    env.time.set(env.time.get() + 1000);
    env.type_text("cd");
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "ab");
    // A new edit clears redo.
    env.type_text("x");
    assert!(!env.input.can_redo.get());
}

#[test]
fn multiline_keys() {
    let fonts = install_fonts();
    let env = Env::new(true);
    env.type_text("abc");
    env.key(Keysym::RETURN.0, 0);
    env.type_text("abc");
    assert_eq!(env.text(), "abc\nabc");
    assert_eq!(env.accepted.get(), 0);
    env.key(Keysym::RETURN.0, CTRL);
    assert_eq!(env.accepted.get(), 1, "Ctrl+Return accepts");
    env.key(Keysym::HOME.0, CTRL);
    assert_eq!(env.cursor(), 0);
    env.key(Keysym::END.0, CTRL);
    assert_eq!(env.cursor(), 7);
    if !fonts {
        eprintln!("skipped: multi-line Home, End, Up and Down without fonts");
        return;
    }
    env.key(Keysym::HOME.0, 0);
    assert_eq!(env.cursor(), 4, "Home: start of the line");
    env.key(Keysym::END.0, 0);
    assert_eq!(env.cursor(), 7);
    env.key(Keysym::UP.0, 0);
    assert_eq!(env.cursor(), 3, "Up at the same x");
    env.key(Keysym::UP.0, 0);
    assert_eq!(env.cursor(), 0, "Up on the first line: the start");
    env.key(Keysym::DOWN.0, 0);
    assert_eq!(env.cursor(), 4);
    env.key(Keysym::DOWN.0, 0);
    assert_eq!(env.cursor(), 7, "Down on the last line: the end");
    env.key(Keysym::PAGE_UP.0, 0);
    assert_eq!(env.cursor(), 0, "a page up past the top");
    env.key(Keysym::PAGE_DOWN.0, SHIFT);
    assert_eq!(env.selection(), (0, 7));
}

#[test]
fn mouse_selection() {
    if !install_fonts() {
        eprintln!("skipped: no fonts");
        return;
    }
    let env = Env::new(false);
    env.input.text.set("alpha beta gamma".into());
    env.window.headless_frame(Duration::from_millis(16));
    // Press at 6, drag to 10: "beta".
    let p6 = env.point_of(6);
    let p10 = env.point_of(10);
    env.pointer(env.motion(MotionAction::Down, Some(Button::Primary), p6, 0));
    assert_eq!(env.cursor(), 6);
    env.pointer(env.motion(MotionAction::Move, None, p10, 0));
    env.pointer(env.motion(MotionAction::Up, Some(Button::Primary), p10, 0));
    assert_eq!(env.selection(), (6, 10));
    assert_eq!(env.input.selected_text.get(), "beta");
    assert_eq!(
        local_selection(SelectionKind::Primary).as_deref(),
        Some("beta")
    );
    // Shift+click extends.
    env.time.set(env.time.get() + 1000);
    env.click(16, SHIFT);
    assert_eq!(env.selection(), (6, 16));
    // Double click: the word; triple: the line (within 300 ms,
    // DOUBLE_TAP_TIMEOUT).
    env.time.set(env.time.get() + 1000);
    env.click(13, 0);
    assert_eq!(env.selection(), (13, 13));
    env.click(13, 0);
    assert_eq!(env.input.selected_text.get(), "gamma");
    env.click(13, 0);
    assert_eq!(env.selection(), (0, 16));
    // Clicks far apart in time are single clicks.
    env.time.set(env.time.get() + 1000);
    env.click(2, 0);
    env.time.set(env.time.get() + 400);
    env.click(2, 0);
    assert_eq!(env.selection(), (2, 2));
    // position_at inverts position_to_rectangle.
    for pos in [0, 5, 6, 11, 16] {
        assert_eq!(env.input.position_at(env.point_of(pos)), pos);
    }
}

#[test]
fn middle_click_pastes_the_primary_selection() {
    if !install_fonts() {
        eprintln!("skipped: no fonts");
        return;
    }
    let env = Env::new(false);
    env.input.text.set("ac".into());
    set_local_selection(SelectionKind::Primary, "b");
    let p = env.point_of(1);
    env.pointer(env.motion(MotionAction::Down, Some(Button::Tertiary), p, 0));
    env.pointer(env.motion(MotionAction::Up, Some(Button::Tertiary), p, 0));
    assert_eq!(env.text(), "abc");
    assert_eq!(env.cursor(), 2);
    env.input.read_only.set(true);
    env.pointer(env.motion(MotionAction::Down, Some(Button::Tertiary), p, 0));
    env.pointer(env.motion(MotionAction::Up, Some(Button::Tertiary), p, 0));
    assert_eq!(env.text(), "abc", "not in read-only fields");
}

#[test]
fn touch_tap_and_long_press() {
    if !install_fonts() {
        eprintln!("skipped: no fonts");
        return;
    }
    let env = Env::new(false);
    env.input.text.set("alpha beta".into());
    let p = env.point_of(8);
    let touch = DeviceClass::TouchScreen;
    env.pointer(env.motion_on(touch, MotionAction::Down, None, p, 0));
    env.pointer(env.motion_on(touch, MotionAction::Up, None, p, 0));
    assert_eq!(env.cursor(), 8, "a tap places the cursor");
    // A long press (400 ms, DEFAULT_LONG_PRESS_TIMEOUT) selects the word.
    let down = env.motion_on(touch, MotionAction::Down, None, p, 0);
    let t0 = down.time;
    env.pointer(down);
    let pointer = env
        .input
        .state
        .pointer
        .borrow()
        .clone()
        .expect("pointer handler");
    let deadline = pointer.deadline();
    let deadline = deadline.expect("a long-press deadline");
    assert_eq!(deadline, t0 + Duration::from_millis(400));
    pointer.on_time(deadline - Duration::from_millis(1));
    assert_eq!(env.input.selected_text.get(), "", "not before the timeout");
    pointer.on_time(deadline);
    assert_eq!(env.input.selected_text.get(), "beta");
    env.pointer(env.motion_on(touch, MotionAction::Up, None, p, 0));
    assert_eq!(
        env.input.selected_text.get(),
        "beta",
        "the release keeps it"
    );
}

#[test]
fn password_echo_and_mask_delay() {
    install_fonts();
    let env = Env::new(false);
    env.input.echo_mode.set(EchoMode::Password);
    env.type_text("pä");
    assert_eq!(env.text(), "pä");
    let display = env.input.state.display.get();
    assert_eq!(display.text, "\u{25CF}\u{25CF}");
    env.input.select_all();
    assert_eq!(env.input.selected_text.get(), "", "hidden in password mode");
    set_local_selection(SelectionKind::Clipboard, "unchanged");
    env.key('c' as u32, CTRL);
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some("unchanged"),
        "no copy from passwords"
    );
    env.key('x' as u32, CTRL);
    assert_eq!(env.text(), "pä", "no cut either");
    // The mask delay shows the last typed grapheme.
    env.input
        .password_mask_delay
        .set(Some(Duration::from_millis(30)));
    env.key(Keysym::END.0, 0);
    env.type_text("é");
    assert_eq!(env.input.state.display.get().text, "\u{25CF}\u{25CF}é");
    let event_loop = hypertk_core::EventLoop::current().expect("the window's loop");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while env.input.state.reveal.get().is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "the mask delay never ended"
        );
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    assert_eq!(
        env.input.state.display.get().text,
        "\u{25CF}\u{25CF}\u{25CF}"
    );
    // NoEcho shows nothing; PasswordEchoOnEdit shows the text while
    // focused.
    env.input.echo_mode.set(EchoMode::NoEcho);
    assert_eq!(env.input.state.display.get().text, "");
    env.input.echo_mode.set(EchoMode::PasswordEchoOnEdit);
    assert_eq!(env.input.state.display.get().text, "päé");
    // Display offsets map back to grapheme boundaries of the text.
    let masked = DisplayText::masked("pä", '\u{25CF}', None);
    assert_eq!(masked.to_display(1), 3);
    assert_eq!(masked.to_display(3), 6);
    assert_eq!(masked.to_text(3), 1);
    assert_eq!(masked.to_text(6), 3);
}

#[test]
fn focus_loss_finishes_editing_and_clears_the_selection() {
    install_fonts();
    let env = Env::new(false);
    let other = TextInput::new();
    env.window.add(&other);
    env.type_text("abc");
    env.input.select(0, 2);
    other.item.force_active_focus();
    assert!(!env.input.item.active_focus().get());
    assert_eq!(env.finished.get(), 1, "focus lost after an edit");
    assert_eq!(env.selection(), (2, 2), "not persistent: cleared");
    // Without an edit, focus loss does not emit.
    env.input.item.force_active_focus();
    env.input.persistent_selection.set(true);
    env.input.select(0, 1);
    other.item.force_active_focus();
    assert_eq!(env.finished.get(), 1);
    assert_eq!(env.selection(), (0, 1), "persistent selection kept");
}

#[test]
fn programmatic_cursor_and_edits() {
    install_fonts();
    let env = Env::new(false);
    env.input.text.set("hello".into());
    env.input.select(1, 3);
    env.input.cursor_position.set(4);
    assert_eq!(env.selection(), (4, 4), "writing the cursor collapses");
    env.input.insert(0, ">");
    assert_eq!(env.text(), ">hello");
    assert_eq!(env.cursor(), 5);
    assert_eq!(env.edits.get(), 1);
    env.input.remove(0, 1);
    assert_eq!(env.text(), "hello");
    env.input.undo();
    assert_eq!(env.text(), ">hello");
    env.input.redo();
    assert_eq!(env.text(), "hello");
    env.input.move_cursor_selection(1, SelectionMode::Move);
    env.input.move_cursor_selection(3, SelectionMode::Extend);
    assert_eq!(env.selection(), (1, 3));
    env.input.deselect();
    assert_eq!(env.selection(), (3, 3));
    env.input.select_word();
    assert_eq!(env.input.selected_text.get(), "hello");
    env.input.copy();
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some("hello")
    );
    env.input.cut();
    assert_eq!(env.text(), "");
    // Positions inside a grapheme snap to its start.
    env.input.text.set("e\u{301}x".into());
    env.input.cursor_position.set(2);
    assert_eq!(env.cursor(), 0);
}

#[test]
fn semantics_and_accessibility_actions() {
    install_fonts();
    let env = Env::new(false);
    env.input.text.set("hello".into());
    env.input.placeholder_text.set("Search".into());
    env.input.select(1, 3);
    let semantics = |input: &TextInput| {
        let mut out = Semantics::default();
        input
            .item
            .content()
            .expect("content")
            .semantics(&input.item, &mut out);
        out
    };
    let s = semantics(&env.input);
    assert_eq!(s.role, Role::TextInput);
    let text = s.text.expect("text content");
    assert_eq!(text.text, "hello");
    assert_eq!(
        text.selection,
        Some(TextSelection {
            anchor: 1,
            focus: 3
        })
    );
    assert_eq!(s.placeholder.as_deref(), Some("Search"));
    assert!(s.states.0 & States::FOCUSABLE.0 != 0);
    assert!(s.states.0 & States::READ_ONLY.0 == 0);
    assert!(s.actions.0 & Actions::SET_VALUE.0 != 0);
    env.input.multiline.set(true);
    assert_eq!(semantics(&env.input).role, Role::MultilineTextInput);
    env.input.multiline.set(false);
    env.input.echo_mode.set(EchoMode::Password);
    let s = semantics(&env.input);
    assert_eq!(s.role, Role::PasswordInput);
    assert!(
        s.text.is_none() && s.value.is_none(),
        "no text for passwords"
    );
    env.input.echo_mode.set(EchoMode::Normal);
    env.input.read_only.set(true);
    assert!(semantics(&env.input).states.0 & States::READ_ONLY.0 != 0);
    env.input.read_only.set(false);

    // Requests through Accessible::action.
    let accessible = env.input.item.accessible();
    accessible.action.emit(Action::SetValue("new value".into()));
    assert_eq!(env.text(), "new value");
    accessible
        .action
        .emit(Action::SetTextSelection(TextSelection {
            anchor: 0,
            focus: 3,
        }));
    assert_eq!(env.selection(), (0, 3));
    accessible
        .action
        .emit(Action::ReplaceSelectedText("old".into()));
    assert_eq!(env.text(), "old value");
}

#[test]
fn draws_text_selection_and_caret() {
    if !install_fonts() {
        eprintln!("skipped: no fonts");
        return;
    }
    let env = Env::new(false);
    env.input.text.set("hello".into());
    env.input.select(1, 3);
    env.window.headless_frame(Duration::from_millis(16));
    let scene = env.window.scene();
    let mut kinds = Vec::new();
    let mut stack = vec![scene.root()];
    while let Some(id) = stack.pop() {
        match scene.kind(id) {
            NodeKind::Text(t) => kinds.push(("text", t.color)),
            NodeKind::Rect(r) => {
                if let Fill::Solid(c) = r.fill {
                    kinds.push(("rect", c));
                }
            }
            _ => {}
        }
        stack.extend(scene.children(id).iter().copied());
    }
    let has = |k: &str, c: Color| kinds.iter().any(|(kk, cc)| *kk == k && *cc == c);
    assert!(has("text", Color::BLACK), "{kinds:?}");
    assert!(has("text", Color::WHITE), "selected glyphs: {kinds:?}");
    assert!(
        has("rect", Color::from_rgba8(0x33, 0x99, 0xff, 0xff)),
        "selection: {kinds:?}"
    );
    assert!(has("rect", Color::BLACK), "caret: {kinds:?}");
    // Implicit size: the text plus the caret.
    let natural = env.input.state.natural.get().size.width;
    assert!((env.input.item.implicit_width.get() - (natural + 2.0)).abs() < 0.01);
    assert!(env.input.item.implicit_height.get() > 0.0);
}

/// A field added to a tree keeps working when its handle is dropped (the
/// item owns the element's data until it is destroyed, as for every
/// element; the field's data used to live only as long as the handle).
#[test]
fn a_field_works_without_its_handle() {
    install_fonts();
    let env = Env::new(false);
    let item: Item = env.input.item.clone();
    let text = env.input.text.clone();
    let Env {
        window,
        input,
        _conn,
        surface,
        time,
        ..
    } = env;
    drop(input);
    let event = KeyEvent {
        time: Duration::from_millis(time.get() + 100),
        keycode: 0,
        state: KeyState::Pressed,
        modifiers: Modifiers::default(),
        keysym: Keysym(0x61),
        text: Some("a".into()),
        composing: false,
        surface: surface.clone(),
        serial: 1,
    };
    window.headless_input(&InputEvent::Key(event));
    assert!(item.active_focus().get());
    assert_eq!(text.get(), "a");
    // Destroying the item releases the data.
    let weak = Rc::downgrade(
        &window.content_item().children()[0]
            .content()
            .expect("content"),
    );
    item.destroy();
    drop(item);
    window.headless_frame(Duration::from_millis(time.get() + 200));
    assert!(
        weak.upgrade().is_none(),
        "the field's content outlived its item"
    );
}

/// Module documentation ("Implemented form"): read-only fields do not
/// accept text, deletion or paste keys (shortcuts get them); moves and copy
/// work. Undo and redo are edits too: a read-only field's text never
/// changes by a key or by `undo`/`redo` (Qt's `TextInput.readOnly`: "the
/// user cannot change the text").
#[test]
fn read_only_fields_ignore_edit_keys_and_undo() {
    install_fonts();
    let env = Env::new(false);
    env.type_text("ab");
    env.input.insert(0, "x");
    assert_eq!(env.text(), "xab");
    assert!(env.input.can_undo.get());
    env.input.read_only.set(true);
    set_local_selection(SelectionKind::Clipboard, "pasted");
    for (sym, mods, name) in [
        ('z' as u32, CTRL, "Ctrl+Z"),
        ('z' as u32, CTRL | SHIFT, "Ctrl+Shift+Z"),
        ('y' as u32, CTRL, "Ctrl+Y"),
        ('v' as u32, CTRL, "Ctrl+V"),
        ('x' as u32, CTRL, "Ctrl+X"),
        (Keysym::INSERT.0, SHIFT, "Shift+Insert"),
        (Keysym::DELETE.0, SHIFT, "Shift+Delete"),
    ] {
        assert!(!env.accepts(sym, None, mods), "{name} is not accepted");
        assert_eq!(env.text(), "xab", "{name} leaves the text");
    }
    env.input.undo();
    assert_eq!(env.text(), "xab", "undo() leaves a read-only text");
    env.input.read_only.set(false);
    env.input.undo();
    assert_eq!(env.text(), "ab", "undo works again once editable");
    env.input.read_only.set(true);
    env.input.redo();
    assert_eq!(env.text(), "ab", "redo() leaves a read-only text");
    // Moves and copy still work.
    env.key('a' as u32, CTRL);
    env.key('c' as u32, CTRL);
    assert_eq!(
        local_selection(SelectionKind::Clipboard).as_deref(),
        Some("ab")
    );
}

#[test]
fn take_text_hands_out_a_secret_and_empties_the_field() {
    install_fonts();
    let env = Env::new(false);
    env.input.echo_mode.set(EchoMode::Password);
    env.type_text("hunter");
    env.input.insert(6, "2");
    assert!(env.input.can_undo.get());
    let secret = env.input.take_text();
    assert_eq!(secret.expose(), "hunter2");
    assert_eq!(secret.len(), 7);
    assert_eq!(
        format!("{secret:?} {secret}"),
        "SecretText(..) SecretText(..)"
    );
    assert_eq!(env.text(), "");
    assert_eq!(env.cursor(), 0);
    assert!(!env.input.can_undo.get() && !env.input.can_redo.get());
    // Undo has nothing to bring back.
    env.key('z' as u32, CTRL);
    assert_eq!(env.text(), "");
    // A text set programmatically and not yet edited is taken too.
    env.input.text.set("from a program".into());
    let secret = env.input.take_text();
    assert_eq!(secret.into_string(), "from a program");
    assert_eq!(env.text(), "");
    // An empty field gives an empty secret.
    assert!(env.input.take_text().is_empty());
}
