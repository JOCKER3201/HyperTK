// HyperTK integration test, no upstream counterpart.
//
// Keyboard text against HyperWM's server core over a socketpair: keymaps
// for the `us`, `pl` and `us(intl)` layouts compiled by hyperwm-xkb from
// the system's xkeyboard-config (`/usr/share/X11/xkb`; "skipped" without
// it) and sent as `wl_keyboard.keymap` fds; keysyms and text with Shift,
// Control and AltGr; dead keys and compose from a fixture Compose file;
// key repeat by the keymap's repeat flags with the compositor's clock.
//
// `harness = false`: `main` points XCOMPOSEFILE at the fixture and HOME,
// XDG_CONFIG_HOME at directories under CARGO_TARGET_TMPDIR before any
// thread starts, so nothing reads the user's home directory.
//
// Expected values: xkeyboard-config's symbols (us: `name[Group1]=
// "English (US)"`, pl: `key <AC01> { [ a, A, aogonek, Aogonek ] }`, latin:
// `key <AC10> { [ semicolon, colon, dead_acute, dead_doubleacute ] }`,
// us(intl): `key <AC11> { [ dead_acute, ... ] }`), compat/basic
// (`interpret.repeat= False`: Caps_Lock does not repeat), pc
// (`modifier_map Mod5 { <LVL3> }`), the X11 core modifier masks (Shift 1,
// Control 4, Mod5 0x80), xkbcommon-keysyms.h and linux/input-event-codes.h.

mod support;

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_input::{InputEvent, KeyEvent, KeyState, Keymap, Keysym, Seat};
use hypertk_protocols::GlobalList;
use hypertk_protocols::wayland;
use hypertk_wayland_client::{Connection, RawArgument};
use hyperwm_xkb::context::xkb_context_new;
use hyperwm_xkb::keymap::{xkb_keymap_get_as_string, xkb_keymap_new_from_names2};
use hyperwm_xkb::{
    RuleNames, XKB_CONTEXT_NO_ENVIRONMENT_NAMES, XKB_KEYMAP_COMPILE_NO_FLAGS,
    XKB_KEYMAP_FORMAT_TEXT_V1,
};
use support::Server;

// linux/input-event-codes.h
const KEY_E: u32 = 18;
const KEY_ENTER: u32 = 28;
const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_SEMICOLON: u32 = 39;
const KEY_APOSTROPHE: u32 = 40;
const KEY_X: u32 = 45;
const KEY_CAPSLOCK: u32 = 58;

// X11 core modifier masks.
const SHIFT: u32 = 1;
const CONTROL: u32 = 4;
const MOD5: u32 = 0x80;

/// A keymap in the text format v1, as a compositor serialises it.
fn keymap_text(layout: &str, variant: &str) -> String {
    let ctx = xkb_context_new(XKB_CONTEXT_NO_ENVIRONMENT_NAMES).expect("xkb context");
    let names = RuleNames {
        rules: None,
        model: None,
        layout: Some(layout.into()),
        variant: (!variant.is_empty()).then(|| variant.into()),
        options: None,
    };
    let keymap = xkb_keymap_new_from_names2(
        &ctx,
        Some(&names),
        XKB_KEYMAP_FORMAT_TEXT_V1,
        XKB_KEYMAP_COMPILE_NO_FLAGS,
    )
    .unwrap_or_else(|| panic!("keymap {layout}({variant}) compiles"));
    xkb_keymap_get_as_string(&keymap, XKB_KEYMAP_FORMAT_TEXT_V1).expect("serialised keymap")
}

struct Fixture {
    server: Server,
    conn: Connection,
    event_loop: EventLoop,
    seat: Seat,
    events: Rc<RefCell<Vec<InputEvent>>>,
    serial: std::cell::Cell<u32>,
    _surface: hypertk_wayland_client::Sp<wayland::CcWlSurface>,
    /// Kept: dropping it would send `release`, which v6 lacks.
    _compositor: hypertk_wayland_client::Sp<wayland::CcWlCompositor>,
}

impl Fixture {
    fn new() -> Fixture {
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let server = Server::start(server_socket);
        let event_loop = EventLoop::new().expect("event loop");
        let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
        let globals = GlobalList::new(&conn).expect("registry");
        let seat = Seat::new(&conn, &globals, &event_loop).expect("seat");
        let events = Rc::new(RefCell::new(Vec::new()));
        let e = events.clone();
        seat.set_handler(move |event| e.borrow_mut().push(event));
        let compositor = wayland::CcWlCompositor::new(
            globals
                .bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)
                .expect("compositor"),
        );
        let surface = wayland::CcWlSurface::new(compositor.send_create_surface().expect("surface"));
        conn.roundtrip().expect("roundtrip");
        conn.roundtrip().expect("roundtrip");
        let f = Fixture {
            server,
            conn,
            event_loop,
            seat,
            events,
            serial: std::cell::Cell::new(100),
            _surface: surface,
            _compositor: compositor,
        };
        assert!(
            f.server
                .query(|s| s.keyboard.is_some() && s.surface.is_some())
        );
        f
    }

    fn next_serial(&self) -> u32 {
        let s = self.serial.get() + 1;
        self.serial.set(s);
        s
    }

    /// Runs a server job, then a roundtrip delivers its events.
    fn post(&self, job: impl FnOnce(&mut support::ServerState) + Send + 'static) {
        self.server.run(job);
        self.conn.roundtrip().expect("roundtrip");
    }

    fn keymap(&self, text: String) {
        self.post(move |s| {
            let fd =
                rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
            let mut bytes = text.into_bytes();
            bytes.push(0);
            let mut written = 0;
            while written < bytes.len() {
                written += rustix::io::write(&fd, &bytes[written..]).expect("write keymap");
            }
            let keyboard = s.keyboard.as_ref().expect("keyboard");
            keyboard.post_event(
                0,
                vec![
                    RawArgument::Uint(1),
                    RawArgument::Fd(fd.as_raw_fd()),
                    RawArgument::Uint(bytes.len() as u32),
                ],
            );
        });
    }

    fn repeat_info(&self, rate: i32, delay: i32) {
        self.post(move |s| {
            s.keyboard
                .as_ref()
                .expect("keyboard")
                .post_event(5, vec![RawArgument::Int(rate), RawArgument::Int(delay)]);
        });
    }

    fn enter(&self) {
        let serial = self.next_serial();
        self.post(move |s| {
            let surface = s.surface.as_ref().expect("surface").id();
            s.keyboard.as_ref().expect("keyboard").post_event(
                1,
                vec![
                    RawArgument::Uint(serial),
                    RawArgument::Object(surface),
                    RawArgument::Array(Vec::new()),
                ],
            );
        });
    }

    fn leave(&self) {
        let serial = self.next_serial();
        self.post(move |s| {
            let surface = s.surface.as_ref().expect("surface").id();
            s.keyboard.as_ref().expect("keyboard").post_event(
                2,
                vec![RawArgument::Uint(serial), RawArgument::Object(surface)],
            );
        });
    }

    fn mods(&self, depressed: u32, locked: u32, group: u32) {
        let serial = self.next_serial();
        self.post(move |s| {
            s.keyboard.as_ref().expect("keyboard").post_event(
                4,
                vec![
                    RawArgument::Uint(serial),
                    RawArgument::Uint(depressed),
                    RawArgument::Uint(0),
                    RawArgument::Uint(locked),
                    RawArgument::Uint(group),
                ],
            );
        });
    }

    /// Sends a key and returns the key event it produced.
    fn key(&self, time: u32, code: u32, pressed: bool) -> KeyEvent {
        let serial = self.next_serial();
        self.events.borrow_mut().clear();
        self.post(move |s| {
            s.keyboard.as_ref().expect("keyboard").post_event(
                3,
                vec![
                    RawArgument::Uint(serial),
                    RawArgument::Uint(time),
                    RawArgument::Uint(code),
                    RawArgument::Uint(u32::from(pressed)),
                ],
            );
        });
        let events = self.events.borrow();
        events
            .iter()
            .find_map(|e| match e {
                InputEvent::Key(k) => Some(k.clone()),
                _ => None,
            })
            .expect("a key event")
    }

    /// Press and release; returns the press.
    fn tap(&self, time: u32, code: u32) -> KeyEvent {
        let press = self.key(time, code, true);
        let release = self.key(time + 5, code, false);
        assert_eq!(release.state, KeyState::Released);
        assert_eq!(release.text, None, "releases carry no text");
        assert!(!release.composing);
        press
    }

    /// Runs the loop for `duration`, collecting key repeats.
    fn repeats_for(&self, duration: Duration) -> Vec<KeyEvent> {
        self.events.borrow_mut().clear();
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.event_loop
                .dispatch(Some(Duration::from_millis(5)))
                .expect("loop dispatch");
        }
        self.events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                InputEvent::Key(k) if k.state == KeyState::Repeated => Some(k.clone()),
                _ => None,
            })
            .collect()
    }
}

fn us_layout() {
    let f = Fixture::new();
    f.keymap(keymap_text("us", ""));
    f.repeat_info(0, 0);
    f.enter();
    f.mods(0, 0, 0);
    assert_eq!(f.seat.keyboard_layout().as_deref(), Some("English (US)"));

    let a = f.tap(1000, KEY_A);
    assert_eq!(a.state, KeyState::Pressed);
    assert_eq!(a.keysym, Keysym(0x61));
    assert_eq!(a.text.as_deref(), Some("a"));
    assert!(!a.composing);
    let release = f.key(1010, KEY_A, false);
    assert_eq!(release.keysym, Keysym(0x61), "releases carry the keysym");

    f.mods(SHIFT, 0, 0);
    let shifted = f.tap(1100, KEY_A);
    assert_eq!(shifted.keysym, Keysym(0x41));
    assert_eq!(shifted.text.as_deref(), Some("A"));
    assert_eq!(shifted.modifiers.depressed, SHIFT, "the compositor's masks");

    f.mods(0, 0, 0);
    let enter = f.tap(1200, KEY_ENTER);
    assert_eq!(enter.keysym, Keysym::RETURN);
    assert_eq!(enter.text, None, "Return is a control character");

    f.mods(CONTROL, 0, 0);
    let ctrl_a = f.tap(1300, KEY_A);
    assert_eq!(ctrl_a.keysym, Keysym(0x61));
    assert_eq!(ctrl_a.text, None, "Control+a gives U+0001");

    // Caps Lock locked: the Lock modifier (mask 2) gives "A".
    f.mods(0, 2, 0);
    assert_eq!(f.tap(1400, KEY_A).text.as_deref(), Some("A"));

    // The compose table was loaded at the first press, for the locale
    // main put in LC_ALL.
    assert_eq!(f.seat.compose_locale().as_deref(), Some("pl_PL.UTF-8"));
    eprintln!("ok: us layout");
}

fn repeat_follows_the_keymap() {
    let f = Fixture::new();
    f.keymap(keymap_text("us", ""));
    // 40 repeats per second (25 ms) after 100 ms.
    f.repeat_info(40, 100);
    f.enter();
    f.mods(0, 0, 0);

    // Caps_Lock: compat/basic's interpret.repeat=False.
    let caps = f.key(5000, KEY_CAPSLOCK, true);
    assert_eq!(caps.keysym, Keysym(0xffe5), "Caps_Lock");
    assert!(
        f.repeats_for(Duration::from_millis(250)).is_empty(),
        "Caps_Lock does not repeat"
    );
    f.key(5300, KEY_CAPSLOCK, false);

    // 'a' repeats on the compositor's clock: 6000 + 100, + 25, + 25.
    let start = Instant::now();
    let press = f.key(6000, KEY_A, true);
    assert_eq!(press.text.as_deref(), Some("a"));
    let mut repeats = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while repeats.len() < 3 {
        assert!(Instant::now() < deadline, "no key repeat");
        repeats.extend(f.repeats_for(Duration::from_millis(20)));
    }
    assert!(
        start.elapsed() >= Duration::from_millis(100),
        "the first repeat waits for the delay"
    );
    let times: Vec<_> = repeats.iter().take(3).map(|k| k.time).collect();
    assert_eq!(
        times,
        [6100, 6125, 6150].map(Duration::from_millis),
        "press time + delay + n × 1/rate"
    );
    for r in &repeats {
        assert_eq!(r.keysym, Keysym(0x61));
        assert_eq!(
            r.text.as_deref(),
            Some("a"),
            "repeats carry the press's text"
        );
        assert_eq!(r.keycode, KEY_A);
    }
    f.key(6200, KEY_A, false);
    assert!(
        f.repeats_for(Duration::from_millis(100)).is_empty(),
        "release stops the repeat"
    );
    eprintln!("ok: repeat");
}

fn polish_layout_and_dead_keys() {
    let f = Fixture::new();
    f.keymap(keymap_text("pl", ""));
    f.repeat_info(0, 0);
    f.enter();
    f.mods(0, 0, 0);
    assert_eq!(f.seat.keyboard_layout().as_deref(), Some("Polish"));
    assert_eq!(f.tap(1000, KEY_A).text.as_deref(), Some("a"));

    // AltGr (ISO_Level3_Shift on Mod5): level 3.
    f.mods(MOD5, 0, 0);
    let ogonek = f.tap(1100, KEY_A);
    assert_eq!(ogonek.keysym, Keysym(0x1b1), "aogonek");
    assert_eq!(ogonek.text.as_deref(), Some("ą"));
    f.mods(MOD5 | SHIFT, 0, 0);
    assert_eq!(f.tap(1150, KEY_A).text.as_deref(), Some("Ą"));

    // AltGr+; is dead_acute: composing, then e gives é.
    f.mods(MOD5, 0, 0);
    let dead = f.tap(1200, KEY_SEMICOLON);
    assert_eq!(dead.keysym, Keysym(0xfe51), "dead_acute");
    assert!(dead.composing);
    assert_eq!(dead.text, None);
    f.mods(0, 0, 0);
    let e = f.tap(1300, KEY_E);
    assert_eq!(e.keysym, Keysym(0x65));
    assert_eq!(e.text.as_deref(), Some("é"));
    assert!(!e.composing);
    // The sequence was reset: e is e again.
    assert_eq!(f.tap(1400, KEY_E).text.as_deref(), Some("e"));
    eprintln!("ok: pl layout");
}

fn us_intl_compose() {
    let f = Fixture::new();
    f.keymap(keymap_text("us", "intl"));
    f.repeat_info(0, 0);
    f.enter();
    f.mods(0, 0, 0);
    let dead = f.tap(1000, KEY_APOSTROPHE);
    assert_eq!(dead.keysym, Keysym(0xfe51));
    assert!(dead.composing);
    assert_eq!(dead.text, None);
    assert_eq!(f.tap(1100, KEY_A).text.as_deref(), Some("á"));

    // A sequence the table does not have is cancelled: the key is consumed.
    assert!(f.tap(1200, KEY_APOSTROPHE).composing);
    let x = f.tap(1300, KEY_X);
    assert!(x.composing, "cancelled");
    assert_eq!(x.text, None);
    assert_eq!(f.tap(1400, KEY_X).text.as_deref(), Some("x"));

    // Shift_L (a modifier key) is ignored by compose: no text, not
    // composing, and the sequence goes on.
    assert!(f.tap(1500, KEY_APOSTROPHE).composing);
    let shift = f.tap(1550, KEY_LEFTSHIFT);
    assert_eq!(shift.keysym, Keysym::SHIFT_L);
    assert!(!shift.composing);
    assert_eq!(shift.text, None);
    assert_eq!(f.tap(1600, KEY_E).text.as_deref(), Some("é"));

    // Losing keyboard focus abandons a sequence.
    assert!(f.tap(1700, KEY_APOSTROPHE).composing);
    f.leave();
    f.enter();
    assert_eq!(f.tap(1800, KEY_E).text.as_deref(), Some("e"));
    eprintln!("ok: us(intl) compose");
}

fn keymap_helper() {
    // Keymap (the public wrapper) against the same xkeyboard-config data.
    let us = Keymap::from_names("us", "", "").expect("us keymap");
    assert_eq!(us.layout_name(0).as_deref(), Some("English (US)"));
    let a = us.key_for(Keysym(0x61), 0).expect("a");
    assert_eq!((a.keycode, a.modifiers), (KEY_A, 0));
    let upper = us.key_for(Keysym(0x41), 0).expect("A");
    assert_eq!((upper.keycode, upper.modifiers), (KEY_A, SHIFT));
    assert_eq!(us.keycode("AC01"), Some(KEY_A));
    assert_eq!(us.modifier_mask("Shift"), SHIFT);
    assert_eq!(us.modifier_mask("Control"), CONTROL);
    assert!(!us.key_repeats(KEY_CAPSLOCK));
    assert!(us.key_repeats(KEY_A));
    let pl = Keymap::from_names("pl", "", "").expect("pl keymap");
    let ogonek = pl.key_for(Keysym(0x1b1), 0).expect("aogonek");
    assert_eq!((ogonek.keycode, ogonek.modifiers), (KEY_A, MOD5));
    // Round trip through the text format.
    let text = pl.to_text().expect("text");
    let again = Keymap::from_text(&text).expect("compiles without includes");
    assert_eq!(again.layout_name(0).as_deref(), Some("Polish"));
    assert!(Keymap::from_text("xkb_keymap { nonsense").is_none());
    eprintln!("ok: keymap helper");
}

fn main() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("keyboard_text");
    let home = base.join("home");
    let config = base.join("config");
    std::fs::create_dir_all(&home).expect("home directory");
    std::fs::create_dir_all(&config).expect("config directory");
    let compose = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/Compose");
    // SAFETY: main runs before any other thread of this process exists.
    unsafe {
        std::env::set_var("XCOMPOSEFILE", &compose);
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("LC_ALL", "pl_PL.UTF-8");
        for name in [
            "LC_CTYPE",
            "LANG",
            "XLOCALEDIR",
            "XKB_CONFIG_ROOT",
            "XKB_CONFIG_EXTRA_PATH",
            "XKB_DEFAULT_RULES",
            "XKB_DEFAULT_MODEL",
            "XKB_DEFAULT_LAYOUT",
            "XKB_DEFAULT_VARIANT",
            "XKB_DEFAULT_OPTIONS",
        ] {
            std::env::remove_var(name);
        }
    }
    if !Path::new("/usr/share/X11/xkb/rules/evdev").exists() {
        println!("skipped: no xkeyboard-config in /usr/share/X11/xkb");
        return;
    }
    hypertk_core::log::init_for_tests();
    let done = Arc::new(AtomicBool::new(false));
    support::watchdog("keyboard_text", 60, done.clone());
    keymap_helper();
    us_layout();
    repeat_follows_the_keymap();
    polish_layout_and_dead_keys();
    us_intl_compose();
    done.store(true, Ordering::SeqCst);
    println!("keyboard_text: 5 cases passed");
}
