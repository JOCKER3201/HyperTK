//! HyperTK, no upstream counterpart: types text and keys into the focused
//! client of a compositor with `zwp_virtual_keyboard_v1`, for tests in the
//! nested test rig (which has no input devices).
//!
//! Usage: `hypertk-keyboard [--layout L] [--variant V] <step>...`, steps:
//! `type TEXT` (every character through the key that produces it in the
//! layout, with Shift or AltGr held as the keymap requires), `key CHORD`
//! (a keysym name with optional `ctrl+`, `shift+`, `alt+`, `super+`
//! prefixes, such as `Return`, `ctrl+a`, `shift+Left`), `wait MS`.
//! The keymap (default layout `us`) is compiled from the system's XKB data
//! by HyperWM's libxkbcommon port and sent as the virtual keyboard's
//! keymap.

use std::os::fd::AsFd;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use hypertk::input::{Keymap, Keysym};
use hypertk::protocols::GlobalList;
use hypertk::protocols::virtual_keyboard_unstable_v1::{
    CcZwpVirtualKeyboardManagerV1, CcZwpVirtualKeyboardV1,
    ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE,
};
use hypertk::protocols::wayland::{CcWlSeat, WL_SEAT_INTERFACE};
use hypertk::wayland_client::Connection;

const USAGE: &str = "usage: hypertk-keyboard [--layout L] [--variant V] \
     (type TEXT | key CHORD | wait MS)...";

/// How long a new virtual keyboard settles before the first key.
const KEYBOARD_SETTLE: Duration = Duration::from_millis(200);

/// `wl_keyboard.keymap_format.xkb_v1`.
const KEYMAP_FORMAT_XKB_V1: u32 = 1;

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Type(String),
    Key(Chord),
    Wait(u64),
}

/// A keysym with modifiers.
#[derive(Clone, Debug, PartialEq)]
struct Chord {
    ctrl: bool,
    shift: bool,
    alt: bool,
    logo: bool,
    keysym: Keysym,
}

#[derive(Debug, PartialEq)]
struct Script {
    layout: String,
    variant: String,
    steps: Vec<Step>,
}

fn parse_chord(text: &str) -> Result<Chord, String> {
    let mut chord = Chord {
        ctrl: false,
        shift: false,
        alt: false,
        logo: false,
        keysym: Keysym::NONE,
    };
    let mut parts: Vec<&str> = text.split('+').collect();
    // A trailing "+" names the plus key ("ctrl++").
    if text.ends_with("++") {
        parts.pop();
        parts.pop();
        parts.push("plus");
    }
    let name = parts.pop().filter(|n| !n.is_empty()).ok_or("empty key")?;
    for modifier in parts {
        match modifier.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => chord.ctrl = true,
            "shift" => chord.shift = true,
            "alt" => chord.alt = true,
            "super" | "logo" | "meta" => chord.logo = true,
            other => return Err(format!("unknown modifier {other}")),
        }
    }
    chord.keysym = Keysym::from_name(name).ok_or_else(|| format!("unknown keysym {name}"))?;
    Ok(chord)
}

fn parse(args: &[String]) -> Result<Script, String> {
    let mut script = Script {
        layout: "us".into(),
        variant: String::new(),
        steps: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--layout" => script.layout = iter.next().ok_or("--layout needs a name")?.clone(),
            "--variant" => script.variant = iter.next().ok_or("--variant needs a name")?.clone(),
            "type" => script
                .steps
                .push(Step::Type(iter.next().ok_or("type needs text")?.clone())),
            "key" => script.steps.push(Step::Key(parse_chord(
                iter.next().ok_or("key needs a chord")?,
            )?)),
            "wait" => {
                let ms = iter
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .ok_or("wait needs milliseconds")?;
                script.steps.push(Step::Wait(ms));
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(script)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("hypertk-keyboard {}", hypertk::VERSION);
        return ExitCode::SUCCESS;
    }
    let script = match parse(&args) {
        Ok(script) => script,
        Err(error) => {
            eprintln!("hypertk-keyboard: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&script) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hypertk-keyboard: {error}");
            ExitCode::FAILURE
        }
    }
}

/// One key press with modifiers, as the virtual keyboard sends it.
struct Stroke {
    keycode: u32,
    modifiers: u32,
}

fn chord_stroke(keymap: &Keymap, chord: &Chord) -> Result<Stroke, String> {
    let base = keymap
        .key_for(chord.keysym, 0)
        .or_else(|| keymap.key_for(chord.keysym.to_lower(), 0))
        .ok_or_else(|| format!("no key for keysym {:?} in the layout", chord.keysym.name()))?;
    let mut modifiers = base.modifiers;
    for (on, name) in [
        (chord.ctrl, "Control"),
        (chord.shift, "Shift"),
        (chord.alt, "Mod1"),
        (chord.logo, "Mod4"),
    ] {
        if on {
            modifiers |= keymap.modifier_mask(name);
        }
    }
    Ok(Stroke {
        keycode: base.keycode,
        modifiers,
    })
}

fn run(script: &Script) -> Result<(), String> {
    let keymap = Keymap::from_names(&script.layout, &script.variant, "").ok_or_else(|| {
        format!(
            "the keymap {}({}) does not compile",
            script.layout, script.variant
        )
    })?;
    // Resolve every step first, so a missing key fails before typing.
    let mut plan: Vec<Result<Vec<Stroke>, u64>> = Vec::new();
    for step in &script.steps {
        match step {
            Step::Type(text) => {
                let mut strokes = Vec::new();
                for c in text.chars() {
                    let stroke = keymap
                        .key_for(Keysym::from_char(c), 0)
                        .ok_or_else(|| format!("no key types {c:?} in the layout"))?;
                    strokes.push(Stroke {
                        keycode: stroke.keycode,
                        modifiers: stroke.modifiers,
                    });
                }
                plan.push(Ok(strokes));
            }
            Step::Key(chord) => plan.push(Ok(vec![chord_stroke(&keymap, chord)?])),
            Step::Wait(ms) => plan.push(Err(*ms)),
        }
    }

    let conn = Connection::connect(None).map_err(|e| format!("connect: {e}"))?;
    let globals = GlobalList::new(&conn).map_err(|e| format!("globals: {e}"))?;
    let seat = CcWlSeat::new(
        globals
            .bind(&WL_SEAT_INTERFACE, 1..=1)
            .map_err(|e| e.to_string())?,
    );
    let manager = CcZwpVirtualKeyboardManagerV1::new(
        globals
            .bind(&ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE, 1..=1)
            .map_err(|e| e.to_string())?,
    );
    let keyboard = CcZwpVirtualKeyboardV1::new(
        manager
            .send_create_virtual_keyboard(&seat)
            .ok_or("create_virtual_keyboard failed")?,
    );
    let (fd, size) = keymap.to_memfd().map_err(|e| format!("keymap: {e}"))?;
    keyboard.send_keymap(KEYMAP_FORMAT_XKB_V1, fd.as_fd(), size);
    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
    // A new keyboard is announced to clients (seat capabilities, keymap,
    // keyboard enter) before its first key arrives: a key sent at once
    // can reach a client that has no keyboard object yet.
    std::thread::sleep(KEYBOARD_SETTLE);
    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;

    let start = Instant::now();
    let time = || start.elapsed().as_millis() as u32;
    let pause = || std::thread::sleep(Duration::from_millis(15));
    for step in plan {
        match step {
            Ok(strokes) => {
                for stroke in strokes {
                    if stroke.modifiers != 0 {
                        keyboard.send_modifiers(stroke.modifiers, 0, 0, 0);
                    }
                    keyboard.send_key(time(), stroke.keycode, 1);
                    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                    pause();
                    keyboard.send_key(time(), stroke.keycode, 0);
                    if stroke.modifiers != 0 {
                        keyboard.send_modifiers(0, 0, 0, 0);
                    }
                    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                    pause();
                }
            }
            Err(ms) => {
                conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
    }
    keyboard.send_destroy();
    conn.roundtrip().map_err(|e| format!("roundtrip: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn scripts_are_parsed() {
        let script = parse(&args(&[
            "--layout",
            "pl",
            "type",
            "zażółć",
            "key",
            "ctrl+shift+Left",
            "wait",
            "20",
            "key",
            "Return",
        ]))
        .unwrap();
        assert_eq!(script.layout, "pl");
        assert_eq!(script.variant, "");
        assert_eq!(script.steps.len(), 4);
        assert_eq!(script.steps[0], Step::Type("zażółć".into()));
        // Keysym values from xkbcommon-keysyms.h.
        assert_eq!(
            script.steps[1],
            Step::Key(Chord {
                ctrl: true,
                shift: true,
                alt: false,
                logo: false,
                keysym: Keysym::LEFT,
            })
        );
        assert_eq!(script.steps[2], Step::Wait(20));
        assert!(matches!(&script.steps[3], Step::Key(c) if c.keysym == Keysym::RETURN));
        assert!(matches!(
            parse_chord("ctrl++").map(|c| c.keysym),
            Ok(Keysym(0x2b))
        ));
        assert!(parse(&args(&["key", "hyper+a"])).is_err());
        assert!(parse(&args(&["key", "NoSuchKey"])).is_err());
        assert!(parse(&args(&["type"])).is_err());
        assert!(parse(&args(&["wait", "x"])).is_err());
        assert!(parse(&args(&["bogus"])).is_err());
    }
}
