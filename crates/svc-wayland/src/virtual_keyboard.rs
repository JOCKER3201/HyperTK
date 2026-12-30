//! HyperTK, no upstream counterpart: a virtual keyboard that types any text
//! and named keys, written from virtual-keyboard-unstable-v1 (as vendored by
//! Hyprland 0.57.2) and the XKB text keymap format. Owner: input-method.
//! What the on-screen keyboard gets from it is what the QML shell gets from
//! the runtime's `VirtualKeyboard` (behaviour described in
//! `Modules/Keyboard/RuntimeBridge.qml`, in NEXT-CHANGES entries 14 and 17
//! and in HyperDE's runtime patch; nothing translated). Keycodes are the
//! kernel's evdev codes (`linux/input-event-codes.h`) plus 8.
//!
//! **The keymap** (private submodule `virtual_keyboard/keymap.rs`), built
//! as text (`XKB_KEYMAP_FORMAT_TEXT_V1`, keycodes 8 to 255), self-contained
//! (no includes, so no system XKB data is needed to compile it), every key
//! one level with one keysym:
//!
//! - the named keys ([`NamedKey`]) on the keycode of their key on a PC
//!   keyboard ([`NamedKey::keycode`]), so that clients that tell keys apart
//!   by keycode (Chromium's DOM code) see the key it is; `ISO_Left_Tab`
//!   (Shift+Tab on a PC) on `KEY_F24`'s keycode;
//! - never-pressed modifier keys on their PC keycodes (`Shift_L` 50,
//!   `Control_L` 37, `Alt_L` 64, `Super_L` 133) that give the keymap its
//!   modifier mapping: Shift and Control the real modifiers of that name,
//!   Alt and Super the virtual modifiers of Mod1 and Mod4, as
//!   xkeyboard-config's keymaps bind them;
//! - a never-pressed `Num_Lock` key on Num Lock's keycode (77) with the
//!   `NumLock` virtual modifier and its interpretation, and a compatibility
//!   section that declares its virtual modifiers, so that `xkbcomp` (which
//!   Xwayland runs on the forwarded keymap) accepts it;
//! - keycode 8 (evdev 0, `KEY_RESERVED`) never used;
//! - the code points of typed text on the remaining
//!   [`VirtualKeyboard::TEXT_KEYCODES`] (213) keycodes, each a free one
//!   picked at random (the keymap goes to every client and must not tell
//!   the order of the characters typed), with the keysym
//!   `xkb_utf32_to_keysym` gives (Latin-1 code points their legacy keysyms,
//!   others `0x01000000 + code point`); newline, carriage return, tab and
//!   space are typed with `Return`, `Tab` and `space`; other control
//!   characters are skipped. A shortcut's characters
//!   ([`VirtualKeyboard::type_with_modifiers`] with Control, Alt or Super)
//!   take their key on a US keyboard when that keycode is free (a capital
//!   its small letter's), for clients that match shortcuts by key.
//!
//! The keymap is sent (`keymap(1, fd, size)`, a sealed memfd holding the
//! text and its terminating NUL, `size` counting the NUL) at creation with
//! the named keys only, and again before any key whose code point it does
//! not hold yet. When one cannot be written (the memfd fails) the call
//! fails, and the next key that needs the table (or the reset) sends the
//! table's keymap first, so no key is read with a keymap that lacks it.
//!
//! **Typing.** A key is `key(time, keycode - 8, pressed)` then
//! `key(time, keycode - 8, released)`, `time` in milliseconds of
//! `CLOCK_MONOTONIC`. Modifiers go in `modifiers(depressed, 0, 0, 0)` right
//! before the keys they hold and `modifiers(0, 0, 0, 0)` right after; no
//! modifier key is pressed, so a lone modifier never reaches the
//! compositor's bindings. The connection is flushed after each call.
//!
//! **Keeping typed text out of the keymap.** 200 ms
//! ([`VirtualKeyboard::KEYMAP_RESET_DELAY`]) after the last key the code
//! points are forgotten and the keymap with the named keys only is sent
//! again; [`VirtualKeyboard::reset_keymap`] does it at once when that time
//! has passed (otherwise it leaves it to the timer). A text with more
//! different code points than there are free keycodes is typed in parts:
//! the part after a full table follows [`VirtualKeyboard::KEYMAP_RESET_DELAY`]
//! later (clients have read the keys before it), with a fresh table.
//! Calls made meanwhile queue behind it, in order.
//!
//! **Availability.** Unavailable once the manager global is removed or the
//! connection failed; keys still down are released before the keyboard's
//! `destroy` (as when it is dropped) while the connection works. A compositor that refuses the client answers
//! `create_virtual_keyboard` with the `unauthorized` protocol error, which
//! ends the connection (HyperWM's `protocols/virtual_keyboard.rs` has no
//! such check, so it does not send it).

mod keymap;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::timer::Timer;
use hypertk_core::{EventLoop, Subscription};
use hypertk_protocols::virtual_keyboard_unstable_v1::{
    CcZwpVirtualKeyboardManagerV1, CcZwpVirtualKeyboardV1,
    ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::{GlobalList, wayland};
use hypertk_wayland_client::{Connection, Sp};
use rustix::fs::{MemfdFlags, SealFlags};

use crate::error::Error;

use keymap::Table;

/// A named key, typed on the keycode of its key on a PC keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedKey {
    /// `Return`, `KEY_ENTER` (28).
    Return,
    /// `KP_Enter`, `KEY_KPENTER` (96).
    KpEnter,
    /// `BackSpace`, `KEY_BACKSPACE` (14).
    BackSpace,
    /// `Delete`, `KEY_DELETE` (111).
    Delete,
    /// `Tab`, `KEY_TAB` (15).
    Tab,
    /// `ISO_Left_Tab` (Shift+Tab on a PC), on `KEY_F24` (194), which every
    /// client knows and common keyboards do not have.
    IsoLeftTab,
    /// `Escape`, `KEY_ESC` (1).
    Escape,
    /// `space`, `KEY_SPACE` (57).
    Space,
    /// `Left`, `KEY_LEFT` (105).
    Left,
    /// `Right`, `KEY_RIGHT` (106).
    Right,
    /// `Up`, `KEY_UP` (103).
    Up,
    /// `Down`, `KEY_DOWN` (108).
    Down,
    /// `Home`, `KEY_HOME` (102).
    Home,
    /// `End`, `KEY_END` (107).
    End,
    /// `Page_Up`, `KEY_PAGEUP` (104).
    PageUp,
    /// `Page_Down`, `KEY_PAGEDOWN` (109).
    PageDown,
    /// `Insert`, `KEY_INSERT` (110).
    Insert,
    /// `F1` to `F12` (the number, 1 to 12): `KEY_F1` (59) to `KEY_F10`
    /// (68), `KEY_F11` (87), `KEY_F12` (88). Other numbers are not keys:
    /// [`NamedKey::from_name`] never makes them and [`VirtualKeyboard`]
    /// refuses them with [`Error::Invalid`].
    F(u8),
}

impl NamedKey {
    /// Every named key, in the QML runtime's order (`keyNames()`).
    pub const ALL: [NamedKey; 29] = [
        NamedKey::Return,
        NamedKey::KpEnter,
        NamedKey::BackSpace,
        NamedKey::Delete,
        NamedKey::Tab,
        NamedKey::IsoLeftTab,
        NamedKey::Escape,
        NamedKey::Space,
        NamedKey::Left,
        NamedKey::Right,
        NamedKey::Up,
        NamedKey::Down,
        NamedKey::Home,
        NamedKey::End,
        NamedKey::PageUp,
        NamedKey::PageDown,
        NamedKey::Insert,
        NamedKey::F(1),
        NamedKey::F(2),
        NamedKey::F(3),
        NamedKey::F(4),
        NamedKey::F(5),
        NamedKey::F(6),
        NamedKey::F(7),
        NamedKey::F(8),
        NamedKey::F(9),
        NamedKey::F(10),
        NamedKey::F(11),
        NamedKey::F(12),
    ];

    /// The xkb keysym name (`"Return"`, `"F1"`, ...); `None` for `F(n)`
    /// outside 1 to 12.
    pub fn name(self) -> Option<&'static str> {
        const F_NAMES: [&str; 12] = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
        ];
        Some(match self {
            NamedKey::Return => "Return",
            NamedKey::KpEnter => "KP_Enter",
            NamedKey::BackSpace => "BackSpace",
            NamedKey::Delete => "Delete",
            NamedKey::Tab => "Tab",
            NamedKey::IsoLeftTab => "ISO_Left_Tab",
            NamedKey::Escape => "Escape",
            NamedKey::Space => "space",
            NamedKey::Left => "Left",
            NamedKey::Right => "Right",
            NamedKey::Up => "Up",
            NamedKey::Down => "Down",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "Page_Up",
            NamedKey::PageDown => "Page_Down",
            NamedKey::Insert => "Insert",
            NamedKey::F(n @ 1..=12) => F_NAMES[usize::from(n - 1)],
            NamedKey::F(_) => return None,
        })
    }

    /// The key for an xkb keysym name of [`NamedKey::ALL`] (case-sensitive,
    /// as keysym names are).
    pub fn from_name(name: &str) -> Option<NamedKey> {
        NamedKey::ALL
            .into_iter()
            .find(|key| key.name() == Some(name))
    }

    /// Its XKB keycode (evdev code + 8): Return 36, KP_Enter 104, BackSpace
    /// 22, Delete 119, Tab 23, ISO_Left_Tab 202, Escape 9, space 65, Left
    /// 113, Right 114, Up 111, Down 116, Home 110, End 115, Page_Up 112,
    /// Page_Down 117, Insert 118, F1 to F10 67 to 76, F11 95, F12 96; `None`
    /// for `F(n)` outside 1 to 12.
    pub fn keycode(self) -> Option<u32> {
        // The evdev codes of `linux/input-event-codes.h`.
        let evdev = match self {
            NamedKey::Return => 28,
            NamedKey::KpEnter => 96,
            NamedKey::BackSpace => 14,
            NamedKey::Delete => 111,
            NamedKey::Tab => 15,
            NamedKey::IsoLeftTab => 194,
            NamedKey::Escape => 1,
            NamedKey::Space => 57,
            NamedKey::Left => 105,
            NamedKey::Right => 106,
            NamedKey::Up => 103,
            NamedKey::Down => 108,
            NamedKey::Home => 102,
            NamedKey::End => 107,
            NamedKey::PageUp => 104,
            NamedKey::PageDown => 109,
            NamedKey::Insert => 110,
            NamedKey::F(n @ 1..=10) => 58 + u32::from(n),
            NamedKey::F(11) => 87,
            NamedKey::F(12) => 88,
            NamedKey::F(_) => return None,
        };
        Some(evdev + 8)
    }
}

/// Modifiers held around keys: a set of Shift, Control, Alt and Super.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    /// None.
    pub const NONE: Modifiers = Modifiers(0);
    /// Shift (real modifier Shift, mask bit 0).
    pub const SHIFT: Modifiers = Modifiers(1 << 0);
    /// Control (real modifier Control, mask bit 2).
    pub const CONTROL: Modifiers = Modifiers(1 << 1);
    /// Alt (virtual modifier of Mod1, mask bit 3).
    pub const ALT: Modifiers = Modifiers(1 << 2);
    /// Super (virtual modifier of Mod4, mask bit 6).
    pub const SUPER: Modifiers = Modifiers(1 << 3);

    /// The names callers use, in the QML runtime's order
    /// (`modifierNames()`): `"Shift"`, `"Control"`, `"Alt"`, `"Super"`.
    pub const NAMES: [&'static str; 4] = ["Shift", "Control", "Alt", "Super"];

    /// The set of the names given; `Err` with the first unknown name.
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Result<Modifiers, String> {
        names.iter().try_fold(Modifiers::NONE, |set, name| {
            let modifier = match name.as_ref() {
                "Shift" => Modifiers::SHIFT,
                "Control" => Modifiers::CONTROL,
                "Alt" => Modifiers::ALT,
                "Super" => Modifiers::SUPER,
                other => return Err(other.to_owned()),
            };
            Ok(set.union(modifier))
        })
    }

    /// Both sets.
    pub fn union(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 | other.0)
    }

    /// Whether every modifier of `other` is in the set.
    pub fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the set is empty.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The real modifiers' bits for the `modifiers` request (Shift `1`,
    /// Control `4`, Mod1 `8`, Mod4 `64`: the real modifiers come first in
    /// every keymap's modifier list, Shift, Lock, Control, Mod1 to Mod5).
    pub fn mask(self) -> u32 {
        [
            (Modifiers::SHIFT, 1),
            (Modifiers::CONTROL, 1 << 2),
            (Modifiers::ALT, 1 << 3),
            (Modifiers::SUPER, 1 << 6),
        ]
        .into_iter()
        .filter(|(modifier, _)| self.contains(*modifier))
        .fold(0, |mask, (_, bit)| mask | bit)
    }

    /// Whether the set holds Control, Alt or Super (a shortcut).
    fn is_shortcut(self) -> bool {
        self.0 & (Modifiers::CONTROL.0 | Modifiers::ALT.0 | Modifiers::SUPER.0) != 0
    }
}

/// A subscribed callback, shared with the round that runs it.
type Callback<T> = Rc<RefCell<dyn FnMut(&T)>>;

/// Callbacks in subscription order. A callback runs with no borrow held, so
/// it may subscribe, unsubscribe (also itself) or drop its owner.
struct Subscribers<T> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<T>)>>,
}

impl<T> Subscribers<T> {
    fn new() -> Subscribers<T> {
        Subscribers {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        }
    }

    fn add(&self, callback: impl FnMut(&T) + 'static) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        id
    }

    fn remove(&self, id: u64) {
        // The callback may be running: it stays alive in `emit`'s snapshot.
        let removed = {
            let mut list = self.list.borrow_mut();
            list.iter()
                .position(|(other, _)| *other == id)
                .map(|index| list.remove(index))
        };
        drop(removed);
    }

    fn emit(&self, value: &T) {
        let snapshot: Vec<_> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            // Unsubscribed by an earlier callback of this round.
            if !self.list.borrow().iter().any(|(other, _)| *other == id) {
                continue;
            }
            // A callback that is running already (a nested emit) is skipped.
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(value);
            }
        }
    }
}

/// Sends buffered requests; a full socket is the event loop's business.
fn flush(conn: &Connection) {
    if let Err(error) = conn.flush()
        && error.kind() != std::io::ErrorKind::WouldBlock
    {
        log::debug!("virtual keyboard: flushing the connection failed: {error}");
    }
}

/// `CLOCK_MONOTONIC` in milliseconds (wrapping, as the protocol's `time`).
fn monotonic_millis() -> u32 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let millis = (now.tv_sec as u64)
        .wrapping_mul(1000)
        .wrapping_add(now.tv_nsec as u64 / 1_000_000);
    millis as u32
}

/// A sealed memfd holding `text` and its terminating NUL, and its size.
fn keymap_file(text: &str) -> Result<(std::os::fd::OwnedFd, u32), Error> {
    let mut bytes = Vec::with_capacity(text.len() + 1);
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    let size = u32::try_from(bytes.len()).map_err(|_| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the keymap is too large",
        ))
    })?;
    let fd = rustix::fs::memfd_create(
        "hypertk-virtual-keyboard",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(std::io::Error::from)?;
    // `pwrite` keeps the file offset at 0, where the compositor reads.
    let mut written = 0;
    while written < bytes.len() {
        match rustix::io::pwrite(&fd, &bytes[written..], written as u64) {
            Ok(0) => {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "the keymap file takes no more bytes",
                )));
            }
            Ok(count) => written += count,
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(Error::Io(error.into())),
        }
    }
    rustix::fs::fcntl_add_seals(
        &fd,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )
    .map_err(std::io::Error::from)?;
    Ok((fd, size))
}

/// One character of a text to type.
#[derive(Clone, Copy, Debug)]
enum Item {
    /// A fixed key (newline, tab, space): its XKB keycode.
    Fixed(u32),
    /// A code point that needs a key in the table.
    Char(char),
}

impl Item {
    /// How `c` is typed; `None` for a control character that is skipped.
    fn of(c: char) -> Option<Item> {
        match c {
            '\n' | '\r' => NamedKey::Return.keycode().map(Item::Fixed),
            '\t' => NamedKey::Tab.keycode().map(Item::Fixed),
            ' ' => NamedKey::Space.keycode().map(Item::Fixed),
            c if c.is_control() => None,
            c => Some(Item::Char(c)),
        }
    }
}

/// A call waiting in the queue.
enum Op {
    /// The characters of a text still to type, with the modifiers held.
    Text {
        items: VecDeque<Item>,
        modifiers: Modifiers,
    },
    /// A named key pressed and released with the modifiers held.
    Key { keycode: u32, modifiers: Modifiers },
    /// A named key pressed and held.
    Press(u32),
    /// A held key released.
    Release(u32),
}

struct Inner {
    conn: Connection,
    manager: RefCell<Option<Sp<CcZwpVirtualKeyboardManagerV1>>>,
    keyboard: RefCell<Option<Sp<CcZwpVirtualKeyboardV1>>>,
    /// A registry of its own: `global_remove` of the manager (the App's
    /// `GlobalList` has one removal handler, which `hypertk::Screens` uses).
    registry: RefCell<Option<Sp<wayland::CcWlRegistry>>>,
    available: Cell<bool>,
    table: RefCell<Table>,
    /// The compositor may not have the table's keymap: the last one could
    /// not be sent (the memfd failed). The next key that needs the table, or
    /// the reset, sends it, so no key is typed on a keymap the compositor
    /// does not have.
    stale: Cell<bool>,
    queue: RefCell<VecDeque<Op>>,
    /// The rest of a text waits for a fresh table (the timer).
    waiting: Cell<bool>,
    /// Keys held by `key_press` (as called; their presses may still wait in
    /// the queue).
    held: RefCell<Vec<NamedKey>>,
    /// Keycodes whose press was sent and whose release was not.
    down: RefCell<Vec<u32>>,
    last_key: Cell<Option<Instant>>,
    last_time: Cell<u32>,
    timer: RefCell<Option<Timer>>,
    subscribers: Subscribers<bool>,
    warned: Cell<bool>,
}

impl Inner {
    /// The keyboard when it can type; otherwise [`Error::Gone`] (and the
    /// availability turns false when the connection failed).
    fn usable(this: &Rc<Inner>) -> Result<Sp<CcZwpVirtualKeyboardV1>, Error> {
        if this.available.get() && this.conn.get_error().is_some() {
            Inner::lose(this, "the connection failed");
        }
        let keyboard = this
            .available
            .get()
            .then(|| this.keyboard.borrow().clone())
            .flatten();
        if keyboard.is_none() && !this.warned.replace(true) {
            log::warn!("virtual keyboard: refused while unavailable");
        }
        keyboard.ok_or(Error::Gone)
    }

    /// Turns unavailable (the manager global was removed, or the connection
    /// failed): the queue is dropped, the keyboard destroyed.
    fn lose(this: &Rc<Inner>, why: &str) {
        if !this.available.replace(false) {
            return;
        }
        log::debug!("virtual keyboard: unavailable ({why})");
        this.queue.borrow_mut().clear();
        this.waiting.set(false);
        this.held.borrow_mut().clear();
        let down = std::mem::take(&mut *this.down.borrow_mut());
        if let Some(timer) = this.timer.borrow().as_ref() {
            timer.stop();
        }
        let keyboard = this.keyboard.borrow_mut().take();
        if let Some(keyboard) = &keyboard
            && this.conn.get_error().is_none()
        {
            // The keyboard object outlives its manager's global: keys still
            // down are released, as when it is dropped, so that no client
            // sees them held.
            for keycode in down {
                keyboard.send_key(this.time(), keycode - 8, 0);
            }
        }
        // Dropping the last handle of the proxy sends `destroy`.
        drop(keyboard);
        let manager = this.manager.borrow_mut().take();
        drop(manager);
        flush(&this.conn);
        this.subscribers.emit(&false);
    }

    /// Sends the keymap of the current table.
    fn send_keymap(&self, keyboard: &CcZwpVirtualKeyboardV1) -> Result<(), Error> {
        let text = self.table.borrow().text();
        let (fd, size) = keymap_file(&text).inspect_err(|_| self.stale.set(true))?;
        keyboard.send_keymap(1, fd.as_fd(), size);
        self.stale.set(false);
        log::debug!("virtual keyboard: keymap of {size} bytes sent");
        Ok(())
    }

    /// The `time` of the next key: never earlier than the last one.
    fn time(&self) -> u32 {
        let now = monotonic_millis();
        let last = self.last_time.get();
        // Ahead of the last time (or wrapped around, after 49 days).
        let time = if now.wrapping_sub(last) < 1 << 31 {
            now
        } else {
            last
        };
        self.last_time.set(time);
        time
    }

    fn send_key(&self, keyboard: &CcZwpVirtualKeyboardV1, keycode: u32, pressed: bool) {
        let time = self.time();
        keyboard.send_key(time, keycode - 8, u32::from(pressed));
        let mut down = self.down.borrow_mut();
        if pressed {
            down.push(keycode);
        } else if let Some(index) = down.iter().position(|other| *other == keycode) {
            down.remove(index);
        }
    }

    /// Presses and releases `keycodes` with `modifiers` held around them.
    fn send_keys(&self, keyboard: &CcZwpVirtualKeyboardV1, keycodes: &[u32], modifiers: Modifiers) {
        if keycodes.is_empty() {
            return;
        }
        if !modifiers.is_empty() {
            keyboard.send_modifiers(modifiers.mask(), 0, 0, 0);
        }
        for keycode in keycodes {
            self.send_key(keyboard, *keycode, true);
            self.send_key(keyboard, *keycode, false);
        }
        if !modifiers.is_empty() {
            keyboard.send_modifiers(0, 0, 0, 0);
        }
        self.last_key.set(Some(Instant::now()));
    }

    /// Types as much of `items` as the table takes (sending the keymap first
    /// when it changed); the rest stays in `items`.
    fn type_part(
        &self,
        keyboard: &CcZwpVirtualKeyboardV1,
        items: &mut VecDeque<Item>,
        modifiers: Modifiers,
    ) -> Result<(), Error> {
        let shortcut = modifiers.is_shortcut();
        let mut changed = self.stale.get();
        let mut count = 0;
        {
            let mut table = self.table.borrow_mut();
            for item in items.iter() {
                if let Item::Char(c) = item {
                    let preferred = if shortcut {
                        keymap::us_keycode(*c)
                    } else {
                        None
                    };
                    match table.insert(*c, preferred) {
                        Some((_, inserted)) => changed |= inserted,
                        None => break,
                    }
                }
                count += 1;
            }
        }
        if changed {
            self.send_keymap(keyboard)?;
        }
        let keycodes: Vec<u32> = {
            let table = self.table.borrow();
            items
                .drain(..count)
                .filter_map(|item| match item {
                    Item::Fixed(keycode) => Some(keycode),
                    Item::Char(c) => table.keycode(c),
                })
                .collect()
        };
        self.send_keys(keyboard, &keycodes, modifiers);
        Ok(())
    }

    /// Runs the queue until it is empty or a text waits for a fresh table.
    /// An error belongs to the call that was first in the queue (it is
    /// dropped).
    fn drain(this: &Rc<Inner>) -> Result<(), Error> {
        let result = Inner::drain_queue(this);
        flush(&this.conn);
        result
    }

    fn drain_queue(this: &Rc<Inner>) -> Result<(), Error> {
        let mut typed = false;
        loop {
            if this.waiting.get() {
                return Ok(());
            }
            let Some(keyboard) = this.keyboard.borrow().clone() else {
                this.queue.borrow_mut().clear();
                return Err(Error::Gone);
            };
            let op = this.queue.borrow_mut().pop_front();
            let Some(op) = op else {
                break;
            };
            match op {
                Op::Text {
                    mut items,
                    modifiers,
                } => {
                    this.type_part(&keyboard, &mut items, modifiers)?;
                    typed = true;
                    if !items.is_empty() {
                        // The table is full: the rest follows with a fresh
                        // one, once clients have read the keys before it.
                        this.queue
                            .borrow_mut()
                            .push_front(Op::Text { items, modifiers });
                        this.waiting.set(true);
                        if let Some(timer) = this.timer.borrow().as_ref() {
                            timer.start(VirtualKeyboard::KEYMAP_RESET_DELAY);
                        }
                        return Ok(());
                    }
                }
                Op::Key { keycode, modifiers } => {
                    this.send_keys(&keyboard, &[keycode], modifiers);
                    typed = true;
                }
                Op::Press(keycode) => {
                    this.send_key(&keyboard, keycode, true);
                    this.last_key.set(Some(Instant::now()));
                    typed = true;
                }
                Op::Release(keycode) => {
                    this.send_key(&keyboard, keycode, false);
                    this.last_key.set(Some(Instant::now()));
                    typed = true;
                }
            }
        }
        if typed && let Some(timer) = this.timer.borrow().as_ref() {
            timer.start(VirtualKeyboard::KEYMAP_RESET_DELAY);
        }
        Ok(())
    }

    /// Takes the code points out of the keymap and sends it.
    fn reset(this: &Rc<Inner>) {
        if this.table.borrow().is_empty() && !this.stale.get() {
            return;
        }
        this.table.borrow_mut().clear();
        let Some(keyboard) = this.keyboard.borrow().clone() else {
            return;
        };
        if let Err(error) = this.send_keymap(&keyboard) {
            log::warn!("virtual keyboard: the keymap could not be reset: {error}");
        }
        flush(&this.conn);
    }

    /// The timer: the rest of a text after a full table, or the keymap's
    /// hygiene after the last key.
    fn on_timer(weak: &Weak<Inner>) {
        let Some(this) = weak.upgrade() else {
            return;
        };
        if !this.available.get() {
            return;
        }
        if this.waiting.replace(false) {
            this.table.borrow_mut().clear();
            if let Err(error) = Inner::drain(&this) {
                log::warn!("virtual keyboard: the rest of a text was not typed: {error}");
            }
            return;
        }
        // Not while a key is held: its release restarts the timer.
        if !this.held.borrow().is_empty() {
            return;
        }
        Inner::reset(&this);
    }

    /// Queues `op` and runs the queue.
    fn enqueue(this: &Rc<Inner>, op: Op) -> Result<(), Error> {
        this.queue.borrow_mut().push_back(op);
        Inner::drain(this)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.get_mut().take() {
            timer.stop();
        }
        if let Some(keyboard) = self.keyboard.get_mut().take() {
            // Keys still down are released, so that no client sees them held.
            let down = std::mem::take(self.down.get_mut());
            for keycode in down {
                keyboard.send_key(monotonic_millis(), keycode - 8, 0);
            }
            // Dropping the last handle of the proxy sends `destroy`.
            drop(keyboard);
        }
        drop(self.manager.get_mut().take());
        flush(&self.conn);
    }
}

/// The virtual keyboard of a seat. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct VirtualKeyboard {
    inner: Rc<Inner>,
}

impl fmt::Debug for VirtualKeyboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VirtualKeyboard")
            .field("available", &self.inner.available.get())
            .finish_non_exhaustive()
    }
}

impl VirtualKeyboard {
    /// How long after the last key the typed code points leave the keymap,
    /// and how long the part of a text after a full table waits.
    pub const KEYMAP_RESET_DELAY: Duration = Duration::from_millis(200);

    /// How many keycodes code points can take at a time: 8 to 255 without
    /// keycode 8, the 29 named keys, the 4 modifier keys and Num_Lock.
    pub const TEXT_KEYCODES: usize = 213;

    /// Binds `zwp_virtual_keyboard_manager_v1` (`1`) on `conn` (the
    /// `App`'s), creates the virtual keyboard of `seat` and sends the keymap
    /// of the named keys. Needs the thread's `hypertk_core::EventLoop` (its
    /// timers). Errors: [`Error::Bind`] without the global (the QML
    /// runtime's `"protocol"`), [`Error::Unsupported`] without an event
    /// loop on the thread, [`Error::Io`] when the memfd fails,
    /// [`Error::Gone`] when the connection failed.
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        seat: &Sp<wayland::CcWlSeat>,
    ) -> Result<VirtualKeyboard, Error> {
        if conn.get_error().is_some() {
            return Err(Error::Gone);
        }
        let interface = &ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE;
        let info = globals
            .find(interface.name)
            .ok_or(hypertk_protocols::BindError::Missing(interface.name))?;
        let event_loop = EventLoop::current().ok_or_else(|| {
            Error::Unsupported(
                "the virtual keyboard needs the thread's hypertk_core::EventLoop".to_owned(),
            )
        })?;
        let manager =
            CcZwpVirtualKeyboardManagerV1::new(globals.bind_global(&info, interface, 1..=1)?);
        let keyboard = manager
            .send_create_virtual_keyboard(seat)
            .map(CcZwpVirtualKeyboardV1::new)
            .ok_or(Error::Gone)?;
        let inner = Rc::new_cyclic(|weak: &Weak<Inner>| {
            let timer = {
                let weak = weak.clone();
                Timer::new(&event_loop, move || Inner::on_timer(&weak)).ok()
            };
            Inner {
                conn: conn.clone(),
                manager: RefCell::new(Some(manager)),
                keyboard: RefCell::new(Some(keyboard.clone())),
                registry: RefCell::new(None),
                available: Cell::new(true),
                table: RefCell::new(Table::new()),
                stale: Cell::new(false),
                queue: RefCell::new(VecDeque::new()),
                waiting: Cell::new(false),
                held: RefCell::new(Vec::new()),
                down: RefCell::new(Vec::new()),
                last_key: Cell::new(None),
                last_time: Cell::new(0),
                timer: RefCell::new(timer),
                subscribers: Subscribers::new(),
                warned: Cell::new(false),
            }
        });
        if inner.timer.borrow().is_none() {
            return Err(Error::Unsupported(
                "the event loop gave no timer".to_owned(),
            ));
        }
        inner.send_keymap(&keyboard)?;
        // The manager's removal, watched on a registry of its own.
        let display = wayland::CcWlDisplay::new(conn.display().create_wrapper());
        if let Some(proxy) = display.send_get_registry() {
            let registry = wayland::CcWlRegistry::new(proxy);
            let weak = Rc::downgrade(&inner);
            let name = info.name;
            registry.set_global_remove(move |_, removed| {
                if removed == name
                    && let Some(inner) = weak.upgrade()
                {
                    Inner::lose(&inner, "the manager global was removed");
                }
            });
            *inner.registry.borrow_mut() = Some(registry);
        }
        flush(conn);
        Ok(VirtualKeyboard { inner })
    }

    /// Whether it can type.
    pub fn is_available(&self) -> bool {
        self.inner.available.get() && self.inner.conn.get_error().is_none()
    }

    /// Types every character of `text`, each one press and release (see the
    /// module docs). Errors: [`Error::Invalid`] when nothing is left to
    /// type, [`Error::Gone`] while unavailable, [`Error::Io`] when the
    /// keymap cannot be written.
    pub fn type_text(&self, text: &str) -> Result<(), Error> {
        self.type_with_modifiers(text, Modifiers::NONE)
    }

    /// Types `text` with `modifiers` held (`type_with_modifiers("c",
    /// Modifiers::CONTROL)` is Ctrl+C; with Control, Alt or Super the
    /// characters take their US keys when free). Errors as
    /// [`VirtualKeyboard::type_text`].
    pub fn type_with_modifiers(&self, text: &str, modifiers: Modifiers) -> Result<(), Error> {
        let items: VecDeque<Item> = text.chars().filter_map(Item::of).collect();
        if items.is_empty() {
            return Err(Error::Invalid("the text holds nothing to type".to_owned()));
        }
        Inner::usable(&self.inner)?;
        // Never the text itself: it may be a password.
        log::debug!("virtual keyboard: typing {} keys", items.len());
        Inner::enqueue(&self.inner, Op::Text { items, modifiers })
    }

    /// Presses and releases `key`. Errors: [`Error::Invalid`] for an `F(n)`
    /// that is no key, [`Error::Gone`] while unavailable.
    pub fn key(&self, key: NamedKey) -> Result<(), Error> {
        self.key_with_modifiers(key, Modifiers::NONE)
    }

    /// Presses and releases `key` with `modifiers` held
    /// (`key_with_modifiers(NamedKey::Left, Modifiers::SHIFT)` extends the
    /// selection by one character). Errors as [`VirtualKeyboard::key`].
    pub fn key_with_modifiers(&self, key: NamedKey, modifiers: Modifiers) -> Result<(), Error> {
        let keycode = keycode_of(key)?;
        Inner::usable(&self.inner)?;
        Inner::enqueue(&self.inner, Op::Key { keycode, modifiers })
    }

    /// Presses `key` and holds it; [`VirtualKeyboard::key_release`] must
    /// follow. Errors as [`VirtualKeyboard::key`]; [`Error::Invalid`] when
    /// it is held already.
    pub fn key_press(&self, key: NamedKey) -> Result<(), Error> {
        let keycode = keycode_of(key)?;
        Inner::usable(&self.inner)?;
        if self.inner.held.borrow().contains(&key) {
            return Err(Error::Invalid(format!("{key:?} is held already")));
        }
        self.inner.held.borrow_mut().push(key);
        Inner::enqueue(&self.inner, Op::Press(keycode))
    }

    /// Releases a key held by [`VirtualKeyboard::key_press`]. Errors:
    /// [`Error::Invalid`] when it is not held.
    pub fn key_release(&self, key: NamedKey) -> Result<(), Error> {
        let keycode = keycode_of(key)?;
        let index = self
            .inner
            .held
            .borrow()
            .iter()
            .position(|other| *other == key);
        let Some(index) = index else {
            return Err(Error::Invalid(format!("{key:?} is not held")));
        };
        self.inner.held.borrow_mut().remove(index);
        Inner::usable(&self.inner)?;
        Inner::enqueue(&self.inner, Op::Release(keycode))
    }

    /// Takes the typed code points out of the keymap at once when
    /// [`VirtualKeyboard::KEYMAP_RESET_DELAY`] has passed since the last
    /// key (otherwise its timer does it). Call it when the text field
    /// changes, after typing into a password field and when the on-screen
    /// keyboard hides.
    pub fn reset_keymap(&self) {
        let inner = &self.inner;
        if !inner.available.get() || inner.waiting.get() || !inner.held.borrow().is_empty() {
            return;
        }
        let passed = inner
            .last_key
            .get()
            .is_none_or(|last| last.elapsed() >= VirtualKeyboard::KEYMAP_RESET_DELAY);
        if passed && (!inner.table.borrow().is_empty() || inner.stale.get()) {
            if let Some(timer) = inner.timer.borrow().as_ref() {
                timer.stop();
            }
            Inner::reset(inner);
        }
    }

    /// Calls `callback` with the new availability whenever it changes.
    pub fn subscribe(&self, callback: impl FnMut(&bool) + 'static) -> Subscription {
        let id = self.inner.subscribers.add(callback);
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.remove(id);
            }
        })
    }
}

/// The keycode of `key`, or [`Error::Invalid`] for an `F(n)` that is no key.
fn keycode_of(key: NamedKey) -> Result<u32, Error> {
    key.keycode()
        .ok_or_else(|| Error::Invalid(format!("{key:?} is no key")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_have_names_and_pc_keycodes() {
        for key in NamedKey::ALL {
            let name = key.name().expect("name");
            assert_eq!(NamedKey::from_name(name), Some(key));
            assert!(key.keycode().is_some());
        }
        assert_eq!(NamedKey::F(0).name(), None);
        assert_eq!(NamedKey::F(13).keycode(), None);
        assert_eq!(NamedKey::from_name("F13"), None);
        assert_eq!(NamedKey::from_name("return"), None);
    }

    #[test]
    fn modifier_masks_are_the_real_modifiers() {
        assert_eq!(Modifiers::SHIFT.mask(), 1);
        assert_eq!(Modifiers::CONTROL.mask(), 4);
        assert_eq!(Modifiers::ALT.mask(), 8);
        assert_eq!(Modifiers::SUPER.mask(), 64);
        assert_eq!(
            Modifiers::from_names(&Modifiers::NAMES).map(Modifiers::mask),
            Ok(1 | 4 | 8 | 64)
        );
        assert_eq!(Modifiers::from_names::<&str>(&[]), Ok(Modifiers::NONE));
        assert!(Modifiers::CONTROL.is_shortcut());
        assert!(!Modifiers::SHIFT.is_shortcut());
    }

    #[test]
    fn control_characters_are_skipped_and_whitespace_has_keys() {
        assert!(matches!(Item::of('\n'), Some(Item::Fixed(36))));
        assert!(matches!(Item::of('\r'), Some(Item::Fixed(36))));
        assert!(matches!(Item::of('\t'), Some(Item::Fixed(23))));
        assert!(matches!(Item::of(' '), Some(Item::Fixed(65))));
        assert!(Item::of('\u{7}').is_none());
        assert!(Item::of('\u{85}').is_none());
        assert!(matches!(Item::of('ż'), Some(Item::Char('ż'))));
    }
}
