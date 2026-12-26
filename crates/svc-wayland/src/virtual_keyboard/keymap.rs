//! HyperTK, no upstream counterpart: the virtual keyboard's keymap, written
//! from the XKB text keymap format (`XKB_KEYMAP_FORMAT_TEXT_V1`, as
//! libxkbcommon's documentation describes it), xkeyboard-config's
//! conventions for the modifier keys and Linux's `linux/input-event-codes.h`
//! for the keycodes of the keys on a PC keyboard.
//!
//! The keymap is self-contained (no `include`), one group, every key of the
//! one-level type with one keysym. The fixed keys (the named keys, the four
//! never-pressed modifier keys and Num Lock) are in every keymap; the code
//! points of typed text take the remaining keycodes (but 8), each on a free
//! keycode drawn at random, or on its key of a US keyboard when a shortcut
//! asks for it and that keycode is free.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::hash::{BuildHasher, Hasher};

use super::NamedKey;

/// The lowest XKB keycode (evdev code 0, `KEY_RESERVED`, never used).
pub(super) const MIN_KEYCODE: u32 = 8;
/// The highest XKB keycode.
pub(super) const MAX_KEYCODE: u32 = 255;

/// The never-pressed keys that give the keymap its modifier mapping: XKB
/// keycode, keysym name, real modifier of its `modifier_map` line.
const MODIFIER_KEYS: [(u32, &str, &str); 5] = [
    // KEY_LEFTSHIFT (42).
    (50, "Shift_L", "Shift"),
    // KEY_LEFTCTRL (29).
    (37, "Control_L", "Control"),
    // KEY_LEFTALT (56).
    (64, "Alt_L", "Mod1"),
    // KEY_LEFTMETA (125).
    (133, "Super_L", "Mod4"),
    // KEY_NUMLOCK (69).
    (77, "Num_Lock", "Mod2"),
];

/// The XKB keycode a character has on a US keyboard (evdev code + 8): the
/// letters (a capital on its small letter's key), the digits and the
/// symbols, shifted ones on their key's. `None` for any other character.
pub(super) fn us_keycode(c: char) -> Option<u32> {
    let evdev = match c.to_ascii_lowercase() {
        '1' | '!' => 2,
        '2' | '@' => 3,
        '3' | '#' => 4,
        '4' | '$' => 5,
        '5' | '%' => 6,
        '6' | '^' => 7,
        '7' | '&' => 8,
        '8' | '*' => 9,
        '9' | '(' => 10,
        '0' | ')' => 11,
        '-' | '_' => 12,
        '=' | '+' => 13,
        'q' => 16,
        'w' => 17,
        'e' => 18,
        'r' => 19,
        't' => 20,
        'y' => 21,
        'u' => 22,
        'i' => 23,
        'o' => 24,
        'p' => 25,
        '[' | '{' => 26,
        ']' | '}' => 27,
        'a' => 30,
        's' => 31,
        'd' => 32,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        ';' | ':' => 39,
        '\'' | '"' => 40,
        '`' | '~' => 41,
        '\\' | '|' => 43,
        'z' => 44,
        'x' => 45,
        'c' => 46,
        'v' => 47,
        'b' => 48,
        'n' => 49,
        'm' => 50,
        ',' | '<' => 51,
        '.' | '>' => 52,
        '/' | '?' => 53,
        _ => return None,
    };
    Some(evdev + 8)
}

/// Whether `keycode` belongs to the fixed keys (or is keycode 8).
pub(super) fn is_fixed(keycode: u32) -> bool {
    keycode == MIN_KEYCODE
        || MODIFIER_KEYS.iter().any(|(fixed, _, _)| *fixed == keycode)
        || NamedKey::ALL
            .iter()
            .any(|key| key.keycode() == Some(keycode))
}

/// The keysym name of a code point: `U` and its hexadecimal value, which
/// libxkbcommon and `xkbcomp` read as the code point's legacy keysym for
/// Latin-1 and as `0x01000000 + code point` otherwise.
fn keysym_name(c: char) -> String {
    format!("U{:04X}", u32::from(c))
}

/// The keymap's code point table and its random numbers.
pub(super) struct Table {
    by_keycode: BTreeMap<u32, char>,
    by_char: HashMap<char, u32>,
    rng: Rng,
}

impl Table {
    /// An empty table with a PRNG seeded from the operating system.
    pub(super) fn new() -> Table {
        Table {
            by_keycode: BTreeMap::new(),
            by_char: HashMap::new(),
            rng: Rng::from_os(),
        }
    }

    /// Whether no code point is held.
    pub(super) fn is_empty(&self) -> bool {
        self.by_char.is_empty()
    }

    /// The keycode holding `c`.
    pub(super) fn keycode(&self, c: char) -> Option<u32> {
        self.by_char.get(&c).copied()
    }

    /// Forgets every code point.
    pub(super) fn clear(&mut self) {
        self.by_keycode.clear();
        self.by_char.clear();
    }

    fn is_free(&self, keycode: u32) -> bool {
        (MIN_KEYCODE..=MAX_KEYCODE).contains(&keycode)
            && !is_fixed(keycode)
            && !self.by_keycode.contains_key(&keycode)
    }

    fn assign(&mut self, c: char, keycode: u32) {
        if let Some(old) = self.by_char.insert(c, keycode) {
            self.by_keycode.remove(&old);
        }
        self.by_keycode.insert(keycode, c);
    }

    /// Puts `c` into the table: on `preferred` when that keycode is free
    /// (moving it there when it is held elsewhere), else where it is held
    /// already, else on a random free keycode. Returns its keycode and
    /// whether the table changed; `None` when it is full.
    pub(super) fn insert(&mut self, c: char, preferred: Option<u32>) -> Option<(u32, bool)> {
        if let Some(preferred) = preferred {
            if self.keycode(c) == Some(preferred) {
                return Some((preferred, false));
            }
            if self.is_free(preferred) {
                self.assign(c, preferred);
                return Some((preferred, true));
            }
        }
        if let Some(keycode) = self.keycode(c) {
            return Some((keycode, false));
        }
        let free: Vec<u32> = (MIN_KEYCODE..=MAX_KEYCODE)
            .filter(|keycode| self.is_free(*keycode))
            .collect();
        if free.is_empty() {
            return None;
        }
        let keycode = free[self.rng.below(free.len())];
        self.assign(c, keycode);
        Some((keycode, true))
    }

    /// The keymap text (without the terminating NUL).
    pub(super) fn text(&self) -> String {
        // Every used keycode with its keysym name, in keycode order.
        let mut keys: BTreeMap<u32, String> = BTreeMap::new();
        for key in NamedKey::ALL {
            if let (Some(keycode), Some(name)) = (key.keycode(), key.name()) {
                keys.insert(keycode, name.to_owned());
            }
        }
        for (keycode, name, _) in MODIFIER_KEYS {
            keys.insert(keycode, name.to_owned());
        }
        for (keycode, c) in &self.by_keycode {
            keys.insert(*keycode, keysym_name(*c));
        }

        let mut out = String::with_capacity(4096 + 64 * keys.len());
        out.push_str("xkb_keymap {\n");

        out.push_str("xkb_keycodes \"hypertk\" {\n");
        let _ = writeln!(out, "\tminimum = {MIN_KEYCODE};");
        let _ = writeln!(out, "\tmaximum = {MAX_KEYCODE};");
        for keycode in keys.keys() {
            let _ = writeln!(out, "\t<I{keycode}> = {keycode};");
        }
        out.push_str("\tindicator 1 = \"Num Lock\";\n");
        out.push_str("};\n");

        out.push_str("xkb_types \"hypertk\" {\n");
        out.push_str("\ttype \"ONE_LEVEL\" {\n");
        out.push_str("\t\tmodifiers = none;\n");
        out.push_str("\t\tlevel_name[Level1] = \"Any\";\n");
        out.push_str("\t};\n");
        out.push_str("};\n");

        out.push_str("xkb_compat \"hypertk\" {\n");
        out.push_str("\tvirtual_modifiers NumLock,Alt,Super;\n");
        out.push_str("\tinterpret Num_Lock+AnyOfOrNone(all) {\n");
        out.push_str("\t\tvirtualModifier = NumLock;\n");
        out.push_str("\t\taction = LockMods(modifiers = NumLock);\n");
        out.push_str("\t};\n");
        for (keysym, vmod) in [("Alt_L", "Alt"), ("Super_L", "Super")] {
            let _ = writeln!(out, "\tinterpret {keysym}+AnyOfOrNone(all) {{");
            let _ = writeln!(out, "\t\tvirtualModifier = {vmod};");
            out.push_str("\t\taction = SetMods(modifiers = modMapMods, clearLocks);\n");
            out.push_str("\t};\n");
        }
        out.push_str("\tindicator \"Num Lock\" {\n");
        out.push_str("\t\twhichModState = locked;\n");
        out.push_str("\t\tmodifiers = NumLock;\n");
        out.push_str("\t};\n");
        out.push_str("};\n");

        out.push_str("xkb_symbols \"hypertk\" {\n");
        for (keycode, name) in &keys {
            let _ = writeln!(
                out,
                "\tkey <I{keycode}> {{ type = \"ONE_LEVEL\", symbols[Group1] = [ {name} ] }};"
            );
        }
        for (_, keysym, real) in MODIFIER_KEYS {
            let _ = writeln!(out, "\tmodifier_map {real} {{ {keysym} }};");
        }
        out.push_str("};\n");

        out.push_str("};\n");
        out
    }
}

/// xorshift64* (Marsaglia's xorshift with Vigna's multiplier), seeded from
/// the operating system's randomness through std's `RandomState` keys.
pub(super) struct Rng(u64);

impl Rng {
    fn from_os() -> Rng {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(0x6879_7065_7274_6b21);
        Rng::from_seed(hasher.finish())
    }

    fn from_seed(seed: u64) -> Rng {
        // The state must not be 0.
        Rng(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number below `n` (`n` > 0), without modulo bias.
    fn below(&mut self, n: usize) -> usize {
        let n = n as u64;
        let zone = u64::MAX - u64::MAX % n;
        loop {
            let value = self.next();
            if value < zone {
                return (value % n) as usize;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixed_keys_leave_213_keycodes() {
        let fixed = (MIN_KEYCODE..=MAX_KEYCODE)
            .filter(|keycode| is_fixed(*keycode))
            .count();
        // Keycode 8, 29 named keys, 4 modifier keys, Num_Lock.
        assert_eq!(fixed, 1 + 29 + 4 + 1);
        assert_eq!(
            (MIN_KEYCODE..=MAX_KEYCODE).count() - fixed,
            super::super::VirtualKeyboard::TEXT_KEYCODES
        );
    }

    #[test]
    fn a_full_table_refuses_more() {
        let mut table = Table::new();
        let mut c = 'a';
        for _ in 0..super::super::VirtualKeyboard::TEXT_KEYCODES {
            assert!(table.insert(c, None).is_some_and(|(_, changed)| changed));
            c = char::from_u32(u32::from(c) + 1).expect("char");
        }
        assert!(table.insert(c, None).is_none());
        // A code point held already still has its key.
        assert!(table.insert('a', None).is_some_and(|(_, changed)| !changed));
        table.clear();
        assert!(table.is_empty());
        assert!(table.insert(c, None).is_some());
    }

    #[test]
    fn a_preferred_free_keycode_is_taken_and_a_held_one_moves() {
        let mut table = Table::new();
        let c = us_keycode('c').expect("c");
        assert_eq!(c, 46 + 8);
        assert_eq!(us_keycode('C'), Some(c));
        assert_eq!(table.insert('c', Some(c)), Some((c, true)));
        assert_eq!(table.insert('c', Some(c)), Some((c, false)));
        // 'C' cannot have 'c''s keycode: it goes elsewhere.
        let (other, _) = table.insert('C', Some(c)).expect("C");
        assert_ne!(other, c);
        assert!(!is_fixed(other));
        // KEY_J (36) is free; '1''s key (KEY_1 = 2, keycode 10) too.
        assert_eq!(us_keycode('1'), Some(10));
        let (random, _) = table.insert('x', None).expect("x");
        let x = us_keycode('x').expect("x");
        if random != x {
            assert_eq!(table.insert('x', Some(x)), Some((x, true)));
            assert_eq!(table.keycode('x'), Some(x));
        }
    }

    #[test]
    fn the_rng_spreads_over_the_range() {
        let mut rng = Rng::from_seed(1);
        let mut seen = [false; 10];
        for _ in 0..1000 {
            seen[rng.below(10)] = true;
        }
        assert!(seen.iter().all(|s| *s));
        assert_eq!(Rng::from_seed(0).0, 0x9e37_79b9_7f4a_7c15);
    }

    #[test]
    fn key_names_are_at_most_four_characters() {
        let mut table = Table::new();
        table.insert('ż', None);
        let text = table.text();
        for line in text.lines() {
            if let Some(start) = line.find('<') {
                let end = line[start..].find('>').expect("closing bracket") + start;
                assert!(end - start - 1 <= 4, "{line}");
            }
        }
        assert!(text.contains("U017C"), "{text}");
    }
}
