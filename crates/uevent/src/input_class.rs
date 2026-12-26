// Clean-room libudev replacement: input device classification for systems
// without a udev daemon. The rules are this crate's own, derived from the
// kernel input documentation (Documentation/input/event-codes.rst: device
// properties and the expected capabilities of mice, touchpads, touchscreens,
// tablets, joysticks, accelerometers and switches) and from the libinput
// documentation of the ID_INPUT* properties it consumes. Event code values
// are the Linux uapi interface constants (input-event-codes.h). No upstream
// file is translated.

//! `ID_INPUT*` properties computed from evdev capability bitmaps.
//!
//! The kernel exposes an input device's capabilities in sysfs below its
//! `inputN` directory: `capabilities/{ev,key,rel,abs,sw}` and `properties`.
//! Each file is a bitmap printed as hexadecimal words of the kernel's `long`
//! width, most significant word first, separated by spaces.

use std::path::Path;

pub const EV_KEY: usize = 0x01;
pub const EV_REL: usize = 0x02;
pub const EV_ABS: usize = 0x03;
pub const EV_SW: usize = 0x05;

pub const INPUT_PROP_POINTER: usize = 0x00;
pub const INPUT_PROP_DIRECT: usize = 0x01;
pub const INPUT_PROP_POINTING_STICK: usize = 0x05;
pub const INPUT_PROP_ACCELEROMETER: usize = 0x06;

pub const REL_X: usize = 0x00;
pub const REL_Y: usize = 0x01;
pub const REL_HWHEEL: usize = 0x06;
pub const REL_WHEEL: usize = 0x08;
pub const REL_WHEEL_HI_RES: usize = 0x0b;
pub const REL_HWHEEL_HI_RES: usize = 0x0c;

pub const ABS_X: usize = 0x00;
pub const ABS_Y: usize = 0x01;
pub const ABS_Z: usize = 0x02;
pub const ABS_RX: usize = 0x03;
pub const ABS_RY: usize = 0x04;
pub const ABS_RZ: usize = 0x05;
pub const ABS_THROTTLE: usize = 0x06;
pub const ABS_RUDDER: usize = 0x07;
pub const ABS_WHEEL: usize = 0x08;
pub const ABS_GAS: usize = 0x09;
pub const ABS_BRAKE: usize = 0x0a;
pub const ABS_HAT0X: usize = 0x10;
pub const ABS_HAT0Y: usize = 0x11;
pub const ABS_MT_POSITION_X: usize = 0x35;
pub const ABS_MT_POSITION_Y: usize = 0x36;

pub const KEY_ESC: usize = 1;
pub const KEY_1: usize = 2;
pub const KEY_0: usize = 11;
pub const KEY_Q: usize = 16;
pub const KEY_P: usize = 25;
pub const KEY_ENTER: usize = 28;
pub const KEY_A: usize = 30;
pub const KEY_L: usize = 38;
pub const KEY_Z: usize = 44;
pub const KEY_M: usize = 50;
pub const KEY_SPACE: usize = 57;
pub const BTN_MISC: usize = 0x100;
pub const BTN_0: usize = 0x100;
pub const BTN_9: usize = 0x109;
pub const BTN_MOUSE: usize = 0x110;
pub const BTN_LEFT: usize = 0x110;
pub const BTN_RIGHT: usize = 0x111;
pub const BTN_MIDDLE: usize = 0x112;
pub const BTN_TASK: usize = 0x117;
pub const BTN_JOYSTICK: usize = 0x120;
pub const BTN_GAMEPAD: usize = 0x130;
pub const BTN_DIGI: usize = 0x140;
pub const BTN_TOOL_PEN: usize = 0x140;
pub const BTN_TOOL_RUBBER: usize = 0x141;
pub const BTN_TOOL_BRUSH: usize = 0x142;
pub const BTN_TOOL_PENCIL: usize = 0x143;
pub const BTN_TOOL_AIRBRUSH: usize = 0x144;
pub const BTN_TOOL_FINGER: usize = 0x145;
pub const BTN_TOOL_MOUSE: usize = 0x146;
pub const BTN_TOOL_LENS: usize = 0x147;
pub const BTN_TOUCH: usize = 0x14a;
pub const BTN_STYLUS: usize = 0x14b;
pub const BTN_STYLUS2: usize = 0x14c;
pub const KEY_OK: usize = 0x160;
pub const BTN_TRIGGER_HAPPY: usize = 0x2c0;
pub const BTN_TRIGGER_HAPPY40: usize = 0x2e7;
pub const KEY_MAX: usize = 0x2ff;

/// A capability bitmap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap {
    words: Vec<u64>,
    word_bits: u32,
}

impl Bitmap {
    /// Parses the sysfs text form. The word width is the kernel's `long`:
    /// 64 bits when any word is longer than eight digits, otherwise the
    /// width of this process's `usize` (equal to the kernel's for native
    /// processes).
    pub fn parse(text: &str) -> Self {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let word_bits = if tokens.iter().any(|t| t.len() > 8) {
            64
        } else {
            usize::BITS.min(64)
        };
        let words = tokens
            .iter()
            .rev()
            .map(|t| u64::from_str_radix(t, 16).unwrap_or(0))
            .collect();
        Self { words, word_bits }
    }

    /// A bitmap with the given bits set (tests and synthetic devices).
    pub fn from_bits(bits: &[usize]) -> Self {
        let mut words = Vec::new();
        for &bit in bits {
            let w = bit / 64;
            if words.len() <= w {
                words.resize(w + 1, 0u64);
            }
            words[w] |= 1u64 << (bit % 64);
        }
        Self {
            words,
            word_bits: 64,
        }
    }

    /// The sysfs text form of this bitmap with 64-bit words.
    pub fn to_sysfs(&self) -> String {
        let mut words: Vec<u64> = self.words.clone();
        while words.len() > 1 && words.last() == Some(&0) {
            words.pop();
        }
        if words.is_empty() {
            return "0".to_owned();
        }
        words
            .iter()
            .rev()
            .map(|w| format!("{w:x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether `bit` is set.
    pub fn test(&self, bit: usize) -> bool {
        if self.word_bits == 0 {
            return false;
        }
        let bits = self.word_bits as usize;
        self.words
            .get(bit / bits)
            .is_some_and(|w| (w >> (bit % bits)) & 1 == 1)
    }

    /// Whether any bit in `range` is set.
    pub fn any_in(&self, range: std::ops::Range<usize>) -> bool {
        range.into_iter().any(|b| self.test(b))
    }

    /// Whether every bit in `bits` is set.
    pub fn all(&self, bits: impl IntoIterator<Item = usize>) -> bool {
        bits.into_iter().all(|b| self.test(b))
    }

    /// Whether no bit is set.
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }
}

/// The capabilities of one input device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub ev: Bitmap,
    pub key: Bitmap,
    pub rel: Bitmap,
    pub abs: Bitmap,
    pub sw: Bitmap,
    pub prop: Bitmap,
}

impl Capabilities {
    /// Reads the capabilities of the `inputN` directory `dir`. Returns
    /// `None` when `dir/capabilities/ev` does not exist.
    pub fn from_sysfs(dir: &Path) -> Option<Self> {
        let caps = dir.join("capabilities");
        let read = |p: &Path| {
            std::fs::read_to_string(p)
                .map(|s| Bitmap::parse(&s))
                .unwrap_or_default()
        };
        let ev = std::fs::read_to_string(caps.join("ev")).ok()?;
        Some(Self {
            ev: Bitmap::parse(&ev),
            key: read(&caps.join("key")),
            rel: read(&caps.join("rel")),
            abs: read(&caps.join("abs")),
            sw: read(&caps.join("sw")),
            prop: read(&dir.join("properties")),
        })
    }

    /// Reads the capabilities of an input class device: its own directory
    /// when it is an `inputN` device, its parent for `eventN`, `mouseN` and
    /// `jsN` nodes.
    pub fn for_device(syspath: &Path) -> Option<Self> {
        Self::from_sysfs(syspath).or_else(|| Self::from_sysfs(syspath.parent()?))
    }
}

/// Whether the device has any key that is not a button: codes below
/// `BTN_MISC`, from `KEY_OK` up to the trigger-happy buttons, and above them.
fn has_keys(c: &Capabilities) -> bool {
    c.key.any_in(KEY_ESC..BTN_MISC)
        || c.key.any_in(KEY_OK..BTN_TRIGGER_HAPPY)
        || c.key.any_in(BTN_TRIGGER_HAPPY40 + 1..KEY_MAX + 1)
}

/// A full keyboard has the escape key, the digit row, the three letter rows,
/// enter and space.
fn is_keyboard(c: &Capabilities) -> bool {
    c.key.test(KEY_ESC)
        && c.key.all(KEY_1..=KEY_0)
        && c.key.all(KEY_Q..=KEY_P)
        && c.key.all(KEY_A..=KEY_L)
        && c.key.all(KEY_Z..=KEY_M)
        && c.key.test(KEY_ENTER)
        && c.key.test(KEY_SPACE)
}

/// Computes the classification. Returns `(name, "1")` pairs in a fixed order,
/// `ID_INPUT` first; an empty result means the device is nothing libinput
/// handles.
///
/// The rules, in order of precedence (each is derived from what the kernel
/// documents for the class and from what libinput expects of the tag):
///
/// 1. `INPUT_PROP_ACCELEROMETER` marks an accelerometer, and so do three
///    absolute axes (`ABS_X`, `ABS_Y`, `ABS_Z`) on a device that has no keys,
///    no relative axes and no switches. Its axes are not a pointer, so no
///    pointer class is computed for it.
/// 2. A device with an absolute position (`ABS_X`/`ABS_Y` or the multitouch
///    pair) is, in this order:
///    - a *tablet pad* when it has numbered buttons or the `BTN_STYLUS` marker
///      that pads carry, and no tool, no touch and no full keyboard: both
///      `ID_INPUT_TABLET` and `ID_INPUT_TABLET_PAD`;
///    - a *tablet* when it reports a pen-like tool (or a stylus button and
///      touch);
///    - a *touchpad* when it reports a finger tool and is not a direct device;
///    - an absolute *mouse* (virtual machine tablets) with mouse buttons on an
///      indirect device;
///    - a *touchscreen* with `BTN_TOUCH` or `INPUT_PROP_DIRECT`;
///    - a *joystick* with joystick or gamepad buttons or axes.
/// 3. Relative X/Y with mouse buttons is a *mouse*; `INPUT_PROP_POINTING_STICK`
///    adds the pointing stick class (and the mouse class).
/// 4. Mouse buttons on a device without any pointer axes (neither relative X/Y
///    nor an absolute position) make it a *mouse* as well: a button-only
///    device is still a pointer device.
/// 5. A device whose only capabilities are wheel axes (`REL_WHEEL`, `REL_HWHEEL` and their high-resolution
///    variants, nothing else relative, no keys, no absolute position) is a *mouse*: the kernel documents the wheel
///    axes as pointer axes, and a scroll wheel without buttons (a rotary encoder, a virtual wheel) has no other
///    class a consumer could handle it as.
/// 6. Any key that is not a button is `ID_INPUT_KEY`; a full set of letter,
///    digit, enter and space keys is also `ID_INPUT_KEYBOARD`.
/// 7. Switches are `ID_INPUT_SWITCH`.
///
/// `ID_INPUT_TRACKBALL` is never computed: nothing in the capabilities tells a
/// trackball from a mouse. It exists only when a udev database provides it.
pub fn classify(c: &Capabilities) -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<&'static str> = Vec::new();

    let has_key = c.ev.test(EV_KEY);
    let key = |b: usize| has_key && c.key.test(b);
    let key_in = |r: std::ops::Range<usize>| has_key && c.key.any_in(r);
    let abs = |b: usize| c.ev.test(EV_ABS) && c.abs.test(b);
    let rel = |b: usize| c.ev.test(EV_REL) && c.rel.test(b);

    let abs_xy = abs(ABS_X) && abs(ABS_Y);
    let abs_mt_xy = abs(ABS_MT_POSITION_X) && abs(ABS_MT_POSITION_Y);
    let abs_position = abs_xy || abs_mt_xy;
    let rel_xy = rel(REL_X) && rel(REL_Y);
    let direct = c.prop.test(INPUT_PROP_DIRECT);
    let pointing_stick = c.prop.test(INPUT_PROP_POINTING_STICK);
    // A device with three absolute axes and nothing else (no keys, no relative axes, no switches) is a motion
    // sensor even when the driver did not set the property: it has no way to be a pointer, a joystick or a tablet.
    let three_axes_only =
        abs_xy && abs(ABS_Z) && !c.ev.test(EV_KEY) && !c.ev.test(EV_REL) && !c.ev.test(EV_SW);
    let accelerometer = c.prop.test(INPUT_PROP_ACCELEROMETER) || three_axes_only;
    let mouse_buttons = key_in(BTN_MOUSE..BTN_TASK + 1);
    let wheel_axes = [REL_HWHEEL, REL_WHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES]
        .into_iter()
        .any(rel);
    // Wheel axes on a device that has no coordinates and no keys at all: nothing else could classify it.
    let wheel_only =
        wheel_axes && !rel_xy && !abs_position && !c.ev.test(EV_KEY) && !c.ev.test(EV_ABS);
    let pen_tool = [
        BTN_TOOL_PEN,
        BTN_TOOL_RUBBER,
        BTN_TOOL_BRUSH,
        BTN_TOOL_PENCIL,
        BTN_TOOL_AIRBRUSH,
        BTN_TOOL_MOUSE,
        BTN_TOOL_LENS,
    ]
    .into_iter()
    .any(key);
    let stylus_button = key(BTN_STYLUS) || key(BTN_STYLUS2);
    let finger = key(BTN_TOOL_FINGER);
    let touch = key(BTN_TOUCH);
    let pen = pen_tool || (stylus_button && touch);
    let numbered_buttons = key_in(BTN_0..BTN_9 + 1);
    let keyboard = is_keyboard(c);
    // Pads carry BTN_STYLUS as a marker for tablet drivers without ever reporting a tool or touch.
    let tablet_pad = abs_position
        && !pen_tool
        && !touch
        && !finger
        && !keyboard
        && (stylus_button || (numbered_buttons && !mouse_buttons));
    let joystick_buttons =
        key_in(BTN_JOYSTICK..BTN_DIGI) || key_in(BTN_TRIGGER_HAPPY..BTN_TRIGGER_HAPPY40 + 1);
    let joystick_axes = [
        ABS_RX,
        ABS_RY,
        ABS_RZ,
        ABS_THROTTLE,
        ABS_RUDDER,
        ABS_WHEEL,
        ABS_GAS,
        ABS_BRAKE,
        ABS_HAT0X,
        ABS_HAT0Y,
    ]
    .into_iter()
    .any(abs);

    if accelerometer {
        // Accelerometers report ABS_X/Y/Z but are not pointer devices.
        out.push("ID_INPUT_ACCELEROMETER");
    }
    if tablet_pad {
        out.push("ID_INPUT_TABLET");
        out.push("ID_INPUT_TABLET_PAD");
    } else if !accelerometer {
        if abs_position {
            if pen {
                out.push("ID_INPUT_TABLET");
            } else if finger && !direct {
                out.push("ID_INPUT_TOUCHPAD");
            } else if mouse_buttons && !direct {
                // Absolute pointers such as virtual machine tablets.
                out.push("ID_INPUT_MOUSE");
            } else if touch || direct {
                out.push("ID_INPUT_TOUCHSCREEN");
            } else if joystick_buttons || joystick_axes {
                out.push("ID_INPUT_JOYSTICK");
            }
        } else if joystick_buttons && c.ev.test(EV_ABS) {
            out.push("ID_INPUT_JOYSTICK");
        }
        let button_only_mouse = mouse_buttons && !rel_xy && !abs_position;
        if (rel_xy && (mouse_buttons || pointing_stick)) || button_only_mouse || wheel_only {
            if pointing_stick && rel_xy {
                out.push("ID_INPUT_POINTINGSTICK");
            }
            if !out.contains(&"ID_INPUT_MOUSE") {
                out.push("ID_INPUT_MOUSE");
            }
        }
    }

    if has_key && has_keys(c) {
        out.push("ID_INPUT_KEY");
        if keyboard {
            out.push("ID_INPUT_KEYBOARD");
        }
    }
    if c.ev.test(EV_SW) && !c.sw.is_empty() {
        out.push("ID_INPUT_SWITCH");
    }

    if out.is_empty() {
        return Vec::new();
    }
    let mut props = vec![("ID_INPUT", "1")];
    props.extend(out.into_iter().map(|n| (n, "1")));
    props
}

/// The classification of the input class device at `syspath`, or an empty
/// list when its capabilities cannot be read.
pub fn properties_for(syspath: &Path) -> Vec<(&'static str, &'static str)> {
    Capabilities::for_device(syspath)
        .map(|c| classify(&c))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(c: &Capabilities) -> Vec<&'static str> {
        classify(c).into_iter().map(|(n, _)| n).collect()
    }

    fn keyboard_keys() -> Vec<usize> {
        (KEY_ESC..=KEY_SPACE).collect()
    }

    #[test]
    fn input_class_bitmap_parse() {
        let b = Bitmap::parse("3 0 fffffffffffffffe\n");
        assert!(!b.test(0));
        assert!(b.test(1));
        assert!(b.test(63));
        assert!(!b.test(64));
        assert!(b.test(128));
        assert!(b.test(129));
        assert!(!b.test(130));
        assert!(Bitmap::parse("0").is_empty());
        assert!(Bitmap::parse("").is_empty());
        let wide = Bitmap::parse("1 0");
        assert!(wide.test(usize::BITS as usize));
    }

    #[test]
    fn input_class_bitmap_sysfs_roundtrip() {
        let b = Bitmap::from_bits(&[1, 63, 64, 0x14a]);
        assert_eq!(Bitmap::parse(&b.to_sysfs()), b);
        assert_eq!(Bitmap::default().to_sysfs(), "0");
    }

    #[test]
    fn input_class_keyboard() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY]),
            key: Bitmap::from_bits(&keyboard_keys()),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_KEY", "ID_INPUT_KEYBOARD"]
        );
    }

    #[test]
    fn input_class_power_button() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY]),
            key: Bitmap::from_bits(&[116]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_KEY"]);
    }

    #[test]
    fn input_class_mouse() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_RIGHT, BTN_MIDDLE]),
            rel: Bitmap::from_bits(&[REL_X, REL_Y]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_MOUSE"]);
    }

    #[test]
    fn input_class_pointing_stick() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_RIGHT, BTN_MIDDLE]),
            rel: Bitmap::from_bits(&[REL_X, REL_Y]),
            prop: Bitmap::from_bits(&[INPUT_PROP_POINTER, INPUT_PROP_POINTING_STICK]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_POINTINGSTICK", "ID_INPUT_MOUSE"]
        );
    }

    #[test]
    fn input_class_touchpad() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_TOOL_FINGER, BTN_TOUCH]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y]),
            prop: Bitmap::from_bits(&[INPUT_PROP_POINTER]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_TOUCHPAD"]);
    }

    #[test]
    fn input_class_touchscreen() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_TOUCH]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y]),
            prop: Bitmap::from_bits(&[INPUT_PROP_DIRECT]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_TOUCHSCREEN"]);
    }

    #[test]
    fn input_class_tablet_and_pad() {
        let pen = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, BTN_STYLUS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y]),
            ..Default::default()
        };
        assert_eq!(names(&pen), vec!["ID_INPUT", "ID_INPUT_TABLET"]);
        let pad = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_0, BTN_0 + 1, BTN_0 + 2]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_WHEEL]),
            ..Default::default()
        };
        assert_eq!(
            names(&pad),
            vec!["ID_INPUT", "ID_INPUT_TABLET", "ID_INPUT_TABLET_PAD"]
        );
    }

    #[test]
    fn input_class_gamepad() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_GAMEPAD, BTN_GAMEPAD + 1, BTN_GAMEPAD + 3]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_RX, ABS_RY, ABS_HAT0X, ABS_HAT0Y]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_JOYSTICK"]);
    }

    #[test]
    fn input_class_lid_switch() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_SW]),
            sw: Bitmap::from_bits(&[0]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_SWITCH"]);
    }

    #[test]
    fn input_class_accelerometer() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_ABS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, 2]),
            prop: Bitmap::from_bits(&[INPUT_PROP_ACCELEROMETER]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_ACCELEROMETER"]);
    }

    #[test]
    fn input_class_accelerometer_without_property() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_ABS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_Z]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_ACCELEROMETER"]);

        // buttons make it a pointer or a joystick again
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_ABS, EV_KEY]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, ABS_Z]),
            key: Bitmap::from_bits(&[BTN_JOYSTICK]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_JOYSTICK"]);
    }

    #[test]
    fn input_class_nothing() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[0x12]),
            ..Default::default()
        };
        assert!(classify(&c).is_empty());
    }
    #[test]
    fn input_class_button_only_mouse() {
        // Mouse buttons and a switch, no axes: the device is a pointer device and a switch.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_SW]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_RIGHT]),
            sw: Bitmap::from_bits(&[1]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_MOUSE", "ID_INPUT_SWITCH"]
        );
        // Wheel only (no X/Y), with a button: still a mouse.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&[BTN_LEFT]),
            rel: Bitmap::from_bits(&[8]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_MOUSE"]);
        // Relative axes that are not wheels, without buttons, are nothing.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_REL]),
            rel: Bitmap::from_bits(&[0x09]),
            ..Default::default()
        };
        assert!(classify(&c).is_empty());
    }

    #[test]
    fn input_class_wheel_only_is_a_mouse() {
        for rel in [
            vec![REL_WHEEL],
            vec![REL_HWHEEL],
            vec![REL_WHEEL, REL_WHEEL_HI_RES],
            vec![REL_HWHEEL, REL_HWHEEL_HI_RES],
        ] {
            let c = Capabilities {
                ev: Bitmap::from_bits(&[EV_REL]),
                rel: Bitmap::from_bits(&rel),
                ..Default::default()
            };
            assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_MOUSE"], "{rel:?}");
        }
        // A wheel next to a keyboard's keys stays a keyboard: the wheel does not make it a mouse.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&keyboard_keys()),
            rel: Bitmap::from_bits(&[REL_WHEEL]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_KEY", "ID_INPUT_KEYBOARD"]
        );
        // A wheel with a pointer position is classified by the position rules, not as wheel-only.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_REL, EV_ABS]),
            rel: Bitmap::from_bits(&[REL_WHEEL]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y]),
            ..Default::default()
        };
        assert!(!names(&c).contains(&"ID_INPUT_MOUSE"));
    }

    #[test]
    fn input_class_relative_without_mouse_buttons_is_not_a_mouse() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&[BTN_0]),
            rel: Bitmap::from_bits(&[REL_X, REL_Y]),
            ..Default::default()
        };
        assert!(classify(&c).is_empty());
    }

    #[test]
    fn input_class_keyboard_with_stray_axes_stays_a_keyboard() {
        // Keyboards of gaming vendors expose a numbered button and the multitouch axis range on a second interface.
        let mut keys = keyboard_keys();
        keys.push(BTN_0);
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&keys),
            abs: Bitmap::from_bits(&[0x28, 0x2f, ABS_MT_POSITION_X, ABS_MT_POSITION_Y]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_KEY", "ID_INPUT_KEYBOARD"]
        );
    }

    #[test]
    fn input_class_pad_marked_by_stylus_button() {
        // A pad with mouse buttons and the BTN_STYLUS marker but no numbered button.
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_RIGHT, BTN_STYLUS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec!["ID_INPUT", "ID_INPUT_TABLET", "ID_INPUT_TABLET_PAD"]
        );
        // The same marker together with touch and a pen tool is a pen.
        let pen = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_TOOL_PEN, BTN_TOUCH, BTN_STYLUS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y]),
            ..Default::default()
        };
        assert_eq!(names(&pen), vec!["ID_INPUT", "ID_INPUT_TABLET"]);
    }

    #[test]
    fn input_class_pad_with_accelerometer() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS]),
            key: Bitmap::from_bits(&[BTN_0, BTN_0 + 1, BTN_STYLUS]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y, 2]),
            prop: Bitmap::from_bits(&[INPUT_PROP_ACCELEROMETER]),
            ..Default::default()
        };
        assert_eq!(
            names(&c),
            vec![
                "ID_INPUT",
                "ID_INPUT_ACCELEROMETER",
                "ID_INPUT_TABLET",
                "ID_INPUT_TABLET_PAD"
            ]
        );
    }

    #[test]
    fn input_class_absolute_mouse() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_ABS, EV_REL]),
            key: Bitmap::from_bits(&[BTN_LEFT, BTN_RIGHT, BTN_MIDDLE]),
            abs: Bitmap::from_bits(&[ABS_X, ABS_Y]),
            rel: Bitmap::from_bits(&[8]),
            ..Default::default()
        };
        assert_eq!(names(&c), vec!["ID_INPUT", "ID_INPUT_MOUSE"]);
    }

    #[test]
    fn input_class_never_computes_trackball() {
        let c = Capabilities {
            ev: Bitmap::from_bits(&[EV_KEY, EV_REL]),
            key: Bitmap::from_bits(&[
                BTN_LEFT,
                BTN_RIGHT,
                BTN_MIDDLE,
                BTN_MIDDLE + 1,
                BTN_MIDDLE + 2,
            ]),
            rel: Bitmap::from_bits(&[REL_X, REL_Y]),
            ..Default::default()
        };
        assert!(!names(&c).contains(&"ID_INPUT_TRACKBALL"));
    }
}
