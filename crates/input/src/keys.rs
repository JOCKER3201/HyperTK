//! HyperTK, no upstream counterpart: keysyms, keymaps and keyboard text.
//!
//! A [`Keysym`] is an X11/xkb keysym; names, case mapping and Unicode come
//! from HyperWM's libxkbcommon port (`hyperwm-xkb`: `xkb_keysym_from_name`,
//! `xkb_keysym_get_name`, `xkb_keysym_to_lower`, `xkb_keysym_to_upper`,
//! `xkb_keysym_to_utf32`, `xkb_keysym_is_modifier`). The constants are
//! `xkbcommon-keysyms.h`'s values.
//!
//! [`Keymap`] wraps a compiled keymap for programs that make keymaps (a
//! virtual keyboard) and for tests. The seat's keyboard state (keymap from
//! `wl_keyboard.keymap`, modifiers, compose) is the crate-private
//! [`KeyboardText`]; docs/API.md section 10.2 fixes its rules.

use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::rc::Rc;

use hyperwm_xkb as xkb;
use xkb::compose::state::{
    ComposeState, xkb_compose_state_feed, xkb_compose_state_get_one_sym,
    xkb_compose_state_get_status, xkb_compose_state_get_utf8_string, xkb_compose_state_new,
    xkb_compose_state_reset,
};
use xkb::compose::table::xkb_compose_table_new_from_locale;
use xkb::context::{Context, xkb_context_new, xkb_context_set_log_fn, xkb_context_set_log_level};
use xkb::keymap::{
    Keymap as XkbKeymap, xkb_keymap_get_as_string, xkb_keymap_key_by_name,
    xkb_keymap_key_get_mods_for_level, xkb_keymap_key_get_syms_by_level, xkb_keymap_key_repeats,
    xkb_keymap_layout_get_name, xkb_keymap_max_keycode, xkb_keymap_min_keycode,
    xkb_keymap_mod_get_mask, xkb_keymap_new_from_buffer, xkb_keymap_new_from_names2,
    xkb_keymap_num_layouts, xkb_keymap_num_levels_for_key,
};
use xkb::keysym::{
    xkb_keysym_from_name, xkb_keysym_get_name, xkb_keysym_is_modifier, xkb_keysym_to_lower,
    xkb_keysym_to_upper,
};
use xkb::keysym_utf::{xkb_keysym_to_utf32, xkb_utf32_to_keysym};
use xkb::state::{
    State, xkb_state_key_get_one_sym, xkb_state_key_get_utf8_string, xkb_state_new,
    xkb_state_serialize_layout, xkb_state_update_mask,
};
use xkb::xkbcommon::xkbcommon_compose::{
    XKB_COMPOSE_CANCELLED, XKB_COMPOSE_COMPILE_NO_FLAGS, XKB_COMPOSE_COMPOSED,
    XKB_COMPOSE_COMPOSING, XKB_COMPOSE_FEED_ACCEPTED, XKB_COMPOSE_STATE_NO_FLAGS,
};
use xkb::{
    LogLevel, RuleNames, XKB_CONTEXT_NO_DEFAULT_INCLUDES, XKB_CONTEXT_NO_ENVIRONMENT_NAMES,
    XKB_CONTEXT_NO_FLAGS, XKB_KEYMAP_COMPILE_NO_FLAGS, XKB_KEYMAP_FORMAT_TEXT_V1,
    XKB_KEYSYM_CASE_INSENSITIVE, XKB_KEYSYM_NO_FLAGS, XKB_LOG_LEVEL_ERROR, XKB_LOG_LEVEL_INFO,
    XKB_LOG_LEVEL_WARNING, XKB_STATE_LAYOUT_EFFECTIVE,
};

/// An xkb keysym.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Keysym(pub u32);

impl Keysym {
    /// `XKB_KEY_NoSymbol`.
    pub const NONE: Keysym = Keysym(0x0000);
    /// `XKB_KEY_BackSpace`.
    pub const BACKSPACE: Keysym = Keysym(0xff08);
    /// `XKB_KEY_Tab`.
    pub const TAB: Keysym = Keysym(0xff09);
    /// `XKB_KEY_Return`.
    pub const RETURN: Keysym = Keysym(0xff0d);
    /// `XKB_KEY_Escape`.
    pub const ESCAPE: Keysym = Keysym(0xff1b);
    /// `XKB_KEY_Delete`.
    pub const DELETE: Keysym = Keysym(0xffff);
    /// `XKB_KEY_Home`.
    pub const HOME: Keysym = Keysym(0xff50);
    /// `XKB_KEY_Left`.
    pub const LEFT: Keysym = Keysym(0xff51);
    /// `XKB_KEY_Up`.
    pub const UP: Keysym = Keysym(0xff52);
    /// `XKB_KEY_Right`.
    pub const RIGHT: Keysym = Keysym(0xff53);
    /// `XKB_KEY_Down`.
    pub const DOWN: Keysym = Keysym(0xff54);
    /// `XKB_KEY_Page_Up` (`Prior`).
    pub const PAGE_UP: Keysym = Keysym(0xff55);
    /// `XKB_KEY_Page_Down` (`Next`).
    pub const PAGE_DOWN: Keysym = Keysym(0xff56);
    /// `XKB_KEY_End`.
    pub const END: Keysym = Keysym(0xff57);
    /// `XKB_KEY_Insert`.
    pub const INSERT: Keysym = Keysym(0xff63);
    /// `XKB_KEY_Menu`.
    pub const MENU: Keysym = Keysym(0xff67);
    /// `XKB_KEY_KP_Enter`.
    pub const KP_ENTER: Keysym = Keysym(0xff8d);
    /// `XKB_KEY_ISO_Left_Tab` (Shift+Tab).
    pub const ISO_LEFT_TAB: Keysym = Keysym(0xfe20);
    /// `XKB_KEY_space`.
    pub const SPACE: Keysym = Keysym(0x0020);
    /// `XKB_KEY_F1` (F2..F12 follow consecutively up to 0xffc9).
    pub const F1: Keysym = Keysym(0xffbe);
    /// `XKB_KEY_F12`.
    pub const F12: Keysym = Keysym(0xffc9);
    /// `XKB_KEY_Shift_L`.
    pub const SHIFT_L: Keysym = Keysym(0xffe1);
    /// `XKB_KEY_Control_L`.
    pub const CONTROL_L: Keysym = Keysym(0xffe3);
    /// `XKB_KEY_Alt_L`.
    pub const ALT_L: Keysym = Keysym(0xffe9);
    /// `XKB_KEY_Super_L`.
    pub const SUPER_L: Keysym = Keysym(0xffeb);

    /// `xkb_keysym_from_name` (exact case first, then
    /// `XKB_KEYSYM_CASE_INSENSITIVE`); `None` for `NoSymbol`.
    pub fn from_name(name: &str) -> Option<Keysym> {
        let exact = xkb_keysym_from_name(name, XKB_KEYSYM_NO_FLAGS);
        let sym = if exact != 0 {
            exact
        } else {
            xkb_keysym_from_name(name, XKB_KEYSYM_CASE_INSENSITIVE)
        };
        (sym != 0).then_some(Keysym(sym))
    }

    /// `xkb_keysym_get_name`.
    pub fn name(self) -> Option<String> {
        xkb_keysym_get_name(self.0)
    }

    /// `xkb_keysym_to_utf32` as a `char` (`None` for 0 and invalid).
    pub fn to_char(self) -> Option<char> {
        match xkb_keysym_to_utf32(self.0) {
            0 => None,
            c => char::from_u32(c),
        }
    }

    /// `xkb_utf32_to_keysym`: the keysym of a character (Latin-1 and the
    /// legacy keysyms by their values, others as Unicode keysyms).
    pub fn from_char(c: char) -> Keysym {
        Keysym(xkb_utf32_to_keysym(c as u32))
    }

    /// `xkb_keysym_to_lower`.
    pub fn to_lower(self) -> Keysym {
        Keysym(xkb_keysym_to_lower(self.0))
    }

    /// `xkb_keysym_to_upper`.
    pub fn to_upper(self) -> Keysym {
        Keysym(xkb_keysym_to_upper(self.0))
    }

    /// `xkb_keysym_is_modifier`.
    pub fn is_modifier(self) -> bool {
        xkb_keysym_is_modifier(self.0)
    }
}

/// Forwards libxkbcommon's messages to the `log` crate.
fn route_logs(ctx: &Context) {
    xkb_context_set_log_fn(
        ctx,
        Some(Rc::new(
            |_: &Context, level: LogLevel, args: fmt::Arguments<'_>| {
                let message = args.to_string();
                let message = message.trim_end();
                match level {
                    l if l <= XKB_LOG_LEVEL_ERROR => log::warn!("xkb: {message}"),
                    l if l <= XKB_LOG_LEVEL_WARNING => log::info!("xkb: {message}"),
                    l if l <= XKB_LOG_LEVEL_INFO => log::debug!("xkb: {message}"),
                    _ => log::trace!("xkb: {message}"),
                }
            },
        )),
    );
    xkb_context_set_log_level(ctx, XKB_LOG_LEVEL_WARNING);
}

fn new_context(flags: u32) -> Option<Rc<Context>> {
    let ctx = xkb_context_new(flags)?;
    route_logs(&ctx);
    Some(ctx)
}

/// A key and the modifiers that produce a keysym with it
/// ([`Keymap::key_for`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct KeyStroke {
    /// The evdev keycode (xkb keycode − 8).
    pub keycode: u32,
    /// The real modifier mask to hold (as `wl_keyboard.modifiers`'
    /// `depressed`).
    pub modifiers: u32,
}

/// A compiled XKB keymap (HyperWM's libxkbcommon port). `!Send`.
#[derive(Clone)]
pub struct Keymap {
    keymap: Rc<XkbKeymap>,
}

impl fmt::Debug for Keymap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keymap")
            .field("layouts", &xkb_keymap_num_layouts(&self.keymap))
            .finish()
    }
}

impl Keymap {
    /// Compiles a keymap from RMLVO names with the system's XKB data
    /// (libxkbcommon's default include path: `XKB_CONFIG_ROOT`, the user's
    /// `xkb` directories, `/etc/xkb`, `/usr/share/X11/xkb`); rules and model
    /// are libxkbcommon's defaults (`evdev`, `pc105`); the `XKB_DEFAULT_*`
    /// variables are not read. `None` when it does not compile.
    pub fn from_names(layout: &str, variant: &str, options: &str) -> Option<Keymap> {
        let ctx = new_context(XKB_CONTEXT_NO_ENVIRONMENT_NAMES)?;
        let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        let names = RuleNames {
            rules: None,
            model: None,
            layout: some(layout),
            variant: some(variant),
            options: some(options),
        };
        xkb_keymap_new_from_names2(
            &ctx,
            Some(&names),
            XKB_KEYMAP_FORMAT_TEXT_V1,
            XKB_KEYMAP_COMPILE_NO_FLAGS,
        )
        .map(|keymap| Keymap { keymap })
    }

    /// Compiles a self-contained keymap in the text format v1 (what
    /// compositors send), without include paths.
    pub fn from_text(text: &str) -> Option<Keymap> {
        let ctx = new_context(XKB_CONTEXT_NO_DEFAULT_INCLUDES | XKB_CONTEXT_NO_ENVIRONMENT_NAMES)?;
        compile_buffer(&ctx, text.as_bytes()).map(|keymap| Keymap { keymap })
    }

    /// The keymap in the text format v1 (`xkb_keymap_get_as_string`), as a
    /// compositor sends it (without the trailing NUL).
    pub fn to_text(&self) -> Option<String> {
        xkb_keymap_get_as_string(&self.keymap, XKB_KEYMAP_FORMAT_TEXT_V1)
    }

    /// The text format v1 in a sealed-size memfd with its trailing NUL, as
    /// `wl_keyboard.keymap` and `zwp_virtual_keyboard_v1.keymap` take it:
    /// (fd, size).
    pub fn to_memfd(&self) -> io::Result<(OwnedFd, u32)> {
        let text = self.to_text().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "the keymap does not serialise")
        })?;
        let mut bytes = text.into_bytes();
        bytes.push(0);
        let fd = rustix::fs::memfd_create("hypertk-keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
        let mut written = 0;
        while written < bytes.len() {
            written += rustix::io::write(&fd, &bytes[written..])?;
        }
        let size = u32::try_from(bytes.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "keymap too large"))?;
        Ok((fd, size))
    }

    /// The name of layout `index` (`xkb_keymap_layout_get_name`).
    pub fn layout_name(&self, index: u32) -> Option<String> {
        xkb_keymap_layout_get_name(&self.keymap, index).map(|n| n.to_string())
    }

    /// The real modifier mask of a modifier name (`"Shift"`, `"Control"`,
    /// `"Mod1"`, `"Mod5"`, ... or a virtual one such as `"LevelThree"`
    /// mapped to its real modifiers); 0 when unknown.
    pub fn modifier_mask(&self, name: &str) -> u32 {
        xkb_keymap_mod_get_mask(&self.keymap, name)
    }

    /// The evdev keycode of an XKB key name (`"AC01"`), if the keymap has it.
    pub fn keycode(&self, key_name: &str) -> Option<u32> {
        let kc = xkb_keymap_key_by_name(&self.keymap, key_name);
        (kc >= 8 && kc != u32::MAX).then(|| kc - 8)
    }

    /// The first key (lowest keycode, then lowest level) of layout `layout`
    /// that produces exactly `keysym`, with the smallest modifier mask that
    /// selects that level.
    pub fn key_for(&self, keysym: Keysym, layout: u32) -> Option<KeyStroke> {
        let keymap = &*self.keymap;
        let min = xkb_keymap_min_keycode(keymap).max(8);
        let max = xkb_keymap_max_keycode(keymap);
        for kc in min..=max {
            let levels = xkb_keymap_num_levels_for_key(keymap, kc, layout);
            for level in 0..levels {
                if xkb_keymap_key_get_syms_by_level(keymap, kc, layout, level) != [keysym.0] {
                    continue;
                }
                let mut masks = [0u32; 16];
                let n = xkb_keymap_key_get_mods_for_level(keymap, kc, layout, level, &mut masks);
                if let Some(mask) = masks[..n.min(masks.len())]
                    .iter()
                    .min_by_key(|m| m.count_ones())
                {
                    return Some(KeyStroke {
                        keycode: kc - 8,
                        modifiers: *mask,
                    });
                }
            }
        }
        None
    }

    /// Whether the key repeats (`xkb_keymap_key_repeats`).
    pub fn key_repeats(&self, keycode: u32) -> bool {
        xkb_keymap_key_repeats(&self.keymap, keycode + 8)
    }
}

/// `xkb_keymap_new_from_buffer` in the text format v1.
fn compile_buffer(ctx: &Rc<Context>, bytes: &[u8]) -> Option<Rc<XkbKeymap>> {
    xkb_keymap_new_from_buffer(
        ctx,
        Some(bytes),
        XKB_KEYMAP_FORMAT_TEXT_V1,
        XKB_KEYMAP_COMPILE_NO_FLAGS,
    )
}

/// What a key press or repeat produces.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct KeyText {
    pub keysym: Keysym,
    pub text: Option<String>,
    pub composing: bool,
}

/// The compose table's state for a seat.
enum Compose {
    /// Not tried yet (loaded at the first press after a keymap).
    NotLoaded,
    Loaded(Rc<ComposeState>),
    /// Loading failed: no composing for the seat's life.
    Disabled,
}

/// The keyboard state of a seat: keymap, xkb state and compose
/// (docs/API.md section 10.2). `!Send`.
pub(crate) struct KeyboardText {
    /// Created once per seat (no default includes, no environment names).
    ctx: Option<Rc<Context>>,
    keymap: Option<Rc<XkbKeymap>>,
    state: Option<Rc<State>>,
    locale: String,
    compose: Compose,
}

/// Whether text consists of a control character (U+0000–U+001F, U+007F).
fn is_control_text(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
}

fn text_of(s: String) -> Option<String> {
    (!s.is_empty() && !is_control_text(&s)).then_some(s)
}

/// The locale for compose: the first non-empty of `LC_ALL`, `LC_CTYPE`,
/// `LANG`, else `"C"`.
pub(crate) fn locale_from_env(lookup: impl Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|name| lookup(name))
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "C".to_owned())
}

impl KeyboardText {
    /// A keyboard without a keymap; `locale` is the compose locale.
    pub fn new(locale: String) -> KeyboardText {
        KeyboardText {
            ctx: None,
            keymap: None,
            state: None,
            locale,
            compose: Compose::NotLoaded,
        }
    }

    /// Compiles a keymap (`xkb_v1` bytes, a trailing NUL allowed); on
    /// failure the keyboard is left without a keymap. Returns whether it
    /// compiled.
    pub fn set_keymap(&mut self, bytes: &[u8]) -> bool {
        self.keymap = None;
        self.state = None;
        let mut end = bytes.len();
        while end > 0 && bytes[end - 1] == 0 {
            end -= 1;
        }
        if self.ctx.is_none() {
            self.ctx =
                new_context(XKB_CONTEXT_NO_DEFAULT_INCLUDES | XKB_CONTEXT_NO_ENVIRONMENT_NAMES);
        }
        let Some(ctx) = &self.ctx else {
            log::warn!("cannot create an xkb context");
            return false;
        };
        match compile_buffer(ctx, &bytes[..end]) {
            Some(keymap) => {
                self.state = Some(xkb_state_new(&keymap));
                self.keymap = Some(keymap);
                true
            }
            None => {
                log::warn!("the compositor's keymap does not compile; keys carry no text");
                false
            }
        }
    }

    /// Forgets the keymap (`wl_keyboard.keymap` with `no_keymap`).
    pub fn clear_keymap(&mut self) {
        self.keymap = None;
        self.state = None;
    }

    /// `xkb_state_update_mask(depressed, latched, locked, 0, 0, group)`.
    pub fn update_mask(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(state) = &self.state {
            xkb_state_update_mask(state, depressed, latched, locked, 0, 0, group);
        }
    }

    /// Abandons a compose sequence in progress (keyboard focus left).
    pub fn reset_compose(&self) {
        if let Compose::Loaded(state) = &self.compose {
            xkb_compose_state_reset(state);
        }
    }

    /// Whether a key repeats per the keymap (`None` without a keymap).
    pub fn repeats(&self, keycode: u32) -> Option<bool> {
        self.keymap
            .as_ref()
            .map(|k| xkb_keymap_key_repeats(k, keycode + 8))
    }

    /// The effective layout's name.
    pub fn layout_name(&self) -> Option<String> {
        let (keymap, state) = (self.keymap.as_ref()?, self.state.as_ref()?);
        let layout = xkb_state_serialize_layout(state, XKB_STATE_LAYOUT_EFFECTIVE);
        xkb_keymap_layout_get_name(keymap, layout).map(|n| n.to_string())
    }

    /// The locale of the loaded compose table (`None` before it was loaded
    /// and when loading failed).
    pub fn compose_locale(&self) -> Option<String> {
        match self.compose {
            Compose::Loaded(_) => Some(self.locale.clone()),
            _ => None,
        }
    }

    /// The keysym of a key in the current state.
    pub fn keysym(&self, keycode: u32) -> Keysym {
        match &self.state {
            Some(state) => Keysym(xkb_state_key_get_one_sym(state, keycode + 8)),
            None => Keysym::NONE,
        }
    }

    /// The key's own text in the current state (no compose).
    fn plain_text(&self, keycode: u32) -> Option<String> {
        let state = self.state.as_ref()?;
        text_of(xkb_state_key_get_utf8_string(state, keycode + 8))
    }

    /// The compose state, loaded on first use.
    fn compose_state(&mut self) -> Option<Rc<ComposeState>> {
        if let Compose::NotLoaded = self.compose {
            self.compose = match load_compose(&self.locale) {
                Some(state) => Compose::Loaded(state),
                None => Compose::Disabled,
            };
        }
        match &self.compose {
            Compose::Loaded(state) => Some(state.clone()),
            _ => None,
        }
    }

    /// A key press: keysym and text, fed through compose.
    pub fn press(&mut self, keycode: u32) -> KeyText {
        if self.state.is_none() {
            return KeyText::default();
        }
        let keysym = self.keysym(keycode);
        let Some(compose) = self.compose_state() else {
            return KeyText {
                keysym,
                text: self.plain_text(keycode),
                composing: false,
            };
        };
        if xkb_compose_state_feed(&compose, keysym.0) != XKB_COMPOSE_FEED_ACCEPTED {
            // Modifier keys are ignored by compose.
            return KeyText {
                keysym,
                text: self.plain_text(keycode),
                composing: false,
            };
        }
        match xkb_compose_state_get_status(&compose) {
            XKB_COMPOSE_COMPOSING => KeyText {
                keysym,
                text: None,
                composing: true,
            },
            XKB_COMPOSE_COMPOSED => {
                let mut text = xkb_compose_state_get_utf8_string(&compose);
                if text.is_empty() {
                    // A sequence with only a keysym result.
                    text = Keysym(xkb_compose_state_get_one_sym(&compose))
                        .to_char()
                        .map(String::from)
                        .unwrap_or_default();
                }
                xkb_compose_state_reset(&compose);
                KeyText {
                    keysym,
                    text: text_of(text),
                    composing: false,
                }
            }
            XKB_COMPOSE_CANCELLED => {
                xkb_compose_state_reset(&compose);
                KeyText {
                    keysym,
                    text: None,
                    composing: true,
                }
            }
            _ => KeyText {
                keysym,
                text: self.plain_text(keycode),
                composing: false,
            },
        }
    }

    /// A repeat the compositor sent without a stored press: keysym and the
    /// key's own text, not fed to compose.
    pub fn repeat(&self, keycode: u32) -> KeyText {
        KeyText {
            keysym: self.keysym(keycode),
            text: self.plain_text(keycode),
            composing: false,
        }
    }
}

/// `xkb_compose_table_new_from_locale` on a context with default flags,
/// then `xkb_compose_state_new`; logged at `info` on failure.
fn load_compose(locale: &str) -> Option<Rc<ComposeState>> {
    let Some(ctx) = new_context(XKB_CONTEXT_NO_FLAGS) else {
        log::info!("compose disabled: cannot create an xkb context");
        return None;
    };
    let Some(table) = xkb_compose_table_new_from_locale(&ctx, locale, XKB_COMPOSE_COMPILE_NO_FLAGS)
    else {
        log::info!("compose disabled: no compose table for locale {locale:?}");
        return None;
    };
    let state = xkb_compose_state_new(&table, XKB_COMPOSE_STATE_NO_FLAGS);
    if state.is_none() {
        log::info!("compose disabled: cannot create a compose state");
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysym_names_and_case() {
        // Values from xkbcommon-keysyms.h.
        assert_eq!(Keysym::from_name("Return"), Some(Keysym::RETURN));
        assert_eq!(
            Keysym::from_name("return"),
            Some(Keysym::RETURN),
            "case-insensitive"
        );
        assert_eq!(Keysym::from_name("a"), Some(Keysym(0x61)));
        assert_eq!(
            Keysym::from_name("A"),
            Some(Keysym(0x41)),
            "exact case first"
        );
        assert_eq!(Keysym::from_name("dead_acute"), Some(Keysym(0xfe51)));
        assert_eq!(Keysym::from_name("NoSymbol"), None);
        assert_eq!(Keysym::from_name("no such keysym"), None);
        assert_eq!(Keysym(0xff0d).name().as_deref(), Some("Return"));
        assert_eq!(Keysym(0x1b1).name().as_deref(), Some("aogonek"));
        assert_eq!(Keysym(0x61).to_upper(), Keysym(0x41));
        assert_eq!(Keysym(0x41).to_lower(), Keysym(0x61));
        assert_eq!(Keysym(0x1b1).to_upper(), Keysym(0x1a1), "Aogonek");
        assert_eq!(Keysym(0x1b1).to_char(), Some('ą'));
        assert_eq!(Keysym(0x0100_20ac).to_char(), Some('€'));
        assert_eq!(Keysym::NONE.to_char(), None);
        assert_eq!(Keysym::F1.to_char(), None);
        assert!(Keysym::SHIFT_L.is_modifier());
        assert!(Keysym::CONTROL_L.is_modifier());
        assert!(!Keysym(0x61).is_modifier());
        assert_eq!(Keysym::from_name("F12"), Some(Keysym::F12));
        assert_eq!(
            Keysym::from_name("ISO_Left_Tab"),
            Some(Keysym::ISO_LEFT_TAB)
        );
        // xkb_utf32_to_keysym: Latin-1 directly, legacy keysyms, Unicode.
        assert_eq!(Keysym::from_char('a'), Keysym(0x61));
        assert_eq!(Keysym::from_char('é'), Keysym(0xe9));
        assert_eq!(Keysym::from_char('ą'), Keysym(0x1b1));
        assert_eq!(Keysym::from_char('\u{1F600}'), Keysym(0x0101_f600));
    }

    #[test]
    fn control_text_is_dropped() {
        assert_eq!(text_of("\r".into()), None);
        assert_eq!(text_of("\u{7f}".into()), None);
        assert_eq!(text_of("\u{1}".into()), None);
        assert_eq!(text_of(String::new()), None);
        assert_eq!(text_of("a".into()).as_deref(), Some("a"));
        assert_eq!(text_of("é".into()).as_deref(), Some("é"));
    }

    #[test]
    fn locale_lookup_order() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(locale_from_env(env(&[])), "C");
        assert_eq!(
            locale_from_env(env(&[("LANG", "pl_PL.UTF-8")])),
            "pl_PL.UTF-8"
        );
        assert_eq!(
            locale_from_env(env(&[("LANG", "pl_PL.UTF-8"), ("LC_CTYPE", "de_DE.UTF-8")])),
            "de_DE.UTF-8"
        );
        assert_eq!(
            locale_from_env(env(&[("LC_ALL", ""), ("LC_CTYPE", "de_DE.UTF-8")])),
            "de_DE.UTF-8",
            "empty values are skipped"
        );
        assert_eq!(
            locale_from_env(env(&[("LC_ALL", "en_GB.UTF-8"), ("LANG", "pl_PL.UTF-8")])),
            "en_GB.UTF-8"
        );
    }

    #[test]
    fn keyboard_without_keymap() {
        let mut k = KeyboardText::new("C".into());
        assert_eq!(k.press(30), KeyText::default());
        assert_eq!(k.repeats(30), None);
        assert_eq!(k.layout_name(), None);
        assert!(!k.set_keymap(b"not a keymap\0"));
        assert_eq!(k.repeats(30), None);
    }
}
