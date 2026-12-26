// HyperTK integration test, no upstream counterpart.
//
// The virtual keyboard against a fake compositor (HyperWM's server core on a
// thread, no compositor needed). Expected values come from
// virtual-keyboard-unstable-v1 (requests and arguments), from Linux's
// `linux/input-event-codes.h` (the keycodes of the keys on a PC keyboard,
// restated in `PC_KEYS` below), from xkeyboard-config's conventions for the
// modifier keys (Shift, Control, Mod1 for Alt, Mod4 for Super, Mod2 for Num
// Lock) and from NEXT-CHANGES entries 14 and 17. The keymaps the fake
// receives are read by independent readers: HyperWM's libxkbcommon port
// (`hypertk::input::Keymap`, which compiles the text and serialises the
// compiled keymap again) and, when it is installed, the system's `xkbcomp`.

mod im_support;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::input::{Keymap, Keysym};
use hypertk_core::EventLoop;
use hypertk_protocols::BindError;
use hypertk_protocols::wayland::{CcWlSeat, WL_SEAT_INTERFACE};
use hypertk_svc_wayland::{Error, Modifiers, NamedKey, VirtualKeyboard};
use hypertk_wayland_client::Sp;
use im_support::{Fake, Offer, Request, run_for, run_until};

const WAIT: Duration = Duration::from_secs(5);

/// The named keys' keysym names and evdev codes (`linux/input-event-codes.h`:
/// KEY_ENTER, KEY_KPENTER, KEY_BACKSPACE, KEY_DELETE, KEY_TAB, KEY_F24 for
/// ISO_Left_Tab, KEY_ESC, KEY_SPACE, the arrows, KEY_HOME, KEY_END,
/// KEY_PAGEUP, KEY_PAGEDOWN, KEY_INSERT, KEY_F1 to KEY_F12).
const PC_KEYS: [(&str, u32); 29] = [
    ("Return", 28),
    ("KP_Enter", 96),
    ("BackSpace", 14),
    ("Delete", 111),
    ("Tab", 15),
    ("ISO_Left_Tab", 194),
    ("Escape", 1),
    ("space", 57),
    ("Left", 105),
    ("Right", 106),
    ("Up", 103),
    ("Down", 108),
    ("Home", 102),
    ("End", 107),
    ("Page_Up", 104),
    ("Page_Down", 109),
    ("Insert", 110),
    ("F1", 59),
    ("F2", 60),
    ("F3", 61),
    ("F4", 62),
    ("F5", 63),
    ("F6", 64),
    ("F7", 65),
    ("F8", 66),
    ("F9", 67),
    ("F10", 68),
    ("F11", 87),
    ("F12", 88),
];

/// The never-pressed modifier keys: keysym name, evdev code (KEY_LEFTSHIFT,
/// KEY_LEFTCTRL, KEY_LEFTALT, KEY_LEFTMETA, KEY_NUMLOCK).
const MODIFIER_KEYS: [(&str, u32); 5] = [
    ("Shift_L", 42),
    ("Control_L", 29),
    ("Alt_L", 56),
    ("Super_L", 125),
    ("Num_Lock", 69),
];

fn start(offer: Offer) -> Fake {
    Fake::start("im_virtual_keyboard", offer)
}

fn both() -> Offer {
    Offer {
        input_method: false,
        virtual_keyboard: true,
    }
}

fn seat(fake: &Fake) -> Sp<CcWlSeat> {
    CcWlSeat::new(
        fake.globals
            .bind(&WL_SEAT_INTERFACE, 1..=5)
            .expect("bind wl_seat"),
    )
}

/// A fake, its event loop and a virtual keyboard on it.
fn keyboard() -> (Fake, EventLoop, VirtualKeyboard) {
    let fake = start(both());
    let event_loop = fake.event_loop();
    let seat = seat(&fake);
    let keyboard = VirtualKeyboard::new(&fake.conn, &fake.globals, &seat).expect("keyboard");
    fake.roundtrip();
    (fake, event_loop, keyboard)
}

/// A keymap the fake received: its text, after the checks of the file.
fn keymap_text(request: &Request) -> String {
    let Request::Keymap {
        format,
        size,
        bytes,
        file_size,
        sealed,
    } = request
    else {
        panic!("not a keymap: {request:?}");
    };
    assert_eq!(*format, 1, "XKB_V1");
    assert_eq!(*size as usize, bytes.len());
    assert_eq!(
        *file_size,
        u64::from(*size),
        "the file holds the text and its NUL"
    );
    assert!(*sealed, "the file is sealed");
    assert_eq!(bytes.last(), Some(&0), "the last byte is the NUL");
    assert!(!bytes[..bytes.len() - 1].contains(&0));
    String::from_utf8(bytes[..bytes.len() - 1].to_vec()).expect("UTF-8 keymap")
}

/// The keysym of every key of a compiled keymap, by evdev code, read from
/// the compiler's own serialisation (`xkb_keymap_get_as_string`).
fn keysyms(keymap: &Keymap) -> BTreeMap<u32, Keysym> {
    let text = keymap.to_text().expect("serialised keymap");
    let mut section = "";
    let mut codes = BTreeMap::new();
    let mut syms = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("xkb_") {
            section = rest.split_whitespace().next().unwrap_or("");
            continue;
        }
        match section {
            "keycodes" => {
                if let Some(rest) = line.strip_prefix('<')
                    && let Some((name, value)) = rest.split_once('>')
                    && let Some(value) = value.trim().strip_prefix('=')
                {
                    let value: u32 = value
                        .trim()
                        .trim_end_matches(';')
                        .trim()
                        .parse()
                        .expect("keycode");
                    codes.insert(name.to_owned(), value);
                }
            }
            "symbols" => {
                // `key <NAME> {` opens a key, possibly over several lines;
                // its first `[ ... ]` holds the keysyms of level 1.
                if let Some(rest) = line.strip_prefix("key <")
                    && let Some((name, _)) = rest.split_once('>')
                {
                    current = Some(name.to_owned());
                }
                if let Some(name) = current.clone()
                    && !syms.contains_key(&name)
                    && let (Some(start), Some(end)) = (line.rfind('['), line.rfind(']'))
                {
                    let first = line[start + 1..end]
                        .split(',')
                        .next()
                        .expect("a keysym")
                        .trim();
                    let keysym = Keysym::from_name(first)
                        .unwrap_or_else(|| panic!("unknown keysym {first}"));
                    syms.insert(name, keysym);
                }
                if line.ends_with("};") {
                    current = None;
                }
            }
            _ => {}
        }
    }
    syms.into_iter()
        .map(|(name, keysym)| (codes[&name] - 8, keysym))
        .collect()
}

/// Compiles `text` with HyperWM's libxkbcommon port.
fn compile(text: &str) -> Keymap {
    Keymap::from_text(text).unwrap_or_else(|| panic!("the keymap does not compile:\n{text}"))
}

/// `xkbcomp` from `PATH`, if installed.
fn xkbcomp() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("xkbcomp"))
        .find(|candidate| candidate.is_file())
}

/// Compiles `text` with the system's `xkbcomp` (as Xwayland runs it on a
/// forwarded keymap), when it is installed: no error.
fn check_with_xkbcomp(text: &str, output_name: &str) {
    let Some(program) = xkbcomp() else {
        println!("skipped: xkbcomp is not installed");
        return;
    };
    let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(output_name);
    let mut child = Command::new(program)
        .env_clear()
        .args(["-w", "0", "-"])
        .arg(&output)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("xkbcomp");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(text.as_bytes())
        .expect("write the keymap");
    let result = child.wait_with_output().expect("xkbcomp output");
    let messages = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "xkbcomp: {messages}\n{text}");
    assert!(!messages.contains("Error"), "xkbcomp: {messages}");
    assert!(output.is_file());
    let _ = std::fs::remove_file(&output);
}

/// The text the keys of `requests` type, each decoded with the latest keymap
/// before it, with their evdev codes and the times of every key event.
fn typed(requests: &[Request]) -> (String, Vec<u32>, Vec<u32>) {
    let mut keymap: Option<BTreeMap<u32, Keysym>> = None;
    let mut text = String::new();
    let mut codes = Vec::new();
    let mut times = Vec::new();
    let mut pending_press: Option<u32> = None;
    for request in requests {
        match request {
            Request::Keymap { .. } => {
                keymap = Some(keysyms(&compile(&keymap_text(request))));
            }
            Request::Key { time, key, state } => {
                times.push(*time);
                match (*state, pending_press) {
                    (1, None) => pending_press = Some(*key),
                    (0, Some(pressed)) => {
                        assert_eq!(pressed, *key, "a release of the key pressed");
                        pending_press = None;
                        let keysym = keymap.as_ref().expect("a keymap before keys")[key];
                        codes.push(*key);
                        if keysym == Keysym::from_name("Return").expect("Return") {
                            text.push('\n');
                        } else {
                            text.push(keysym.to_char().expect("a character keysym"));
                        }
                    }
                    other => panic!("not a press/release pair: {other:?}"),
                }
            }
            _ => {}
        }
    }
    assert!(pending_press.is_none());
    (text, codes, times)
}

/// The evdev codes of the fixed keys.
fn fixed_codes() -> HashSet<u32> {
    PC_KEYS
        .iter()
        .chain(MODIFIER_KEYS.iter())
        .map(|(_, code)| *code)
        .chain([0])
        .collect()
}

#[test]
fn new_without_the_manager_fails_with_bind() {
    let fake = start(Offer {
        input_method: false,
        virtual_keyboard: false,
    });
    let _event_loop = fake.event_loop();
    let seat = seat(&fake);
    match VirtualKeyboard::new(&fake.conn, &fake.globals, &seat) {
        Err(Error::Bind(BindError::Missing(name))) => {
            assert_eq!(name, "zwp_virtual_keyboard_manager_v1");
        }
        other => panic!("expected Error::Bind, got {other:?}"),
    }
}

#[test]
fn new_without_an_event_loop_is_unsupported() {
    let fake = start(both());
    let seat = seat(&fake);
    assert!(EventLoop::current().is_none());
    assert!(matches!(
        VirtualKeyboard::new(&fake.conn, &fake.globals, &seat),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn the_first_keymap_has_the_named_keys_on_their_pc_keycodes() {
    let fake = start(both());
    let _event_loop = fake.event_loop();
    let seat = seat(&fake);
    let keyboard = VirtualKeyboard::new(&fake.conn, &fake.globals, &seat).expect("keyboard");
    fake.roundtrip();
    assert!(keyboard.is_available());
    let requests = fake.recorder.all();
    let seat_id = seat.proxy().expect("seat").id();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(
        requests[0],
        Request::CreateVirtualKeyboard { seat: seat_id }
    );
    let text = keymap_text(&requests[1]);

    // HyperWM's libxkbcommon port.
    let keymap = compile(&text);
    let keys = keysyms(&keymap);
    for (name, code) in PC_KEYS {
        let keysym = Keysym::from_name(name).expect(name);
        assert_eq!(keys.get(&code), Some(&keysym), "{name} on {code}");
        let stroke = keymap.key_for(keysym, 0).expect(name);
        assert_eq!((stroke.keycode, stroke.modifiers), (code, 0), "{name}");
        let key = NamedKey::from_name(name).expect(name);
        assert_eq!(key.keycode(), Some(code + 8), "{name}");
    }
    for (name, code) in MODIFIER_KEYS {
        let keysym = Keysym::from_name(name).expect(name);
        assert_eq!(keys.get(&code), Some(&keysym), "{name} on {code}");
    }
    assert!(!keys.contains_key(&0), "keycode 8 has no keysym");
    assert_eq!(keys.len(), 29 + 5, "only the fixed keys: {keys:?}");
    assert_eq!(keymap.modifier_mask("Shift"), 1);
    assert_eq!(keymap.modifier_mask("Control"), 4);
    assert_eq!(keymap.modifier_mask("Mod1"), 8);
    assert_eq!(keymap.modifier_mask("Mod4"), 64);
    assert_eq!(keymap.modifier_mask("Alt"), 8, "Alt is Mod1");
    assert_eq!(keymap.modifier_mask("Super"), 64, "Super is Mod4");
    assert_eq!(keymap.modifier_mask("NumLock"), 16, "NumLock is Mod2");

    check_with_xkbcomp(&text, "im-virtual-keyboard-named.xkm");
}

#[test]
fn text_is_typed_with_its_code_points_in_the_keymap() {
    let (fake, _event_loop, keyboard) = keyboard();
    fake.recorder.clear();
    let text = "zażółć gęślą\n";
    keyboard.type_text(text).expect("type_text");
    fake.roundtrip();
    let requests = fake.recorder.all();

    // One keymap before the keys, holding each distinct code point once on
    // a keycode outside the fixed keys.
    assert!(
        matches!(requests[0], Request::Keymap { .. }),
        "{requests:?}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| matches!(request, Request::Keymap { .. }))
            .count(),
        1
    );
    let text_of_keymap = keymap_text(&requests[0]);
    check_with_xkbcomp(&text_of_keymap, "im-virtual-keyboard-text.xkm");
    let keys = keysyms(&compile(&text_of_keymap));
    let fixed = fixed_codes();
    let distinct: HashSet<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    for c in &distinct {
        let holders: Vec<u32> = keys
            .iter()
            .filter(|(_, keysym)| keysym.to_char() == Some(*c))
            .map(|(code, _)| *code)
            .collect();
        assert_eq!(holders.len(), 1, "{c:?} on {holders:?}");
        assert!(!fixed.contains(&holders[0]), "{c:?} on a fixed key");
    }
    assert_eq!(keys.len(), 34 + distinct.len());

    let (decoded, codes, times) = typed(&requests);
    assert_eq!(decoded, text);
    assert_eq!(codes[6], 57, "space on KEY_SPACE");
    assert_eq!(*codes.last().expect("newline"), 28, "newline as Return");
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");
    assert!(
        !requests
            .iter()
            .any(|request| matches!(request, Request::Modifiers(..)))
    );
}

#[test]
fn modifiers_wrap_the_keys_they_hold() {
    let (fake, _event_loop, keyboard) = keyboard();
    fake.recorder.clear();
    keyboard
        .type_with_modifiers("c", Modifiers::CONTROL)
        .expect("Ctrl+C");
    fake.roundtrip();
    let requests = fake.recorder.all();
    assert!(
        matches!(requests[0], Request::Keymap { .. }),
        "{requests:?}"
    );
    // 46 = KEY_C, the key of c on a US keyboard.
    assert!(
        matches!(
            &requests[1..],
            [
                Request::Modifiers(4, 0, 0, 0),
                Request::Key {
                    key: 46,
                    state: 1,
                    ..
                },
                Request::Key {
                    key: 46,
                    state: 0,
                    ..
                },
                Request::Modifiers(0, 0, 0, 0),
            ]
        ),
        "{requests:?}"
    );
    let keys = keysyms(&compile(&keymap_text(&requests[0])));
    assert_eq!(keys[&46], Keysym::from_char('c'));

    fake.recorder.clear();
    keyboard
        .key_with_modifiers(NamedKey::Left, Modifiers::SHIFT)
        .expect("Shift+Left");
    keyboard.key(NamedKey::IsoLeftTab).expect("ISO_Left_Tab");
    keyboard.key(NamedKey::F(12)).expect("F12");
    keyboard
        .key_with_modifiers(NamedKey::Return, Modifiers::ALT.union(Modifiers::SUPER))
        .expect("Alt+Super+Return");
    fake.roundtrip();
    let requests = fake.recorder.all();
    assert!(
        matches!(
            requests.as_slice(),
            [
                Request::Modifiers(1, 0, 0, 0),
                Request::Key {
                    key: 105,
                    state: 1,
                    ..
                },
                Request::Key {
                    key: 105,
                    state: 0,
                    ..
                },
                Request::Modifiers(0, 0, 0, 0),
                Request::Key {
                    key: 194,
                    state: 1,
                    ..
                },
                Request::Key {
                    key: 194,
                    state: 0,
                    ..
                },
                Request::Key {
                    key: 88,
                    state: 1,
                    ..
                },
                Request::Key {
                    key: 88,
                    state: 0,
                    ..
                },
                Request::Modifiers(72, 0, 0, 0),
                Request::Key {
                    key: 28,
                    state: 1,
                    ..
                },
                Request::Key {
                    key: 28,
                    state: 0,
                    ..
                },
                Request::Modifiers(0, 0, 0, 0),
            ]
        ),
        "{requests:?}"
    );

    fake.recorder.clear();
    assert!(matches!(
        keyboard.key(NamedKey::F(13)),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        keyboard.key(NamedKey::F(0)),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(keyboard.type_text(""), Err(Error::Invalid(_))));
    assert!(matches!(
        keyboard.type_text("\u{7}\u{1b}"),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        Modifiers::from_names(&["Control", "Hyper"]),
        Err("Hyper".to_owned())
    );
    assert_eq!(
        Modifiers::from_names(&["Shift", "Super"]).map(Modifiers::mask),
        Ok(1 | 64)
    );
    fake.roundtrip();
    assert_eq!(fake.recorder.all(), []);
}

#[test]
fn typed_code_points_leave_the_keymap_after_the_delay() {
    let (fake, event_loop, keyboard) = keyboard();
    let keymaps = |fake: &Fake| {
        fake.recorder
            .all()
            .into_iter()
            .filter(|request| matches!(request, Request::Keymap { .. }))
            .collect::<Vec<_>>()
    };

    // 300 ms after the last key a keymap without code points was sent.
    fake.recorder.clear();
    keyboard.type_text("é").expect("type");
    let typed_at = Instant::now();
    run_for(&event_loop, Duration::from_millis(300));
    fake.roundtrip();
    let sent = keymaps(&fake);
    assert_eq!(sent.len(), 2, "the code point's keymap and the reset");
    let (reset_at, _) = fake
        .recorder
        .timed()
        .into_iter()
        .rfind(|(_, request)| matches!(request, Request::Keymap { .. }))
        .expect("reset");
    assert!(reset_at.duration_since(typed_at) < Duration::from_millis(300));
    assert_eq!(keysyms(&compile(&keymap_text(&sent[1]))).len(), 34);

    // reset_keymap after that sends nothing new.
    fake.recorder.clear();
    keyboard.reset_keymap();
    fake.roundtrip();
    assert_eq!(keymaps(&fake).len(), 0);

    // 50 ms after a key it leaves the reset to the timer.
    keyboard.type_text("ü").expect("type");
    run_for(&event_loop, Duration::from_millis(50));
    fake.recorder.clear();
    keyboard.reset_keymap();
    fake.roundtrip();
    assert_eq!(keymaps(&fake).len(), 0, "not at once after 50 ms");
    assert!(run_until(&event_loop, WAIT, || {
        fake.roundtrip();
        !keymaps(&fake).is_empty()
    }));
    assert_eq!(
        keysyms(&compile(&keymap_text(&keymaps(&fake)[0]))).len(),
        34
    );

    // At once when the delay passed (the timer has not run: no dispatch).
    keyboard.type_text("ß").expect("type");
    std::thread::sleep(Duration::from_millis(250));
    fake.recorder.clear();
    keyboard.reset_keymap();
    fake.roundtrip();
    assert_eq!(keymaps(&fake).len(), 1, "reset at once");
    run_for(&event_loop, Duration::from_millis(50));
    fake.roundtrip();
    assert_eq!(keymaps(&fake).len(), 1, "the timer was stopped");
}

#[test]
fn a_text_with_more_code_points_than_keycodes_is_typed_in_parts() {
    let (fake, event_loop, keyboard) = keyboard();
    let count = VirtualKeyboard::TEXT_KEYCODES + 1;
    assert_eq!(count, 214);
    let text: String = (0x100..0x100 + count as u32)
        .map(|value| char::from_u32(value).expect("char"))
        .collect();
    fake.recorder.clear();
    let before = Instant::now();
    keyboard.type_text(&text).expect("type");
    // A call made meanwhile waits behind the rest.
    keyboard.key(NamedKey::Escape).expect("Escape");
    fake.roundtrip();
    let first = fake.recorder.all();
    let keys = |requests: &[Request]| {
        requests
            .iter()
            .filter(|request| matches!(request, Request::Key { .. }))
            .count()
    };
    assert_eq!(keys(&first), 2 * 213, "213 keys at once");
    assert!(matches!(first[0], Request::Keymap { .. }));

    assert!(run_until(&event_loop, WAIT, || {
        fake.roundtrip();
        keys(&fake.recorder.all()) == 2 * 215
    }));
    let timed = fake.recorder.timed();
    let (fresh_at, fresh) = timed
        .iter()
        .filter(|(_, request)| matches!(request, Request::Keymap { .. }))
        .nth(1)
        .cloned()
        .expect("a fresh keymap");
    assert!(
        fresh_at.duration_since(before) >= VirtualKeyboard::KEYMAP_RESET_DELAY,
        "the rest came after {:?}",
        fresh_at.duration_since(before)
    );
    // The fresh keymap holds the last code point only.
    let fresh_keys = keysyms(&compile(&keymap_text(&fresh)));
    assert_eq!(fresh_keys.len(), 35);
    let requests: Vec<Request> = timed.into_iter().map(|(_, request)| request).collect();
    let fresh_index = requests
        .iter()
        .position(|request| *request == fresh)
        .expect("index");
    assert_eq!(keys(&requests[..fresh_index]), 2 * 213);
    let (decoded, codes, times) = typed(&requests);
    let mut expected = text.clone();
    // Escape is no character: decoded apart.
    assert_eq!(*codes.last().expect("Escape"), 1);
    expected.push(
        Keysym::from_name("Escape")
            .expect("Escape")
            .to_char()
            .unwrap_or('\u{1b}'),
    );
    assert_eq!(decoded, expected);
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn a_held_key_keeps_the_keymap() {
    let (fake, event_loop, keyboard) = keyboard();
    keyboard.key_press(NamedKey::BackSpace).expect("press");
    assert!(matches!(
        keyboard.key_press(NamedKey::BackSpace),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        keyboard.key_release(NamedKey::Delete),
        Err(Error::Invalid(_))
    ));
    keyboard.type_text("ñ").expect("type");
    fake.roundtrip();
    fake.recorder.clear();
    run_for(&event_loop, Duration::from_millis(300));
    fake.roundtrip();
    assert_eq!(fake.recorder.all(), [], "no reset while a key is held");
    keyboard.key_release(NamedKey::BackSpace).expect("release");
    fake.roundtrip();
    assert!(matches!(
        fake.recorder.all().as_slice(),
        [Request::Key {
            key: 14,
            state: 0,
            ..
        }]
    ));
    assert!(run_until(&event_loop, WAIT, || {
        fake.roundtrip();
        fake.recorder
            .all()
            .iter()
            .any(|request| matches!(request, Request::Keymap { .. }))
    }));

    // A key still down when the keyboard is dropped is released.
    keyboard.key_press(NamedKey::Left).expect("press");
    fake.roundtrip();
    fake.recorder.clear();
    drop(keyboard);
    fake.roundtrip();
    assert!(
        matches!(
            fake.recorder.all().as_slice(),
            [
                Request::Key {
                    key: 105,
                    state: 0,
                    ..
                },
                Request::VirtualKeyboardDestroy
            ]
        ),
        "{:?}",
        fake.recorder.all()
    );
}

#[test]
fn removing_the_manager_makes_it_unavailable() {
    let (fake, event_loop, keyboard) = keyboard();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let seen = seen.clone();
        keyboard.subscribe(move |available| seen.borrow_mut().push(*available))
    };
    fake.run(|state| state.remove_global("zwp_virtual_keyboard_manager_v1"));
    assert!(run_until(&event_loop, WAIT, || !keyboard.is_available()));
    assert_eq!(*seen.borrow(), [false]);
    assert!(matches!(keyboard.type_text("a"), Err(Error::Gone)));
    assert!(matches!(keyboard.key(NamedKey::Return), Err(Error::Gone)));
    assert!(matches!(
        keyboard.key_press(NamedKey::Return),
        Err(Error::Gone)
    ));
    keyboard.reset_keymap();
}

#[test]
fn keys_still_down_are_released_when_the_manager_goes() {
    // The keyboard object outlives its manager's global; a key held by
    // `key_press` is released before its `destroy`, as when the keyboard is
    // dropped (virtual-keyboard-unstable-v1 says nothing of held keys on
    // destroy, so the client releases them itself).
    let (fake, event_loop, keyboard) = keyboard();
    keyboard.key_press(NamedKey::Left).expect("press");
    fake.roundtrip();
    fake.recorder.clear();
    fake.run(|state| state.remove_global("zwp_virtual_keyboard_manager_v1"));
    assert!(run_until(&event_loop, WAIT, || !keyboard.is_available()));
    fake.roundtrip();
    let requests: Vec<Request> = fake
        .recorder
        .all()
        .into_iter()
        .filter(|request| {
            matches!(
                request,
                Request::Key { .. } | Request::VirtualKeyboardDestroy
            )
        })
        .collect();
    assert!(
        matches!(
            requests.as_slice(),
            [
                Request::Key {
                    key: 105,
                    state: 0,
                    ..
                },
                Request::VirtualKeyboardDestroy
            ]
        ),
        "{requests:?}"
    );
    // Nothing is held any more: the release is not repeated on drop.
    fake.recorder.clear();
    drop(keyboard);
    fake.roundtrip();
    assert!(
        !fake
            .recorder
            .all()
            .iter()
            .any(|request| matches!(request, Request::Key { .. })),
        "{:?}",
        fake.recorder.all()
    );
}
