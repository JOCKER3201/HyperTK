//! HyperTK, no upstream counterpart: keyboard focus, key events, keyboard
//! navigation and shortcuts (QML's focus model). Group B
//! (tk-interaction).
//!
//! # Focus (QML's rules)
//!
//! - Every item has `focus` (a request: "I want focus within my focus
//!   scope") and a read-only `active_focus`. A focus scope (a
//!   [`FocusScope`], `Item::set_focus_scope(true)`, and every window's
//!   content item) remembers one item with `focus` among its descendants
//!   that are not inside a nested scope: setting `focus` true on an item
//!   clears it on the scope's previous one. An item that already has
//!   `focus` and is moved into a scope that has a focus item loses its
//!   `focus` (the scope keeps its own, as in QML). The root of a tree that
//!   is not (yet) in a window acts as its scope, so `focus` can be set
//!   before the tree is shown.
//! - The active focus item of a window is found from the content item down:
//!   in each scope, its focus item; if that item is a scope, continue in
//!   it. `active_focus` is true for that item and every scope on the path,
//!   and only while the window has keyboard focus (`Window::active`).
//!   Invisible or disabled items lose active focus (the chain stops above
//!   them) and regain it when shown again, as in QML. Without a focus item
//!   the content item itself has active focus (QML's `contentItem`).
//! - `force_active_focus()` sets `focus` on the item and on every
//!   enclosing scope up to the window.
//! - The focus state settles with the reactive core: a `focus` change made
//!   inside a batch shows in `active_focus` when the batch settles.
//!   `set_focus_scope` is meant for construction (it is not tracked).
//!
//! # Key events
//!
//! `InputEvent::Key` for a window goes, in order:
//! 1. to the active focus item's key handlers ([`Item::on_key`], QML
//!    `Keys.onPressed`/`onReleased`), then its parent's, up to the content
//!    item, until one returns true (accepted);
//! 2. if not accepted, keyboard navigation: `Tab` (without Control, Alt,
//!    Logo) and `ISO_Left_Tab`/Shift+Tab move active focus to the next or
//!    previous item in the window's tab chain (effectively visible and
//!    enabled items with `active_focus_on_tab`, in tree order: depth first,
//!    children in paint order); arrow keys follow the item's
//!    [`KeyNavigation`] targets when set (QML `KeyNavigation`; the targets
//!    of the active focus item, else of its nearest ancestor that has one
//!    for that key; an invisible or disabled target is skipped through its
//!    own target in the same direction, as QML does);
//! 3. if still not accepted, the window's enabled [`Shortcut`]s: the first
//!    (in creation order) whose sequence matches the press (or repeat when
//!    `auto_repeat`) emits `activated`.
//!
//! Releases go only to step 1. `KeyboardEnter`/`KeyboardLeave` set
//! `Window::active`. Key events are handled inside one batch.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use hypertk_input::{KeyEvent, KeyState, Keysym, Modifiers};

use crate::item::{Item, WeakItem};
use crate::reactive::{Effect, Memo, Prop, Signal, Subscription, untracked};
use crate::window::Window;

#[cfg(test)]
mod tests;

/// Group B's focus props of an item (created on first use).
pub(crate) struct ItemFocus {
    /// QML `focus`.
    pub(crate) focus: Prop<bool>,
    /// QML `activeFocus` (written by the window's focus tracker).
    pub(crate) active_focus: Prop<bool>,
    /// QML `activeFocusOnTab`.
    pub(crate) on_tab: Prop<bool>,
    /// For scopes and roots: the item with `focus` in the scope.
    pub(crate) scope_focus: Prop<Option<WeakItem>>,
    /// QML `KeyNavigation`.
    pub(crate) navigation: KeyNavigation,
}

/// The focus props of `item`, created (with the registration effect) on
/// first use.
pub(crate) fn item_focus(item: &Item) -> &ItemFocus {
    let mut created = false;
    let focus = item.interaction.focus.get_or_init(|| {
        created = true;
        ItemFocus {
            focus: Prop::new(false),
            active_focus: Prop::new(false),
            on_tab: Prop::new(false),
            scope_focus: Prop::new(None),
            navigation: KeyNavigation {
                left: Prop::new(None),
                right: Prop::new(None),
                up: Prop::new(None),
                down: Prop::new(None),
                tab: Prop::new(None),
                backtab: Prop::new(None),
            },
        }
    });
    if created {
        install_registration(item, focus.focus.clone());
    }
    focus
}

/// Whether `item` currently has `focus` (no props are created).
fn has_focus(item: &Item) -> bool {
    item.interaction
        .focus
        .get()
        .is_some_and(|f| f.focus.get_untracked())
}

/// The focus scope `item` belongs to: its nearest ancestor that is a scope,
/// else the root of its tree (tracked: re-parenting changes it).
fn nearest_scope(item: &Item) -> Option<Item> {
    let mut current = item.parent();
    while let Some(node) = current {
        if node.interaction.focus_scope.get() {
            return Some(node);
        }
        let up = node.parent();
        if up.is_none() {
            return Some(node);
        }
        current = up;
    }
    None
}

/// Keeps the scope's focus item in step with the item's `focus` and its
/// place in the tree.
fn install_registration(item: &Item, focus: Prop<bool>) {
    let weak = item.downgrade();
    let mut registered: Option<WeakItem> = None;
    let mut last_focus = false;
    let effect = untracked(|| {
        crate::reactive::effect(move || {
            let Some(item) = weak.upgrade() else {
                return;
            };
            let focused = focus.get();
            let scope = if focused { nearest_scope(&item) } else { None };
            let gained = focused && !last_focus;
            last_focus = focused;
            untracked(|| {
                let scope_weak = scope.as_ref().map(Item::downgrade);
                if registered != scope_weak
                    && let Some(old) = registered.take().and_then(|w| w.upgrade())
                {
                    let slot = &item_focus(&old).scope_focus;
                    if slot.get_untracked().and_then(|w| w.upgrade()).as_ref() == Some(&item) {
                        slot.set(None);
                    }
                }
                if let Some(scope) = &scope {
                    let slot = item_focus(scope).scope_focus.clone();
                    let current = slot.get_untracked().and_then(|w| w.upgrade());
                    match current {
                        Some(current) if current == item => {}
                        Some(other)
                            if !other.is_destroyed()
                                && has_focus(&other)
                                && nearest_scope(&other).as_ref() == Some(scope) =>
                        {
                            if gained {
                                slot.set(Some(item.downgrade()));
                                item_focus(&other).focus.set(false);
                            } else {
                                // Moved into a scope that has a focus item.
                                item_focus(&item).focus.set(false);
                            }
                        }
                        _ => slot.set(Some(item.downgrade())),
                    }
                }
                registered = scope_weak;
            });
        })
    });
    item.scope().add(effect.into_subscription());
}

/// The active focus chain of a window: the content item, the scopes on the
/// path and the active focus item (last); empty while the window has no
/// keyboard focus.
fn compute_chain(window: &Window) -> Vec<WeakItem> {
    if !window.active() {
        return Vec::new();
    }
    let root = window.content_item();
    let mut chain = vec![root.downgrade()];
    let mut scope = root;
    loop {
        let candidate = item_focus(&scope)
            .scope_focus
            .get()
            .and_then(|w| w.upgrade());
        let Some(item) = candidate else {
            break;
        };
        let valid = !item.is_destroyed()
            && item_focus(&item).focus.get()
            && nearest_scope(&item).as_ref() == Some(&scope)
            && item.effective_visible()
            && item.effective_enabled();
        if !valid {
            break;
        }
        chain.push(item.downgrade());
        if item.interaction.focus_scope.get() {
            scope = item;
        } else {
            break;
        }
    }
    chain
}

impl Item {
    /// The focus request (QML `focus`; default false).
    pub fn focus(&self) -> Prop<bool> {
        ensure_window(self);
        item_focus(self).focus.clone()
    }

    /// Whether the item has active focus (read-only, tracked).
    pub fn active_focus(&self) -> Memo<bool> {
        ensure_window(self);
        item_focus(self).active_focus.read_only()
    }

    /// Gives the item active focus (see the module documentation).
    pub fn force_active_focus(&self) {
        ensure_window(self);
        crate::reactive::batch(|| {
            untracked(|| {
                // The item and every scope above it, innermost first.
                let mut path = vec![self.clone()];
                let mut current = self.parent();
                while let Some(node) = current {
                    let up = node.parent();
                    if up.is_some() && node.interaction.focus_scope.get() {
                        path.push(node.clone());
                    }
                    current = up;
                }
                for item in path {
                    if let Some(scope) = nearest_scope(&item) {
                        let slot = item_focus(&scope).scope_focus.clone();
                        let previous = slot.get_untracked().and_then(|w| w.upgrade());
                        if previous.as_ref() != Some(&item) {
                            slot.set(Some(item.downgrade()));
                            if let Some(previous) = previous {
                                item_focus(&previous).focus.set(false);
                            }
                        }
                    }
                    item_focus(&item).focus.set(true);
                }
            });
        });
    }

    /// Makes the item a focus scope (QML `FocusScope`).
    pub fn set_focus_scope(&self, scope: bool) {
        self.interaction.focus_scope.set(scope);
    }

    /// Whether the item is a focus scope.
    pub fn is_focus_scope(&self) -> bool {
        self.interaction.focus_scope.get()
    }

    /// Whether Tab can move focus to it (QML `activeFocusOnTab`; default
    /// false, true for `TextInput`).
    pub fn active_focus_on_tab(&self) -> Prop<bool> {
        item_focus(self).on_tab.clone()
    }

    /// Adds a key handler (QML `Keys.onPressed` and `onReleased`): it gets
    /// every key event while the item or a descendant has active focus and
    /// nothing below accepted it; return true to accept.
    pub fn on_key(&self, handler: impl Fn(&KeyEvent) -> bool + 'static) -> Subscription {
        let id = NEXT_KEY_HANDLER.with(|next| {
            let id = next.get();
            next.set(id + 1);
            id
        });
        self.interaction
            .keys
            .borrow_mut()
            .push((id, Rc::new(handler)));
        let weak = self.downgrade();
        Subscription::new(move || {
            if let Some(item) = weak.upgrade() {
                item.interaction.keys.borrow_mut().retain(|(i, _)| *i != id);
            }
        })
    }

    /// The item's arrow-key navigation targets (QML `KeyNavigation`).
    pub fn key_navigation(&self) -> KeyNavigation {
        item_focus(self).navigation.clone()
    }
}

thread_local! {
    static NEXT_KEY_HANDLER: Cell<u64> = const { Cell::new(1) };
}

/// Starts focus tracking in the item's window (if it has one).
fn ensure_window(item: &Item) {
    if let Some(window) = untracked(|| item.window()) {
        window.input().focus().ensure(&window);
    }
}

impl Window {
    /// The window's active focus item (tracked).
    pub fn active_focus_item(&self) -> Option<Item> {
        self.input()
            .focus()
            .ensure(self)
            .get()
            .and_then(|w| w.upgrade())
    }

    /// Moves focus to the next (`forward`) or previous item of the tab
    /// chain; returns false when the chain is empty.
    pub fn focus_next(&self, forward: bool) -> bool {
        let target = untracked(|| {
            let current = self
                .input()
                .focus()
                .ensure(self)
                .get_untracked()
                .and_then(|w| w.upgrade());
            let mut order = Vec::new();
            tree_order(&self.content_item(), &mut order);
            let position = current.and_then(|c| order.iter().position(|i| *i == c));
            let chain: Vec<usize> = (0..order.len())
                .filter(|&i| {
                    order[i]
                        .interaction
                        .focus
                        .get()
                        .is_some_and(|f| f.on_tab.get_untracked())
                })
                .collect();
            if chain.is_empty() {
                return None;
            }
            let index = if forward {
                match position {
                    Some(p) => chain.iter().copied().find(|&i| i > p).unwrap_or(chain[0]),
                    None => chain[0],
                }
            } else {
                let last = chain[chain.len() - 1];
                match position {
                    Some(p) => chain.iter().rev().copied().find(|&i| i < p).unwrap_or(last),
                    None => last,
                }
            };
            Some(order[index].clone())
        });
        match target {
            Some(item) => {
                item.force_active_focus();
                true
            }
            None => false,
        }
    }
}

/// The effectively visible and enabled items under `item` in tree order
/// (depth first, children in paint order).
fn tree_order(item: &Item, out: &mut Vec<Item>) {
    if item.is_destroyed() || !item.visible.get_untracked() || !item.enabled.get_untracked() {
        return;
    }
    out.push(item.clone());
    for child in crate::dispatch::paint_order(item) {
        tree_order(&child, out);
    }
}

/// Arrow-key and tab targets of an item (QML `KeyNavigation`). The props
/// hold weak handles.
#[derive(Clone)]
pub struct KeyNavigation {
    /// Left arrow.
    pub left: Prop<Option<WeakItem>>,
    /// Right arrow.
    pub right: Prop<Option<WeakItem>>,
    /// Up arrow.
    pub up: Prop<Option<WeakItem>>,
    /// Down arrow.
    pub down: Prop<Option<WeakItem>>,
    /// Tab (instead of the tab chain).
    pub tab: Prop<Option<WeakItem>>,
    /// Shift+Tab (instead of the tab chain).
    pub backtab: Prop<Option<WeakItem>>,
}

/// A navigation direction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
    Tab,
    Backtab,
}

impl KeyNavigation {
    fn target(&self, direction: Direction) -> &Prop<Option<WeakItem>> {
        match direction {
            Direction::Left => &self.left,
            Direction::Right => &self.right,
            Direction::Up => &self.up,
            Direction::Down => &self.down,
            Direction::Tab => &self.tab,
            Direction::Backtab => &self.backtab,
        }
    }
}

/// The props of a [`FocusScope`].
pub struct FocusScopeData {
    /// The item.
    pub item: Item,
}

element_handle! {
    /// An item that is a focus scope (QML `FocusScope`).
    FocusScope => FocusScopeData
}

impl FocusScope {
    /// A new focus scope.
    pub fn new() -> FocusScope {
        let item = Item::new();
        item.set_focus_scope(true);
        FocusScope(Rc::new(FocusScopeData { item }))
    }
}

/// A key with modifiers, as shortcuts match it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct KeyChord {
    /// The keysym, lower-cased (`Keysym::to_lower`).
    pub keysym: Keysym,
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt (Mod1).
    pub alt: bool,
    /// Logo (Mod4).
    pub logo: bool,
}

/// Qt's key names that differ from xkb's, and common xkb names (lower
/// case), with their keysyms (`xkbcommon-keysyms.h`).
const KEY_NAMES: &[(&str, u32)] = &[
    ("esc", 0xff1b),
    ("escape", 0xff1b),
    ("enter", 0xff0d),
    ("return", 0xff0d),
    ("del", 0xffff),
    ("delete", 0xffff),
    ("ins", 0xff63),
    ("insert", 0xff63),
    ("pgup", 0xff55),
    ("pageup", 0xff55),
    ("page_up", 0xff55),
    ("prior", 0xff55),
    ("pgdown", 0xff56),
    ("pagedown", 0xff56),
    ("page_down", 0xff56),
    ("next", 0xff56),
    ("backspace", 0xff08),
    ("space", 0x0020),
    ("tab", 0xff09),
    ("backtab", 0xfe20),
    ("iso_left_tab", 0xfe20),
    ("home", 0xff50),
    ("end", 0xff57),
    ("left", 0xff51),
    ("up", 0xff52),
    ("right", 0xff53),
    ("down", 0xff54),
    ("menu", 0xff67),
    ("print", 0xff61),
    ("pause", 0xff13),
    ("plus", 0x002b),
    ("minus", 0x002d),
];

/// The keysym of a character (`xkb_utf32_to_keysym` for Latin-1 and the
/// Unicode keysym range).
fn keysym_of_char(c: char) -> Keysym {
    let code = c as u32;
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) {
        Keysym(code)
    } else {
        Keysym(0x0100_0000 | code)
    }
}

/// The character of a keysym when it is Latin-1 or in the Unicode range
/// (others through `Keysym::to_char`).
fn char_of(keysym: Keysym) -> Option<char> {
    let code = keysym.0;
    if (0x20..=0x7e).contains(&code) || (0xa0..=0xff).contains(&code) {
        char::from_u32(code)
    } else if (0x0100_0000..=0x0110_ffff).contains(&code) {
        char::from_u32(code - 0x0100_0000)
    } else if (0xfd00..=0xffff).contains(&code) {
        // Function, modifier and keypad keys have no text here.
        None
    } else {
        keysym.to_char()
    }
}

/// `xkb_keysym_to_lower`, computed here for Latin-1, Unicode keysyms and
/// the function keys (which have no case), else by `Keysym::to_lower`.
fn lower(keysym: Keysym) -> Keysym {
    let code = keysym.0;
    match code {
        0x41..=0x5a => Keysym(code + 0x20),
        0xc0..=0xde if code != 0xd7 => Keysym(code + 0x20),
        0x20..=0xff => keysym,
        0xfd00..=0xffff => keysym,
        0x0100_0000..=0x0110_ffff => {
            let lowered = char::from_u32(code - 0x0100_0000)
                .and_then(|c| c.to_lowercase().next())
                .map_or(code, |c| 0x0100_0000 | c as u32);
            Keysym(lowered)
        }
        _ => keysym.to_lower(),
    }
}

impl KeyChord {
    /// Parses Qt's portable text form of one chord: modifiers `Ctrl`,
    /// `Shift`, `Alt`, `Meta`/`Super`/`Logo` joined by `+`, then a key name
    /// (a single character, or an xkb keysym name such as `Escape`,
    /// `Return`, `F5`, `Left`, `Tab`; Qt names `Esc`, `Enter`, `Del`, `Ins`,
    /// `PgUp`, `PgDown`, `Backspace`, `Space` are accepted too),
    /// case-insensitive. `None` when malformed.
    pub fn parse(text: &str) -> Option<KeyChord> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        // "Ctrl++" names the plus key.
        let (modifiers, key) = if let Some(rest) = text.strip_suffix("++") {
            (rest, "+")
        } else if text == "+" {
            ("", "+")
        } else {
            match text.rfind('+') {
                Some(index) => (&text[..index], &text[index + 1..]),
                None => ("", text),
            }
        };
        let mut chord = KeyChord {
            keysym: Keysym::NONE,
            ctrl: false,
            shift: false,
            alt: false,
            logo: false,
        };
        if !modifiers.is_empty() {
            for part in modifiers.split('+') {
                match part.trim().to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => chord.ctrl = true,
                    "shift" => chord.shift = true,
                    "alt" => chord.alt = true,
                    "meta" | "super" | "logo" | "win" => chord.logo = true,
                    _ => return None,
                }
            }
        }
        let key = key.trim();
        let mut chars = key.chars();
        let keysym = match (chars.next(), chars.next()) {
            (None, _) => return None,
            (Some(c), None) => keysym_of_char(c),
            _ => {
                let name = key.to_ascii_lowercase();
                if let Some(&(_, code)) = KEY_NAMES.iter().find(|(n, _)| *n == name) {
                    Keysym(code)
                } else if let Some(number) =
                    name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
                {
                    // XKB_KEY_F1 .. XKB_KEY_F35 are consecutive.
                    if (1..=35).contains(&number) {
                        Keysym(Keysym::F1.0 + number - 1)
                    } else {
                        return None;
                    }
                } else {
                    Keysym::from_name(key)?
                }
            }
        };
        chord.keysym = lower(keysym);
        Some(chord)
    }

    /// Whether a key event matches: the event's keysym lower-cased equals
    /// this keysym, and its effective modifiers (`depressed | latched |
    /// locked` of Shift, Control, Mod1, Mod4) equal this chord's, except
    /// that a Shift the chord does not name is ignored when the event's
    /// keysym is a printable character that is not a letter (Shift was
    /// consumed to produce it, as for `Ctrl+?`: the keymap gives `question`
    /// on Shift+slash). `ISO_Left_Tab` (Shift+Tab) matches `Shift+Tab`.
    pub fn matches(&self, keysym: Keysym, modifiers: Modifiers) -> bool {
        let mut keysym = lower(keysym);
        let mut shift = modifiers.shift();
        if keysym == Keysym::ISO_LEFT_TAB && self.keysym == Keysym::TAB {
            keysym = Keysym::TAB;
            shift = true;
        }
        if keysym != self.keysym {
            return false;
        }
        if modifiers.ctrl() != self.ctrl
            || modifiers.alt() != self.alt
            || modifiers.logo() != self.logo
        {
            return false;
        }
        if shift == self.shift {
            return true;
        }
        // Shift consumed by a printable non-letter symbol.
        shift
            && !self.shift
            && char_of(keysym).is_some_and(|c| !c.is_alphabetic() && !c.is_whitespace())
    }
}

/// The props of a [`Shortcut`].
pub struct ShortcutData {
    /// The chord (QML `sequence`; one chord, no multi-key sequences).
    pub sequence: Prop<Option<KeyChord>>,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Fire on key repeats too (default true, QML's).
    pub auto_repeat: Prop<bool>,
    /// Emitted when it fires.
    pub activated: Signal<()>,
}

handler_handle! {
    /// A keyboard shortcut of a window (QML `Shortcut` with the window
    /// context). It works while its window has keyboard focus; dropping
    /// the last handle removes it.
    Shortcut => ShortcutData
}

impl Shortcut {
    /// A shortcut of `window` for `sequence` (Qt text form, see
    /// [`KeyChord::parse`]; a malformed one logs and never fires).
    pub fn new(window: &Window, sequence: &str) -> Shortcut {
        let chord = KeyChord::parse(sequence);
        if chord.is_none() {
            log::warn!("shortcut {sequence:?} is malformed; it never fires");
        }
        let data = Rc::new(ShortcutData {
            sequence: Prop::new(chord),
            enabled: Prop::new(true),
            auto_repeat: Prop::new(true),
            activated: Signal::new(),
        });
        let focus = window.input().focus();
        let mut shortcuts = focus.shortcuts.borrow_mut();
        shortcuts.retain(|entry| entry.shortcut.strong_count() > 0);
        shortcuts.push(ShortcutEntry {
            shortcut: Rc::downgrade(&data),
        });
        Shortcut(data)
    }
}

/// Whether a key event is a press or a repeat (helpers for key handlers).
pub fn is_press(event: &KeyEvent) -> bool {
    !matches!(event.state, hypertk_input::KeyState::Released)
}

/// A shortcut registry entry (private to group B; replace freely).
pub(crate) struct ShortcutEntry {
    pub(crate) shortcut: std::rc::Weak<ShortcutData>,
}

/// Group B's per-window focus state, owned by `crate::dispatch::WindowInput`.
#[derive(Default)]
pub(crate) struct WindowFocus {
    pub(crate) shortcuts: RefCell<Vec<ShortcutEntry>>,
    tracker: OnceCell<FocusTracker>,
}

/// The effect that follows a window's active focus chain.
struct FocusTracker {
    active_item: Prop<Option<WeakItem>>,
    _effect: Effect,
}

impl WindowFocus {
    /// Starts following the window's focus chain (once); returns the
    /// active focus item prop.
    pub(crate) fn ensure(&self, window: &Window) -> Prop<Option<WeakItem>> {
        if let Some(tracker) = self.tracker.get() {
            return tracker.active_item.clone();
        }
        let active_item: Prop<Option<WeakItem>> = untracked(|| Prop::new(None));
        let out = active_item.clone();
        let weak_window = window.downgrade();
        let mut chain: Vec<WeakItem> = Vec::new();
        let effect = untracked(|| {
            crate::reactive::effect(move || {
                let new_chain = weak_window
                    .upgrade()
                    .map(|window| compute_chain(&window))
                    .unwrap_or_default();
                untracked(|| {
                    if new_chain == chain {
                        return;
                    }
                    for old in &chain {
                        if !new_chain.contains(old)
                            && let Some(item) = old.upgrade()
                        {
                            item_focus(&item).active_focus.set(false);
                        }
                    }
                    for new in &new_chain {
                        if let Some(item) = new.upgrade() {
                            item_focus(&item).active_focus.set(true);
                        }
                    }
                    out.set(new_chain.last().cloned());
                    chain = new_chain;
                });
            })
        });
        let tracker = FocusTracker {
            active_item: active_item.clone(),
            _effect: effect,
        };
        if self.tracker.set(tracker).is_err() {
            // Created re-entrantly by the effect's first run: keep that one.
            return self
                .tracker
                .get()
                .map_or(active_item, |t| t.active_item.clone());
        }
        active_item
    }
}

/// Step 2 of the key path: Tab and `KeyNavigation`. Returns whether the
/// key was used.
fn navigate(window: &Window, target: &Item, event: &KeyEvent) -> bool {
    let modifiers = event.modifiers;
    let plain = !modifiers.ctrl() && !modifiers.alt() && !modifiers.logo();
    let direction = match event.keysym {
        Keysym::TAB if plain => {
            if modifiers.shift() {
                Direction::Backtab
            } else {
                Direction::Tab
            }
        }
        Keysym::ISO_LEFT_TAB if plain => Direction::Backtab,
        Keysym::LEFT => Direction::Left,
        Keysym::RIGHT => Direction::Right,
        Keysym::UP => Direction::Up,
        Keysym::DOWN => Direction::Down,
        _ => return false,
    };
    let root = window.content_item();
    let mut node = Some(target.clone());
    while let Some(item) = node {
        let explicit = item
            .interaction
            .focus
            .get()
            .and_then(|f| f.navigation.target(direction).get_untracked())
            .and_then(|w| w.upgrade());
        if let Some(mut next) = explicit {
            // Skip targets that cannot take focus through their own target.
            for _ in 0..16 {
                if next.effective_visible() && next.effective_enabled() && !next.is_destroyed() {
                    next.force_active_focus();
                    return true;
                }
                match next
                    .interaction
                    .focus
                    .get()
                    .and_then(|f| f.navigation.target(direction).get_untracked())
                    .and_then(|w| w.upgrade())
                {
                    Some(further) => next = further,
                    None => break,
                }
            }
            return false;
        }
        if item == root {
            break;
        }
        node = item.parent();
    }
    match direction {
        Direction::Tab => window.focus_next(true),
        Direction::Backtab => window.focus_next(false),
        _ => false,
    }
}

/// A key event of a window (see the module documentation).
pub(crate) fn handle_key(window: &Window, event: &KeyEvent) {
    let focus = window.input().focus();
    let root = window.content_item();
    let target = focus
        .ensure(window)
        .get_untracked()
        .and_then(|w| w.upgrade())
        .filter(|item| !item.is_destroyed())
        .unwrap_or_else(|| root.clone());

    // 1. Key handlers from the active focus item up to the content item.
    let mut node = Some(target.clone());
    while let Some(item) = node {
        let handlers: Vec<_> = item
            .interaction
            .keys
            .borrow()
            .iter()
            .map(|(_, h)| h.clone())
            .collect();
        for handler in handlers {
            if handler(event) {
                return;
            }
        }
        if item == root {
            break;
        }
        node = item.parent();
    }
    if !is_press(event) {
        return;
    }

    // 2. Keyboard navigation.
    if navigate(window, &target, event) {
        return;
    }

    // 3. Shortcuts.
    let shortcuts: Vec<Rc<ShortcutData>> = {
        let mut entries = focus.shortcuts.borrow_mut();
        entries.retain(|entry| entry.shortcut.strong_count() > 0);
        entries
            .iter()
            .filter_map(|e| e.shortcut.upgrade())
            .collect()
    };
    for shortcut in shortcuts {
        if !shortcut.enabled.get_untracked() {
            continue;
        }
        if event.state == KeyState::Repeated && !shortcut.auto_repeat.get_untracked() {
            continue;
        }
        let Some(chord) = shortcut.sequence.get_untracked() else {
            continue;
        };
        if chord.matches(event.keysym, event.modifiers) {
            shortcut.activated.emit(());
            return;
        }
    }
}

impl Default for FocusScope {
    fn default() -> Self {
        FocusScope::new()
    }
}
