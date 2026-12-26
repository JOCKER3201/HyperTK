//! HyperTK, no upstream counterpart: tests of `crate::focus`.
//!
//! The focus cases follow the Qt documentation "Keyboard Focus in Qt
//! Quick" (focus scopes: one focus item per scope, the last one set wins,
//! a scope's focus item gets active focus only when the scope has it);
//! keysyms are `xkbcommon-keysyms.h`'s values.

use hypertk_input::{KeyState, Keysym};

use super::*;
use crate::dispatch::testing::{ALT, CTRL, Counter, Harness, LOGO, SHIFT, child};

/// `XKB_KEY_a`, `XKB_KEY_A`, `XKB_KEY_question`, `XKB_KEY_slash`, `XKB_KEY_F5`.
const KEY_A_LOWER: Keysym = Keysym(0x61);
const KEY_A_UPPER: Keysym = Keysym(0x41);
const KEY_QUESTION: Keysym = Keysym(0x3f);
const KEY_F5: Keysym = Keysym(0xffc2);

fn scope(parent: &Item) -> Item {
    let scope = FocusScope::new();
    parent.add_child(&scope);
    scope.item.clone()
}

#[test]
fn two_fields_in_two_scopes_follow_their_scopes_focus() {
    let h = Harness::new(300.0, 300.0);
    let root = h.root();
    let scope_a = scope(&root);
    let scope_b = scope(&root);
    let a1 = child(&scope_a, 0.0, 0.0, 10.0, 10.0);
    let b1 = child(&scope_b, 0.0, 0.0, 10.0, 10.0);
    a1.focus().set(true);
    b1.focus().set(true);
    // Each scope keeps its own focus item; neither scope has focus.
    assert!(a1.focus().get() && b1.focus().get());
    assert!(!a1.active_focus().get() && !b1.active_focus().get());
    assert_eq!(h.window.active_focus_item(), Some(root.clone()));

    scope_a.focus().set(true);
    assert!(scope_a.active_focus().get());
    assert!(a1.active_focus().get());
    assert!(!b1.active_focus().get());
    assert_eq!(h.window.active_focus_item(), Some(a1.clone()));

    scope_b.focus().set(true);
    assert!(!scope_a.focus().get(), "the last one set wins");
    assert!(a1.focus().get(), "a1 keeps focus within its scope");
    assert!(!a1.active_focus().get());
    assert!(b1.active_focus().get());
    assert!(scope_b.active_focus().get());
    assert!(root.active_focus().get(), "every scope on the path");
}

#[test]
fn setting_focus_in_an_inactive_scope_does_not_take_active_focus() {
    let h = Harness::new(300.0, 300.0);
    let root = h.root();
    let scope_a = scope(&root);
    let scope_b = scope(&root);
    let a1 = child(&scope_a, 0.0, 0.0, 10.0, 10.0);
    let a2 = child(&scope_a, 0.0, 0.0, 10.0, 10.0);
    let b1 = child(&scope_b, 0.0, 0.0, 10.0, 10.0);
    a1.focus().set(true);
    b1.focus().set(true);
    scope_b.focus().set(true);
    assert!(b1.active_focus().get());

    a2.focus().set(true);
    assert!(!a1.focus().get(), "one focus item per scope");
    assert!(a2.focus().get());
    assert!(!a2.active_focus().get(), "its scope is inactive");
    assert!(b1.active_focus().get());

    a2.force_active_focus();
    assert!(scope_a.focus().get());
    assert!(!scope_b.focus().get());
    assert!(a2.active_focus().get());
    assert!(!b1.active_focus().get());
    assert_eq!(h.window.active_focus_item(), Some(a2.clone()));
}

#[test]
fn active_focus_needs_the_window_focus_and_a_visible_enabled_item() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let field = child(&root, 0.0, 0.0, 10.0, 10.0);
    field.force_active_focus();
    assert!(field.active_focus().get());

    h.keyboard_focus(false);
    assert!(!field.active_focus().get());
    assert_eq!(h.window.active_focus_item(), None);
    h.keyboard_focus(true);
    assert!(field.active_focus().get());

    field.visible.set(false);
    assert!(!field.active_focus().get());
    assert!(field.focus().get(), "the request stays");
    assert_eq!(h.window.active_focus_item(), Some(root.clone()));
    field.visible.set(true);
    assert!(field.active_focus().get());
    field.enabled.set(false);
    assert!(!field.active_focus().get());
}

#[test]
fn focus_set_before_the_tree_is_shown_is_kept() {
    let h = Harness::new(300.0, 300.0);
    let panel = Item::new();
    let field = child(&panel, 0.0, 0.0, 10.0, 10.0);
    field.focus().set(true);
    h.root().add_child(&panel);
    assert!(field.active_focus().get());
}

#[test]
fn tab_moves_through_the_tab_chain_in_tree_order() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let group = child(&root, 0.0, 0.0, 100.0, 100.0);
    let t1 = child(&group, 0.0, 0.0, 10.0, 10.0);
    let plain = child(&group, 0.0, 0.0, 10.0, 10.0);
    let t2 = child(&group, 0.0, 0.0, 10.0, 10.0);
    let t3 = child(&root, 0.0, 0.0, 10.0, 10.0);
    for item in [&t1, &t2, &t3] {
        item.active_focus_on_tab().set(true);
    }
    let _ = plain;
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(t1.clone()));
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(t2.clone()));
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(t3.clone()));
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(t1.clone()), "wraps");
    // Shift+Tab arrives as ISO_Left_Tab with Shift.
    h.press_key(Keysym::ISO_LEFT_TAB, SHIFT);
    assert_eq!(h.window.active_focus_item(), Some(t3.clone()));
    h.press_key(Keysym::TAB, SHIFT);
    assert_eq!(h.window.active_focus_item(), Some(t2.clone()));
    // Hidden items leave the chain; Ctrl+Tab is no navigation.
    t3.visible.set(false);
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(t1.clone()));
    h.press_key(Keysym::TAB, CTRL);
    assert_eq!(h.window.active_focus_item(), Some(t1.clone()));
    // z order is paint order: t1 now follows t2 within the group.
    t1.z.set(1.0);
    t3.visible.set(true);
    t2.force_active_focus();
    assert!(h.window.focus_next(true));
    assert_eq!(h.window.active_focus_item(), Some(t1.clone()));
    assert!(h.window.focus_next(true));
    assert_eq!(h.window.active_focus_item(), Some(t3.clone()));
}

#[test]
fn an_empty_tab_chain_moves_nothing() {
    let h = Harness::new(300.0, 300.0);
    child(&h.root(), 0.0, 0.0, 10.0, 10.0);
    assert!(!h.window.focus_next(true));
}

#[test]
fn key_navigation_follows_the_arrow_targets() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let a = child(&root, 0.0, 0.0, 10.0, 10.0);
    let b = child(&root, 20.0, 0.0, 10.0, 10.0);
    let c = child(&root, 40.0, 0.0, 10.0, 10.0);
    a.key_navigation().right.set(Some(b.downgrade()));
    b.key_navigation().right.set(Some(c.downgrade()));
    b.key_navigation().left.set(Some(a.downgrade()));
    c.key_navigation().left.set(Some(b.downgrade()));
    a.force_active_focus();
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(h.window.active_focus_item(), Some(b.clone()));
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(h.window.active_focus_item(), Some(c.clone()));
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(h.window.active_focus_item(), Some(c.clone()), "no target");
    // A disabled target is skipped through its own target.
    b.enabled.set(false);
    a.force_active_focus();
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(h.window.active_focus_item(), Some(c.clone()));
    // An explicit tab target wins over the chain.
    c.key_navigation().tab.set(Some(a.downgrade()));
    h.press_key(Keysym::TAB, 0);
    assert_eq!(h.window.active_focus_item(), Some(a.clone()));
}

#[test]
fn keys_propagate_to_ancestors_until_accepted() {
    let mut h = Harness::new(300.0, 300.0);
    let root = h.root();
    let parent = child(&root, 0.0, 0.0, 100.0, 100.0);
    let field = child(&parent, 0.0, 0.0, 10.0, 10.0);
    let log = Counter::default();
    let l = log.clone();
    field
        .on_key(move |e| {
            l.push(format!("field {:?} {:?}", e.keysym, e.state));
            e.keysym == KEY_A_LOWER
        })
        .detach();
    let l = log.clone();
    parent
        .on_key(move |e| {
            l.push(format!("parent {:?} {:?}", e.keysym, e.state));
            e.keysym == Keysym::ESCAPE
        })
        .detach();
    let l = log.clone();
    let root_sub = root.on_key(move |e| {
        l.push(format!("root {:?}", e.keysym));
        false
    });
    field.force_active_focus();

    h.key(KEY_A_LOWER, 0, KeyState::Pressed);
    assert_eq!(log.take(), [format!("field {KEY_A_LOWER:?} Pressed")]);
    h.key(Keysym::ESCAPE, 0, KeyState::Pressed);
    assert_eq!(
        log.take(),
        [
            format!("field {:?} Pressed", Keysym::ESCAPE),
            format!("parent {:?} Pressed", Keysym::ESCAPE)
        ]
    );
    h.key(Keysym::RETURN, 0, KeyState::Released);
    assert_eq!(
        log.take(),
        [
            format!("field {:?} Released", Keysym::RETURN),
            format!("parent {:?} Released", Keysym::RETURN),
            format!("root {:?}", Keysym::RETURN)
        ]
    );
    // Dropping the subscription removes the handler.
    drop(root_sub);
    h.key(Keysym::RETURN, 0, KeyState::Pressed);
    assert_eq!(log.take().len(), 2);
}

#[test]
fn key_chords_parse_qts_text_form() {
    let chord = KeyChord::parse("Ctrl+Shift+A").expect("parses");
    assert_eq!(
        chord,
        KeyChord {
            keysym: KEY_A_LOWER,
            ctrl: true,
            shift: true,
            alt: false,
            logo: false
        }
    );
    assert_eq!(KeyChord::parse("esc"), KeyChord::parse("Escape"));
    assert_eq!(
        KeyChord::parse("Escape").map(|c| c.keysym),
        Some(Keysym::ESCAPE)
    );
    assert_eq!(KeyChord::parse("F5").map(|c| c.keysym), Some(KEY_F5));
    assert_eq!(
        KeyChord::parse("PgDown").map(|c| c.keysym),
        Some(Keysym::PAGE_DOWN)
    );
    assert_eq!(
        KeyChord::parse("Del").map(|c| c.keysym),
        Some(Keysym::DELETE)
    );
    assert_eq!(
        KeyChord::parse("Space").map(|c| c.keysym),
        Some(Keysym::SPACE)
    );
    assert_eq!(
        KeyChord::parse("Ctrl++").map(|c| (c.keysym, c.ctrl)),
        Some((Keysym(0x2b), true))
    );
    let meta = KeyChord::parse("meta+alt+return").expect("parses");
    assert!(meta.logo && meta.alt && !meta.ctrl);
    assert_eq!(meta.keysym, Keysym::RETURN);
    assert_eq!(KeyChord::parse("Ctrl+"), None);
    assert_eq!(KeyChord::parse("Hyper+A"), None);
    assert_eq!(KeyChord::parse(""), None);
}

#[test]
fn key_chords_match_with_qts_shift_rule() {
    let chord = KeyChord::parse("Ctrl+Shift+A").expect("parses");
    let mods = |m: u32| Modifiers {
        depressed: m,
        ..Modifiers::default()
    };
    // xkb gives the upper-case keysym with Shift.
    assert!(chord.matches(KEY_A_UPPER, mods(CTRL | SHIFT)));
    assert!(!chord.matches(KEY_A_LOWER, mods(CTRL)));
    assert!(!chord.matches(KEY_A_UPPER, mods(CTRL | SHIFT | ALT)));
    // Locked modifiers count too.
    assert!(chord.matches(
        KEY_A_UPPER,
        Modifiers {
            depressed: CTRL,
            locked: SHIFT,
            ..Modifiers::default()
        }
    ));

    let escape = KeyChord::parse("Escape").expect("parses");
    assert!(escape.matches(Keysym::ESCAPE, mods(0)));
    assert!(!escape.matches(Keysym::ESCAPE, mods(SHIFT)));
    assert!(!escape.matches(Keysym::ESCAPE, mods(LOGO)));

    // `?` needs Shift on most layouts: the Shift is consumed.
    let help = KeyChord::parse("Ctrl+?").expect("parses");
    assert!(help.matches(KEY_QUESTION, mods(CTRL | SHIFT)));
    assert!(help.matches(KEY_QUESTION, mods(CTRL)));
    assert!(!help.matches(KEY_QUESTION, mods(SHIFT)));

    let backtab = KeyChord::parse("Shift+Tab").expect("parses");
    assert!(backtab.matches(Keysym::ISO_LEFT_TAB, mods(SHIFT)));
}

#[test]
fn shortcuts_fire_only_when_the_focus_chain_did_not_accept_the_key() {
    let mut h = Harness::new(300.0, 300.0);
    let field = child(&h.root(), 0.0, 0.0, 10.0, 10.0);
    let accept = std::rc::Rc::new(std::cell::Cell::new(true));
    let a = accept.clone();
    field
        .on_key(move |e| e.keysym == Keysym::ESCAPE && a.get())
        .detach();
    field.force_active_focus();
    let log = Counter::default();
    let quit = Shortcut::new(&h.window, "Escape");
    let l = log.clone();
    quit.activated.connect(move |_| l.push("escape")).detach();
    let select = Shortcut::new(&h.window, "Ctrl+Shift+A");
    let l = log.clone();
    select.activated.connect(move |_| l.push("select")).detach();
    let help = Shortcut::new(&h.window, "Ctrl+?");
    let l = log.clone();
    help.activated.connect(move |_| l.push("help")).detach();

    h.press_key(Keysym::ESCAPE, 0);
    assert!(log.take().is_empty(), "the field accepted it");
    accept.set(false);
    h.press_key(Keysym::ESCAPE, 0);
    assert_eq!(log.take(), ["escape"]);
    h.press_key(KEY_A_UPPER, CTRL | SHIFT);
    assert_eq!(log.take(), ["select"]);
    h.press_key(KEY_QUESTION, CTRL | SHIFT);
    assert_eq!(log.take(), ["help"]);

    // Repeats fire with auto_repeat (default), not without.
    h.key(Keysym::ESCAPE, 0, KeyState::Repeated);
    assert_eq!(log.take(), ["escape"]);
    quit.auto_repeat.set(false);
    h.key(Keysym::ESCAPE, 0, KeyState::Repeated);
    assert!(log.take().is_empty());
    quit.enabled.set(false);
    h.press_key(Keysym::ESCAPE, 0);
    assert!(log.take().is_empty());

    // Dropping the last handle removes the shortcut.
    drop(select);
    h.press_key(KEY_A_UPPER, CTRL | SHIFT);
    assert!(log.take().is_empty());
}

#[test]
fn a_malformed_shortcut_never_fires() {
    let mut h = Harness::new(100.0, 100.0);
    let bad = Shortcut::new(&h.window, "Ctrl+");
    assert_eq!(bad.sequence.get(), None);
    let log = Counter::default();
    let l = log.clone();
    bad.activated.connect(move |_| l.push("bad")).detach();
    h.press_key(Keysym::RETURN, CTRL);
    assert!(log.take().is_empty());
}
