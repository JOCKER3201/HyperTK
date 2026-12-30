// HyperTK porting idiom, no upstream counterpart: a pure-Rust reader of libwacom's tablet database.
//
// libinput 1.31.3 (MIT) links the C library libwacom and asks it about the tablets, pads and styli it sees. This module
// answers from the same data files libwacom ships (`*.tablet`, `*.stylus`), so no C dependency is needed.
//
// Scope: everything libinput asks libwacom: the device database (reversible, integration flags, pairing, supported
// styli), the pad (button evdev codes, mode switch buttons, mode counts, LED groups) and the stylus database (name,
// buttons, axes, type, eraser, wheel). Used by `tablet_init`, `tablet_new_tool`, `pad_init`, `pad_init_leds` and
// `tp_requires_rotation`.
//
// Data directories, highest priority first (libwacom's order, read from `libwacom_database_new`):
// `$XDG_CONFIG_HOME/libwacom` (else `<home>/.config/libwacom`), `/etc/libwacom`, `/usr/share/libwacom`.
// A `.tablet` file replaces the file of the same name of a lower directory. `.stylus` files are all read, in that
// order of directories and by file name inside one, and a stylus defined twice keeps its last definition. As in
// libwacom a match that two files share, or no `.stylus` file at all, means there is no database.
//
// The files are read as `GKeyFile` reads them, as far as libwacom's files need it (see `parse_key_file`): groups of one
// name are one group, the last of a repeated key wins, list entries and the whitespace after a value are not
// trimmed, `\s \n \t \r \\ \;` are escapes, and a file that `GKeyFile` cannot read (a line that is nothing, a key
// before the first group, an empty key, a byte order mark) is no file. Probed against libwacom 2.20.1: the shipped
// data (every device, button, mode, LED group and stylus), the data directories (the order of `/etc/libwacom`
// among them from the order in which libwacom opens its directories), the override rules, button letters,
// `EvdevCodes`, mode counts, aliases, and the lookup by name and `uniq`. Not probed: `serial` devices, whose bus
// libwacom takes from the parent devices. Not copied: libwacom aborts the process on some malformed files (fewer
// `EvdevCodes` than buttons, a gap in the letters with `EvdevCodes`), and has no limit on the size of what it reads.
//
// Without data files there is no database and libinput behaves like libwacom-less upstream. The database is held
// for the life of the context once it has been found (upstream drops it with the last tablet and reads the files
// again for the next one); a lookup that found nothing is retried at the next tablet, touchpad or pad, as upstream
// does. `libinput_libwacom_set_data_dirs` replaces the directories for one context: for tests, and as an off switch.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::evdev::{
    EvdevDevice, evdev_device_get_id_bustype, evdev_device_get_id_product,
    evdev_device_get_id_vendor, evdev_device_get_name, evdev_libinput_context,
};
use crate::libinput_private::Libinput;
use hypertk_uevent::Device;

/// libwacom's installed data directory.
pub const LIBWACOM_SYSTEM_DATA_DIR: &str = "/usr/share/libwacom";
/// The directory where administrators override and extend libwacom's data.
pub const LIBWACOM_LOCAL_DATA_DIR: &str = "/etc/libwacom";

/// The stylus tool id upstream uses as the flag for an AES tablet (a Lenovo pen).
pub const AES_STYLUS_ID: u32 = 0x11;

/// The largest data file read; libwacom's own files are a few kilobytes.
const MAX_DATA_FILE_SIZE: u64 = 1024 * 1024;

/// `WacomBusType`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WacomBus {
    Usb,
    Serial,
    Bluetooth,
    I2c,
}

impl WacomBus {
    fn parse(s: &str) -> Option<WacomBus> {
        match s {
            "usb" => Some(WacomBus::Usb),
            "serial" => Some(WacomBus::Serial),
            "bluetooth" => Some(WacomBus::Bluetooth),
            "i2c" => Some(WacomBus::I2c),
            _ => None,
        }
    }

    /// The libwacom bus of an evdev `BUS_*` id, `None` for buses libwacom has no name for.
    pub fn from_evdev(bustype: u32) -> Option<WacomBus> {
        use hypertk_evdev::{BUS_BLUETOOTH, BUS_I2C, BUS_RS232, BUS_USB};
        match u16::try_from(bustype).ok()? {
            BUS_USB => Some(WacomBus::Usb),
            BUS_RS232 => Some(WacomBus::Serial),
            BUS_BLUETOOTH => Some(WacomBus::Bluetooth),
            BUS_I2C => Some(WacomBus::I2c),
            _ => None,
        }
    }
}

/// One `DeviceMatch` (or `PairedID`) entry: `bus|vendor|product[|name[|uniq]]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WacomMatch {
    pub bus: WacomBus,
    pub vendor_id: u32,
    pub product_id: u32,
    /// The kernel device name the entry is limited to, `None` for any.
    pub name: Option<String>,
    /// The `uniq` string the entry is limited to, `None` for any.
    pub uniq: Option<String>,
}

impl std::fmt::Display for WacomMatch {
    /// The value as a data file gives it: `bus|vendor|product[|name[|uniq]]`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bus = match self.bus {
            WacomBus::Usb => "usb",
            WacomBus::Serial => "serial",
            WacomBus::Bluetooth => "bluetooth",
            WacomBus::I2c => "i2c",
        };
        write!(f, "{bus}|{:04x}|{:04x}", self.vendor_id, self.product_id)?;
        if self.name.is_some() || self.uniq.is_some() {
            write!(f, "|{}", self.name.as_deref().unwrap_or(""))?;
        }
        if let Some(uniq) = &self.uniq {
            write!(f, "|{uniq}")?;
        }
        Ok(())
    }
}

/// A number in base 16, with or without `0x`. The whole of `s` is the number: libwacom does not trim list entries.
fn parse_hex(s: &str) -> Option<u32> {
    let digits = s.strip_prefix("0x").unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// `g_key_file_get_boolean`: `true` and `1` are true; everything else (`false`, `0`, anything unparsable) is false.
fn parse_bool(s: &str) -> bool {
    // GLib takes the whitespace after the number or the word
    matches!(s.trim_end(), "true" | "1")
}

impl WacomMatch {
    /// `libwacom_match_new` from a data file value; `None` for `generic` and malformed values. The value is taken as
    /// it is written: a space before the bus makes it no match. A name that is empty but followed by a `uniq` is no
    /// name, a closing `|` after the ids is an empty name, and a closing `||` an empty `uniq`: both are other
    /// matches than the bare one.
    fn parse(s: &str) -> Option<WacomMatch> {
        let mut fields = s.split('|');
        let bus = WacomBus::parse(fields.next()?)?;
        let vendor_id = parse_hex(fields.next()?)?;
        let product_id = parse_hex(fields.next()?)?;
        let name_field = fields.next();
        let uniq_field = fields.next();
        // `usb|v|p||` has an empty `uniq`, which is another match than the bare one, as a closing `|` after the ids is
        let uniq = uniq_field.map(str::to_owned);
        let name = match name_field {
            Some("") if uniq_field.is_some() => None,
            other => other.map(str::to_owned),
        };
        Some(WacomMatch {
            bus,
            vendor_id,
            product_id,
            name,
            uniq,
        })
    }
}

/// The part of `struct _WacomDevice` that libinput reads.
#[derive(Clone, Debug, Default)]
pub struct WacomDevice {
    pub name: String,
    matches: Vec<WacomMatch>,
    paired: Option<WacomMatch>,
    reversible: bool,
    integrated_system: bool,
    integrated_display: bool,
    styli: Vec<StylusRef>,
    /// The buttons by letter, A to Z. A letter that no key names is a button without flags and code.
    buttons: Vec<WacomButton>,
    /// `libwacom_get_num_buttons`: the number of different letters the file names.
    num_buttons: usize,
    ring_num_modes: i32,
    ring2_num_modes: i32,
    strips_num_modes: i32,
    dial_num_modes: i32,
    dial2_num_modes: i32,
    status_leds: Vec<WacomStatusLed>,
}

/// `WacomButtonFlags`: where a button is and which touch ring, strip or dial it switches the mode of.
pub const WACOM_BUTTON_POSITION_LEFT: u32 = 1 << 1;
pub const WACOM_BUTTON_POSITION_RIGHT: u32 = 1 << 2;
pub const WACOM_BUTTON_POSITION_TOP: u32 = 1 << 3;
pub const WACOM_BUTTON_POSITION_BOTTOM: u32 = 1 << 4;
pub const WACOM_BUTTON_RING_MODESWITCH: u32 = 1 << 5;
pub const WACOM_BUTTON_RING2_MODESWITCH: u32 = 1 << 6;
pub const WACOM_BUTTON_TOUCHSTRIP_MODESWITCH: u32 = 1 << 7;
pub const WACOM_BUTTON_TOUCHSTRIP2_MODESWITCH: u32 = 1 << 8;
pub const WACOM_BUTTON_OLED: u32 = 1 << 9;
pub const WACOM_BUTTON_DIAL_MODESWITCH: u32 = 1 << 10;
pub const WACOM_BUTTON_DIAL2_MODESWITCH: u32 = 1 << 11;
/// `WACOM_BUTTON_MODESWITCH`
pub const WACOM_BUTTON_MODESWITCH: u32 = WACOM_BUTTON_RING_MODESWITCH
    | WACOM_BUTTON_RING2_MODESWITCH
    | WACOM_BUTTON_TOUCHSTRIP_MODESWITCH
    | WACOM_BUTTON_TOUCHSTRIP2_MODESWITCH
    | WACOM_BUTTON_DIAL_MODESWITCH
    | WACOM_BUTTON_DIAL2_MODESWITCH;
/// `WACOM_BUTTON_DIRECTION`
pub const WACOM_BUTTON_DIRECTION: u32 = WACOM_BUTTON_POSITION_LEFT
    | WACOM_BUTTON_POSITION_RIGHT
    | WACOM_BUTTON_POSITION_TOP
    | WACOM_BUTTON_POSITION_BOTTOM;

/// `WacomModeSwitch`: the target mode of a mode switch button that is not a mode number.
pub const WACOM_MODE_SWITCH_NEXT: i32 = -1;

/// `WacomStatusLEDs`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WacomStatusLed {
    Ring,
    Ring2,
    Touchstrip,
    Touchstrip2,
    Dial,
    Dial2,
}

impl WacomStatusLed {
    fn parse(s: &str) -> Option<WacomStatusLed> {
        match s {
            "Ring" => Some(WacomStatusLed::Ring),
            "Ring2" => Some(WacomStatusLed::Ring2),
            "Strip" | "Touchstrip" => Some(WacomStatusLed::Touchstrip),
            "Strip2" | "Touchstrip2" => Some(WacomStatusLed::Touchstrip2),
            "Dial" => Some(WacomStatusLed::Dial),
            "Dial2" => Some(WacomStatusLed::Dial2),
            _ => None,
        }
    }

    /// The mode switch flag of the buttons this LED group belongs to.
    fn modeswitch_flag(self) -> u32 {
        match self {
            WacomStatusLed::Ring => WACOM_BUTTON_RING_MODESWITCH,
            WacomStatusLed::Ring2 => WACOM_BUTTON_RING2_MODESWITCH,
            WacomStatusLed::Touchstrip => WACOM_BUTTON_TOUCHSTRIP_MODESWITCH,
            WacomStatusLed::Touchstrip2 => WACOM_BUTTON_TOUCHSTRIP2_MODESWITCH,
            WacomStatusLed::Dial => WACOM_BUTTON_DIAL_MODESWITCH,
            WacomStatusLed::Dial2 => WACOM_BUTTON_DIAL2_MODESWITCH,
        }
    }
}

/// One pad button of a `WacomDevice`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WacomButton {
    flags: u32,
    evdev_code: u32,
    mode: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StylusRef {
    Group(String),
    Id(u32),
}

impl WacomDevice {
    /// `libwacom_is_reversible`
    pub fn is_reversible(&self) -> bool {
        self.reversible
    }

    /// `libwacom_get_integration_flags() & (WACOM_DEVICE_INTEGRATED_SYSTEM | WACOM_DEVICE_INTEGRATED_DISPLAY)`
    pub fn is_integrated_in_system_or_display(&self) -> bool {
        self.integrated_system || self.integrated_display
    }

    /// `libwacom_get_num_buttons`
    pub fn num_buttons(&self) -> usize {
        self.num_buttons
    }

    /// `libwacom_get_button_flag` of the button with this index (`'A'` is 0); 0 for a button the tablet does not have.
    pub fn button_flags(&self, index: usize) -> u32 {
        self.buttons.get(index).map_or(0, |b| b.flags)
    }

    /// `libwacom_get_button_evdev_code`; 0 if unknown.
    pub fn button_evdev_code(&self, index: usize) -> u32 {
        self.buttons.get(index).map_or(0, |b| b.evdev_code)
    }

    /// `libwacom_get_button_modeswitch_mode`: the mode the button switches to, `WACOM_MODE_SWITCH_NEXT` (-1) for a
    /// button that steps through the modes and for every button that is not a mode switch.
    pub fn button_modeswitch_mode(&self, index: usize) -> i32 {
        self.buttons
            .get(index)
            .map_or(WACOM_MODE_SWITCH_NEXT, |b| b.mode)
    }

    /// `libwacom_get_button_led_group`: the position of the button's ring, strip or dial in the `StatusLEDs` list, -1
    /// if the tablet has no LED for it or the button is not a mode switch.
    pub fn button_led_group(&self, index: usize) -> i32 {
        let flags = self.button_flags(index);
        self.status_leds
            .iter()
            .position(|led| flags & led.modeswitch_flag() != 0)
            .map_or(-1, |p| p as i32)
    }

    /// `libwacom_get_ring_num_modes`
    pub fn ring_num_modes(&self) -> i32 {
        self.ring_num_modes
    }

    /// `libwacom_get_ring2_num_modes`
    pub fn ring2_num_modes(&self) -> i32 {
        self.ring2_num_modes
    }

    /// `libwacom_get_strips_num_modes`
    pub fn strips_num_modes(&self) -> i32 {
        self.strips_num_modes
    }

    /// `libwacom_get_dial_num_modes`
    pub fn dial_num_modes(&self) -> i32 {
        self.dial_num_modes
    }

    /// `libwacom_get_dial2_num_modes`
    pub fn dial2_num_modes(&self) -> i32 {
        self.dial2_num_modes
    }

    /// `libwacom_get_paired_device`: the entry's `PairedID` (libwacom reads that key only, and one value of it).
    pub fn paired_match(&self) -> Option<&WacomMatch> {
        self.paired.as_ref()
    }
}

/// `WacomDeviceDatabase`
#[derive(Debug, Default)]
pub struct WacomDatabase {
    /// In priority order: an entry of a higher-priority directory comes first.
    devices: Vec<Rc<WacomDevice>>,
    /// Stylus tool ids by group name (`Group=` of a `.stylus` section).
    groups: HashMap<String, HashSet<u32>>,
    /// The styli, aliases resolved, in the order of the data files (highest priority first).
    styli: Vec<Rc<WacomStylus>>,
}

/// The result of loading a database.
#[derive(Debug, Default)]
pub struct WacomLoad {
    /// `None` if there is no database: no tablet or no stylus description was found, or the data is inconsistent
    /// (`errors` says how). That is what libwacom does, and libinput then runs as without libwacom.
    pub db: Option<WacomDatabase>,
    /// One line for every file that was skipped and every entry that was ignored or replaced.
    pub warnings: Vec<String>,
    /// What made the database fail, if it did.
    pub errors: Vec<String>,
}

/// `WacomStylusType`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WacomStylusType {
    #[default]
    Unknown,
    General,
    Inking,
    Airbrush,
    Classic,
    Marker,
    Stroke,
    Puck,
    ThreeD,
    Mobile,
}

impl WacomStylusType {
    fn parse(s: &str) -> Option<WacomStylusType> {
        match s {
            "General" => Some(WacomStylusType::General),
            "Inking" => Some(WacomStylusType::Inking),
            "Airbrush" => Some(WacomStylusType::Airbrush),
            "Classic" => Some(WacomStylusType::Classic),
            "Marker" => Some(WacomStylusType::Marker),
            "Stroke" => Some(WacomStylusType::Stroke),
            "Puck" => Some(WacomStylusType::Puck),
            "3D" => Some(WacomStylusType::ThreeD),
            "Mobile" => Some(WacomStylusType::Mobile),
            _ => None,
        }
    }
}

/// `WacomEraserType`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WacomEraserType {
    Unknown,
    /// No eraser is present on the stylus.
    None,
    /// The eraser is a separate tool on the opposite end of the stylus.
    Invert,
    /// The eraser is a button alongside any other stylus buttons.
    Button,
}

impl WacomEraserType {
    fn parse(s: &str) -> Option<WacomEraserType> {
        match s {
            "None" => Some(WacomEraserType::None),
            "Invert" => Some(WacomEraserType::Invert),
            "Button" => Some(WacomEraserType::Button),
            _ => None,
        }
    }
}

/// `WacomAxisTypeFlags`
pub const WACOM_AXIS_TYPE_TILT: u32 = 1 << 1;
pub const WACOM_AXIS_TYPE_ROTATION_Z: u32 = 1 << 2;
pub const WACOM_AXIS_TYPE_DISTANCE: u32 = 1 << 3;
pub const WACOM_AXIS_TYPE_PRESSURE: u32 = 1 << 4;
pub const WACOM_AXIS_TYPE_SLIDER: u32 = 1 << 5;

/// The vendor id that `libwacom_stylus_get_for_id` assumes.
const WACOM_VENDOR_ID: u32 = 0x56a;

/// The stylus data of a `.stylus` section as the file gives it; what it does not give an alias takes from the
/// stylus it aliases.
#[derive(Clone, Debug, Default)]
struct StylusSection {
    vendor: u32,
    id: u32,
    name: Option<Rc<str>>,
    group: Option<Rc<str>>,
    num_buttons: Option<i32>,
    axes: Option<u32>,
    type_: Option<WacomStylusType>,
    eraser_type: Option<WacomEraserType>,
    has_wheel: Option<bool>,
    has_lens: Option<bool>,
    is_generic: Option<bool>,
    paired: Option<Rc<[(u32, u32)]>>,
    /// `AliasOf`: the vendor (that of the section when the value has none) and the id.
    alias_of: Option<(u32, u32)>,
}

/// A stylus of the database (`WacomStylus`), aliases resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WacomStylus {
    pub vendor_id: u32,
    pub id: u32,
    // An alias shares what it has from the stylus it aliases.
    name: Rc<str>,
    group: Option<Rc<str>>,
    num_buttons: i32,
    axes: u32,
    type_: WacomStylusType,
    eraser_type: WacomEraserType,
    has_wheel: bool,
    has_lens: bool,
    is_generic: bool,
    paired: Rc<[(u32, u32)]>,
    has_eraser: bool,
}

impl WacomStylus {
    /// `libwacom_stylus_get_name`
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `libwacom_stylus_get_num_buttons`
    pub fn num_buttons(&self) -> i32 {
        self.num_buttons
    }

    /// `libwacom_stylus_get_axes`: `WACOM_AXIS_TYPE_*` flags.
    pub fn axes(&self) -> u32 {
        self.axes
    }

    /// `libwacom_stylus_get_type`
    pub fn type_(&self) -> WacomStylusType {
        self.type_
    }

    /// `libwacom_stylus_get_eraser_type`
    pub fn eraser_type(&self) -> WacomEraserType {
        self.eraser_type
    }

    /// `libwacom_stylus_has_wheel`
    pub fn has_wheel(&self) -> bool {
        self.has_wheel
    }

    /// `libwacom_stylus_has_lens`
    pub fn has_lens(&self) -> bool {
        self.has_lens
    }

    /// `libwacom_stylus_is_generic`
    pub fn is_generic(&self) -> bool {
        self.is_generic
    }

    /// `libwacom_stylus_has_eraser`: whether the stylus is paired with a separate eraser tool.
    pub fn has_eraser(&self) -> bool {
        self.has_eraser
    }

    /// `libwacom_stylus_is_eraser`: whether the stylus can act as an eraser.
    pub fn is_eraser(&self) -> bool {
        matches!(
            self.eraser_type,
            WacomEraserType::Invert | WacomEraserType::Button
        )
    }
}

/// `[0x56a:0x11]`: vendor id and tool id; a header without the vendor is the tool id of Wacom (0x56a), the format
/// of older files.
fn parse_stylus_header(name: &str) -> Option<(u32, u32)> {
    match name.split_once(':') {
        Some((vendor, id)) => Some((parse_hex(vendor)?, parse_hex(id)?)),
        None => Some((WACOM_VENDOR_ID, parse_hex(name)?)),
    }
}

/// `0x56a:0xd1a` or `0xd1a` (then of `default_vendor`).
fn parse_stylus_ref(value: &str, default_vendor: u32) -> Option<(u32, u32)> {
    match value.split_once(':') {
        Some((vendor, id)) => Some((parse_hex(vendor)?, parse_hex(id)?)),
        None => Some((default_vendor, parse_hex(value)?)),
    }
}

fn parse_axes(value: &str) -> u32 {
    split_list(value).iter().fold(0, |flags, axis| {
        flags
            | match axis.as_str() {
                "Tilt" => WACOM_AXIS_TYPE_TILT,
                "RotationZ" => WACOM_AXIS_TYPE_ROTATION_Z,
                "Distance" => WACOM_AXIS_TYPE_DISTANCE,
                "Pressure" => WACOM_AXIS_TYPE_PRESSURE,
                "Slider" => WACOM_AXIS_TYPE_SLIDER,
                _ => 0,
            }
    })
}

/// The most buttons a stylus is taken to have; the data files have at most 5.
pub(crate) const MAX_STYLUS_BUTTONS: i32 = 32;

/// A group of a key file: a name and its keys.
struct KeyGroup {
    name: String,
    keys: HashMap<String, String>,
}

/// A key file as `GKeyFile` reads it, which is what libwacom reads its data with, as far as libwacom's files need it.
/// Groups of the same name are one group, a key that is given twice keeps its last value, the whitespace before a
/// key and around its name and before a value goes (the whitespace after a value is part of it). A comment is a
/// line that starts with `#` and an empty line is empty. A file `GKeyFile` cannot read is no file: a line that is
/// neither of those nor a group (`[name]`) nor `key=value`, a key before the first group, an empty key. A byte
/// order mark is no whitespace, so a file that starts with one is such a file. Escapes are the job of `unescape`
/// and `split_list`.
fn parse_key_file(text: &str) -> Result<Vec<KeyGroup>, String> {
    let mut groups: Vec<KeyGroup> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut current: Option<usize> = None;

    for (number, line) in text.lines().enumerate() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what}", number + 1);

        if line.starts_with('[') {
            let end = line
                .rfind(']')
                .ok_or_else(|| bad("a group without a closing bracket"))?;
            let name = &line[1..end];
            if name.contains('[') {
                return Err(bad("a group name with a bracket"));
            }
            current = Some(*by_name.entry(name.to_owned()).or_insert_with(|| {
                groups.push(KeyGroup {
                    name: name.to_owned(),
                    keys: HashMap::new(),
                });
                groups.len() - 1
            }));
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            return Err(bad("neither a group, a comment nor key=value"));
        };
        let key = key.trim_end();
        if key.is_empty() {
            return Err(bad("an empty key"));
        }
        let Some(index) = current else {
            return Err(bad("a key before the first group"));
        };
        groups[index]
            .keys
            .insert(key.to_owned(), value.trim_start().to_owned());
    }
    Ok(groups)
}

/// `GKeyFile`'s unescaping of a string value: `\s` is a space, `\n`, `\t`, `\r` and `\\` are what they say. An
/// escape that is none of those is kept as it is.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(';') => out.push(';'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// `g_key_file_get_string_list`: the entries of a `;` separated value, as they are written (the whitespace of an
/// entry is part of it, `\;` is a `;` inside an entry), without the empty one after a closing `;`.
fn split_list(value: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ';' => entries.push(unescape(&std::mem::take(&mut current))),
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        entries.push(unescape(&current));
    }
    entries
}

/// The stylus sections of a `.stylus` file, one for each group: groups that name the same stylus in other words
/// (`[0x56a:0x802]` and `[0x802]`) are separate groups for `GKeyFile`, and the later replaces the earlier.
fn parse_stylus_file(
    text: &str,
    source: &str,
    out: &mut Vec<StylusSection>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    for group in parse_key_file(text)? {
        let Some((vendor, id)) = parse_stylus_header(&group.name) else {
            continue;
        };
        let mut section = StylusSection {
            vendor,
            id,
            ..StylusSection::default()
        };

        for (key, value) in &group.keys {
            let raw = value.as_str();
            match key.as_str() {
                "Name" => section.name = Some(unescape(raw).into()),
                "Group" => section.group = Some(unescape(raw).into()),
                "Buttons" => {
                    // libwacom: 2 buttons, with a warning, for a value that is no number
                    let n = raw.trim_end().parse::<i32>().unwrap_or_else(|_| {
                        warnings.push(format!(
                            "{source}: stylus {id:#x}: no number of buttons defined, falling back to 2"
                        ));
                        2
                    });
                    if n > MAX_STYLUS_BUTTONS {
                        warnings.push(format!(
                            "{source}: stylus {id:#x} has {n} buttons, taking {MAX_STYLUS_BUTTONS}"
                        ));
                    }
                    section.num_buttons = Some(n.min(MAX_STYLUS_BUTTONS));
                }
                "Axes" => section.axes = Some(parse_axes(raw)),
                "Type" => section.type_ = WacomStylusType::parse(&unescape(raw)),
                "EraserType" => section.eraser_type = WacomEraserType::parse(&unescape(raw)),
                "HasWheel" => section.has_wheel = Some(parse_bool(raw)),
                "HasLens" => section.has_lens = Some(parse_bool(raw)),
                "IsGenericStylus" => section.is_generic = Some(parse_bool(raw)),
                "PairedStylusIds" => {
                    section.paired = Some(
                        split_list(raw)
                            .iter()
                            .filter_map(|v| parse_stylus_ref(v, vendor))
                            .collect::<Vec<_>>()
                            .into(),
                    );
                }
                "AliasOf" => section.alias_of = parse_stylus_ref(&unescape(raw), vendor),
                _ => {}
            }
        }
        out.push(section);
    }
    Ok(())
}

/// The button letters of a `Left=A;B;C`-style value, and the number of entries that it has (the ones that are no
/// letters count for the number).
fn parse_button_letters(value: &str) -> (Vec<usize>, usize) {
    let entries = split_list(value);
    let letters = entries
        .iter()
        .filter_map(|l| match l.as_bytes() {
            [c @ b'A'..=b'Z'] => Some(usize::from(*c - b'A')),
            _ => None,
        })
        .collect();
    (letters, entries.len())
}

/// The code of the button at this index when a tablet file gives none. The pads of the Graphire and Bamboo classes
/// have the buttons of a mouse; every other pad follows the kernel's numbering: `BTN_0` to `BTN_9`, then `BTN_A` to
/// `BTN_Z`, then `BTN_BASE` and `BTN_BASE2`; 0 beyond the table, and beyond the fourth button of a mouse-like pad.
fn default_evdev_code(mouse_like: bool, index: usize) -> u32 {
    use hypertk_evdev::{BTN_0, BTN_A, BTN_BACK, BTN_BASE, BTN_FORWARD, BTN_LEFT, BTN_RIGHT};
    if mouse_like {
        return [BTN_LEFT, BTN_RIGHT, BTN_FORWARD, BTN_BACK]
            .get(index)
            .map_or(0, |code| u32::from(*code));
    }
    match index {
        0..=9 => u32::from(BTN_0) + index as u32,
        10..=15 => u32::from(BTN_A) + (index as u32 - 10),
        16..=17 => u32::from(BTN_BASE) + (index as u32 - 16),
        _ => 0,
    }
}

/// `strtol(entry, &end, 16)` with `*end == 0`: leading whitespace, a sign, an optional `0x` or `0X`, at least one
/// digit, and nothing after the digits. A negative number is returned as the number it is (and so never a `BTN_`
/// code); `None` for an entry that is no number.
fn strtol16(entry: &str) -> Option<u32> {
    let rest = entry.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let (negative, rest) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    // `0x` is a prefix only when a digit follows, otherwise the number is the `0` and `x` is left over
    let digits = match rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        Some(d) if d.bytes().next().is_some_and(|b| b.is_ascii_hexdigit()) => d,
        _ => rest,
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u64::from_str_radix(digits, 16).ok()?;
    // a value that does not fit is no `BTN_` code in either sign
    let value = i64::try_from(value).ok()?;
    let value = if negative { -value } else { value };
    // as the `int` the code is kept in; a negative one is out of the range of the codes
    u32::try_from(value).ok().or(Some(u32::MAX))
}

/// What a tablet file says about its pad before it is turned into `WacomButton`s.
#[derive(Default)]
struct PadSpec {
    /// `Class=Graphire` or `Class=Bamboo`.
    mouse_like: bool,
    /// `Left`, `Right`, `Top`, `Bottom`: the letters and the position flag.
    positions: Vec<(usize, u32)>,
    /// `Ring`, `Ring2`, `Strip`, `Strip2`, `Dial`, `Dial2`, `OLEDs`: the letters, the number of entries of the list
    /// and the flag; a list of several entries switches to the mode given by the position of a button in it.
    switches: Vec<(Vec<usize>, usize, u32)>,
    evdev_codes: Vec<String>,
}

impl PadSpec {
    /// `libwacom_get_num_buttons`: the number of different letters that any of the keys names.
    fn button_count(&self) -> usize {
        let mut letters = [false; 26];
        for (letter, _) in &self.positions {
            letters[*letter] = true;
        }
        for (list, _, _) in &self.switches {
            for letter in list {
                letters[*letter] = true;
            }
        }
        letters.iter().filter(|l| **l).count()
    }

    /// The number of different buttons that carry this flag.
    fn switch_count(&self, flag: u32) -> i32 {
        let mut letters = [false; 26];
        for (list, _, f) in &self.switches {
            if *f == flag {
                for letter in list {
                    letters[*letter] = true;
                }
            }
        }
        letters.iter().filter(|l| **l).count() as i32
    }

    /// The codes `EvdevCodes` lists, `None` where the file has none or one of its entries is no usable code:
    /// libwacom then ignores all of them. An entry that starts with `BTN` is the name of an evdev code, any other
    /// is read as `strtol(entry, &end, 16)` reads it and must be read to its end; the code must be one of the `BTN_`
    /// codes `0x100` to `0x13f`.
    fn listed_codes(&self) -> Option<Vec<u32>> {
        if self.evdev_codes.is_empty() {
            return None;
        }
        self.evdev_codes
            .iter()
            .map(|entry| {
                let code = if entry.starts_with("BTN") {
                    hypertk_evdev::event_code_from_name(hypertk_evdev::EV_KEY, entry)
                        .map(u32::from)?
                } else {
                    strtol16(entry)?
                };
                (code & !0x3f == 0x100).then_some(code)
            })
            .collect()
    }

    /// The 26 buttons A to Z. A letter that no key names has no flags and no code.
    fn into_buttons(self) -> Vec<WacomButton> {
        let listed = self.listed_codes();
        let mut buttons = vec![
            WacomButton {
                flags: 0,
                evdev_code: 0,
                mode: WACOM_MODE_SWITCH_NEXT,
            };
            26
        ];
        let mut named = [false; 26];

        for (letter, flag) in self.positions {
            buttons[letter].flags |= flag;
            named[letter] = true;
        }
        for (letters, entries, flag) in self.switches {
            for (n, letter) in letters.iter().enumerate() {
                let button = &mut buttons[*letter];
                button.flags |= flag;
                named[*letter] = true;
                // several entries: each button goes to the mode of its place, even if an entry is no letter
                if flag & WACOM_BUTTON_MODESWITCH != 0 && entries > 1 {
                    button.mode = n as i32;
                }
            }
        }
        for (i, button) in buttons.iter_mut().enumerate() {
            if !named[i] {
                continue;
            }
            // The codes the file lists come first; a button it does not list gets the default of its index.
            button.evdev_code = match listed.as_ref().and_then(|codes| codes.get(i)) {
                Some(code) => *code,
                None => default_evdev_code(self.mouse_like, i),
            };
        }
        buttons
    }
}

/// What a tablet file is: a device, one that only gives the fallback match (`DeviceMatch=generic`, which libwacom
/// keeps out of the database), one that gives no usable match or one that is no key file.
enum TabletFile {
    Device(Box<WacomDevice>),
    Generic,
    NoMatch,
    /// A file that `GKeyFile` cannot read; the reason.
    Invalid(String),
}

#[cfg(test)]
fn parse_tablet_file(text: &str) -> Option<WacomDevice> {
    match parse_tablet(text) {
        TabletFile::Device(dev) => Some(*dev),
        _ => None,
    }
}

fn parse_tablet(text: &str) -> TabletFile {
    let groups = match parse_key_file(text) {
        Ok(groups) => groups,
        Err(reason) => return TabletFile::Invalid(reason),
    };
    let value_of = |group: &str, key: &str| {
        groups
            .iter()
            .find(|g| g.name == group)
            .and_then(|g| g.keys.get(key))
            .map(String::as_str)
    };
    let list_of = |group: &str, key: &str| split_list(value_of(group, key).unwrap_or(""));

    let mut dev = WacomDevice::default();
    let mut pad = PadSpec::default();

    if let Some(name) = value_of("Device", "Name") {
        dev.name = unescape(name);
    }
    pad.mouse_like = matches!(
        value_of("Device", "Class").map(unescape).as_deref(),
        Some("Graphire" | "Bamboo")
    );

    let mut generic = false;
    let mut unique: HashSet<WacomMatch> = HashSet::new();
    for entry in list_of("Device", "DeviceMatch") {
        generic |= entry == "generic";
        // The same match twice in one file is no conflict.
        if let Some(m) = WacomMatch::parse(&entry) {
            if unique.insert(m.clone()) {
                dev.matches.push(m);
            }
        }
    }
    // the value of `PairedID` is a single match
    dev.paired = list_of("Device", "PairedID")
        .first()
        .and_then(|v| WacomMatch::parse(v));
    for flag in list_of("Device", "IntegratedIn") {
        match flag.as_str() {
            "System" => dev.integrated_system = true,
            "Display" => dev.integrated_display = true,
            _ => {}
        }
    }
    for entry in list_of("Device", "Styli") {
        if let Some(group) = entry.strip_prefix('@') {
            dev.styli.push(StylusRef::Group(group.to_owned()));
        } else if let Some(id) = parse_hex(&entry) {
            dev.styli.push(StylusRef::Id(id));
        }
    }

    dev.reversible = value_of("Features", "Reversible").is_some_and(parse_bool);
    dev.status_leds = list_of("Features", "StatusLEDs")
        .iter()
        .filter_map(|l| WacomStatusLed::parse(l))
        .collect();

    // The mode counts are read from `[Buttons]` only (libwacom ignores them in `[Features]`).
    let count_of = |key: &str| -> i32 {
        value_of("Buttons", key)
            .and_then(|v| v.trim_end().parse().ok())
            .unwrap_or(0)
    };
    let counts = [
        count_of("RingNumModes"),
        count_of("Ring2NumModes"),
        count_of("StripsNumModes"),
        count_of("DialNumModes"),
        count_of("Dial2NumModes"),
    ];

    for (key, flag) in [
        ("Left", WACOM_BUTTON_POSITION_LEFT),
        ("Right", WACOM_BUTTON_POSITION_RIGHT),
        ("Top", WACOM_BUTTON_POSITION_TOP),
        ("Bottom", WACOM_BUTTON_POSITION_BOTTOM),
    ] {
        let (letters, _) = parse_button_letters(value_of("Buttons", key).unwrap_or(""));
        pad.positions.extend(letters.into_iter().map(|l| (l, flag)));
    }
    for (key, flag) in [
        ("Ring", WACOM_BUTTON_RING_MODESWITCH),
        ("Ring2", WACOM_BUTTON_RING2_MODESWITCH),
        ("Strip", WACOM_BUTTON_TOUCHSTRIP_MODESWITCH),
        ("Strip2", WACOM_BUTTON_TOUCHSTRIP2_MODESWITCH),
        ("Dial", WACOM_BUTTON_DIAL_MODESWITCH),
        ("Dial2", WACOM_BUTTON_DIAL2_MODESWITCH),
        ("OLEDs", WACOM_BUTTON_OLED),
    ] {
        let (letters, entries) = parse_button_letters(value_of("Buttons", key).unwrap_or(""));
        pad.switches.push((letters, entries, flag));
    }
    pad.evdev_codes = list_of("Buttons", "EvdevCodes");

    if dev.matches.is_empty() {
        return if generic {
            TabletFile::Generic
        } else {
            TabletFile::NoMatch
        };
    }

    // `libwacom_parse_num_modes`: a count of more than 0 is the count, otherwise the different buttons that switch
    // the modes of that ring, strip or dial are counted from the value the file gives (so a negative one takes away
    // from them).
    let modes = |index: usize, flag: u32| {
        if counts[index] > 0 {
            counts[index]
        } else {
            counts[index] + pad.switch_count(flag)
        }
    };
    dev.ring_num_modes = modes(0, WACOM_BUTTON_RING_MODESWITCH);
    dev.ring2_num_modes = modes(1, WACOM_BUTTON_RING2_MODESWITCH);
    dev.strips_num_modes = modes(2, WACOM_BUTTON_TOUCHSTRIP_MODESWITCH);
    dev.dial_num_modes = modes(3, WACOM_BUTTON_DIAL_MODESWITCH);
    dev.dial2_num_modes = modes(4, WACOM_BUTTON_DIAL2_MODESWITCH);
    dev.num_buttons = pad.button_count();
    dev.buttons = pad.into_buttons();
    TabletFile::Device(Box::new(dev))
}

/// The text of a data file, or the reason it is not read: only regular files up to `MAX_DATA_FILE_SIZE` bytes of
/// UTF-8, so a FIFO, a device or an oversized file named `*.tablet` cannot stall or exhaust the input stack. A
/// byte order mark is kept: `GKeyFile` does not accept one, so such a file is not a key file.
fn read_data_file(path: &Path) -> Result<String, String> {
    // O_NONBLOCK: opening a FIFO must not wait for a writer.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    if meta.len() > MAX_DATA_FILE_SIZE {
        return Err("file is too large".to_owned());
    }

    let mut bytes = Vec::new();
    file.take(MAX_DATA_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_DATA_FILE_SIZE {
        return Err("file is too large".to_owned());
    }
    String::from_utf8(bytes).map_err(|_| "not valid UTF-8".to_owned())
}

/// The files of `dir` with this extension, in name order.
fn data_files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .collect();
    files.sort();
    files
}

/// The home directory of the user: `$HOME` whenever it is set (empty or not), else the entry of the user in the
/// password file (`g_get_home_dir`). PORT: GLib asks the system's user database, this reads `/etc/passwd`.
fn home_dir() -> Option<String> {
    if let Some(home) = std::env::var_os("HOME") {
        return Some(home.to_string_lossy().into_owned());
    }

    let uid = rustix::process::getuid().as_raw();
    let passwd = fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        // name:password:uid:gid:gecos:home:shell
        let mut fields = line.split(':');
        let (_, _, entry_uid, _, _, home) = (
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
            fields.next()?,
        );
        (entry_uid.parse::<u32>().ok()? == uid && !home.is_empty()).then(|| home.to_owned())
    })
}

/// The directories libwacom reads, highest priority first. `$XDG_CONFIG_HOME` counts when it is set, even when it
/// is empty; so does `$HOME` (libwacom does the same).
pub fn libwacom_data_dirs() -> Vec<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home = if xdg.is_some() { None } else { home_dir() };
    data_dirs_of(xdg, home)
}

/// `libwacom_data_dirs` for these values of `$XDG_CONFIG_HOME` and the home directory.
fn data_dirs_of(xdg_config_home: Option<OsString>, home: Option<String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Some(mut dir) = xdg_config_home {
        dir.push("/libwacom");
        dirs.push(PathBuf::from(dir));
    } else if let Some(home) = home {
        // an empty home gives `/.config/libwacom`, as it does in libwacom
        dirs.push(PathBuf::from(format!("{home}/.config/libwacom")));
    }
    dirs.push(PathBuf::from(LIBWACOM_LOCAL_DATA_DIR));
    dirs.push(PathBuf::from(LIBWACOM_SYSTEM_DATA_DIR));
    dirs
}

impl WacomDatabase {
    /// `libwacom_database_new`: the data of `libwacom_data_dirs()`.
    pub fn load_system() -> WacomLoad {
        WacomDatabase::load_dir_list(&libwacom_data_dirs())
    }

    /// `load_dirs` for a list of owned paths.
    pub fn load_dir_list(dirs: &[PathBuf]) -> WacomLoad {
        let dirs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        WacomDatabase::load_dirs(&dirs)
    }

    /// `libwacom_database_new_for_path`, for several directories, highest priority first.
    ///
    /// A `.tablet` file replaces the file of the same name in a directory of lower priority, also when it cannot be
    /// read or has no usable match (libwacom does the same, probed). All `.stylus` files are
    /// read, directory after directory and by name inside one, and a stylus that is defined twice keeps its last
    /// definition. A file that cannot be read is skipped and reported in `warnings`. There is no database (`None`)
    /// when there is no tablet or no stylus file, and when two different files give the same match (`errors`): the
    /// same match twice in one file is fine.
    pub fn load_dirs(dirs: &[&Path]) -> WacomLoad {
        let mut load = WacomLoad::default();
        let mut db = WacomDatabase::default();
        let mut stylus_sections = Vec::new();
        let mut tablet_names: HashSet<OsString> = HashSet::new();
        let mut matches_seen: HashMap<WacomMatch, PathBuf> = HashMap::new();
        let mut stylus_files = 0;
        let mut tablet_files = 0;

        for dir in dirs {
            for file in data_files(dir, "stylus") {
                let text = match read_data_file(&file) {
                    Ok(text) => text,
                    Err(reason) => {
                        load.warnings
                            .push(format!("{}: skipped, {reason}", file.display()));
                        continue;
                    }
                };
                let source = file.display().to_string();
                if let Err(reason) =
                    parse_stylus_file(&text, &source, &mut stylus_sections, &mut load.warnings)
                {
                    // libwacom: `Failed to load stylus keyfile`
                    load.warnings.push(format!("{source}: skipped, {reason}"));
                    continue;
                }
                stylus_files += 1;
            }

            for file in data_files(dir, "tablet") {
                let Some(file_name) = file.file_name() else {
                    continue;
                };
                if !tablet_names.insert(file_name.to_owned()) {
                    continue;
                }
                let text = match read_data_file(&file) {
                    Ok(text) => text,
                    Err(reason) => {
                        load.warnings
                            .push(format!("{}: skipped, {reason}", file.display()));
                        continue;
                    }
                };
                let dev = match parse_tablet(&text) {
                    TabletFile::Device(dev) => dev,
                    // libwacom counts the fallback device but keeps it out of the database
                    TabletFile::Generic => {
                        tablet_files += 1;
                        continue;
                    }
                    TabletFile::NoMatch => {
                        load.warnings.push(format!(
                            "{}: skipped, no usable DeviceMatch",
                            file.display()
                        ));
                        continue;
                    }
                    // an invalid file still hides the file of the same name in a directory of lower priority
                    TabletFile::Invalid(reason) => {
                        load.warnings
                            .push(format!("{}: skipped, {reason}", file.display()));
                        continue;
                    }
                };
                tablet_files += 1;
                for m in &dev.matches {
                    match matches_seen.get(m) {
                        Some(first) if *first != file => {
                            // libwacom stops at the first match two files share
                            load.errors.push(format!(
                                "{}: match {} of '{}' is already used by {}",
                                file.display(),
                                m,
                                dev.name,
                                first.display()
                            ));
                            return load;
                        }
                        Some(_) => {}
                        None => {
                            matches_seen.insert(m.clone(), file.clone());
                        }
                    }
                }
                db.devices.push(Rc::new(*dev));
            }
        }

        // `Zero tablet or stylus files found`: no error where libwacom is not installed at all.
        if tablet_files == 0 || stylus_files == 0 {
            if tablet_files != 0 || stylus_files != 0 {
                load.errors
                    .push("zero tablet or stylus files found in the data directories".to_owned());
            }
            return load;
        }

        db.resolve_styli(&stylus_sections, &mut load.warnings);
        load.db = Some(db);
        load
    }

    /// Turns the sections into styli. A stylus that is defined twice keeps its last definition. An alias takes what
    /// it does not say itself from the stylus it aliases (and that from its own alias, up to a few steps against
    /// cycles), except the type of a puck: an alias of a puck is a general stylus. A stylus without a type is a
    /// general one. A group is the `Group=` of its styli.
    fn resolve_styli(&mut self, sections: &[StylusSection], warnings: &mut Vec<String>) {
        let mut last: HashMap<(u32, u32), &StylusSection> = HashMap::new();
        for s in sections {
            if last.insert((s.vendor, s.id), s).is_some() {
                warnings.push(format!(
                    "duplicate definition for stylus ID {:#x}:{:#x}, taking the last",
                    s.vendor, s.id
                ));
            }
        }

        let resolve = |start: &StylusSection| -> WacomStylus {
            // The chain from the section to the stylus that has the data.
            let mut chain = vec![start];
            while chain.len() < 8 {
                let Some(alias) = chain.last().and_then(|s| s.alias_of) else {
                    break;
                };
                let Some(next) = last.get(&alias).copied() else {
                    break;
                };
                if chain
                    .iter()
                    .any(|s| (s.vendor, s.id) == (next.vendor, next.id))
                {
                    break;
                }
                chain.push(next);
            }

            fn first_of<T: Clone>(
                chain: &[&StylusSection],
                get: impl Fn(&StylusSection) -> Option<T>,
            ) -> Option<T> {
                chain.iter().find_map(|s| get(s))
            }

            // PORT: probed: libwacom copies every field of the aliased stylus but the type of a puck.
            let type_ = first_of(&chain, |s| s.type_)
                .filter(|t| *t != WacomStylusType::Puck || start.type_.is_some())
                .unwrap_or(WacomStylusType::General);

            WacomStylus {
                vendor_id: start.vendor,
                id: start.id,
                // The strings and the list are shared with the stylus of the chain that has them: a file full of
                // aliases of one stylus costs no more than its aliases.
                name: first_of(&chain, |s| s.name.clone()).unwrap_or_else(|| "".into()),
                group: first_of(&chain, |s| s.group.clone()),
                num_buttons: first_of(&chain, |s| s.num_buttons).unwrap_or(0),
                axes: first_of(&chain, |s| s.axes).unwrap_or(0),
                type_,
                eraser_type: first_of(&chain, |s| s.eraser_type).unwrap_or(WacomEraserType::None),
                has_wheel: first_of(&chain, |s| s.has_wheel).unwrap_or(false),
                has_lens: first_of(&chain, |s| s.has_lens).unwrap_or(false),
                is_generic: first_of(&chain, |s| s.is_generic).unwrap_or(false),
                paired: first_of(&chain, |s| s.paired.clone()).unwrap_or_else(|| Rc::from([])),
                has_eraser: false,
            }
        };

        let mut styli: Vec<WacomStylus> = Vec::new();
        let mut seen = HashSet::new();
        for s in sections {
            if seen.insert((s.vendor, s.id)) {
                styli.push(resolve(last[&(s.vendor, s.id)]));
            }
        }

        let erasers: HashSet<(u32, u32)> = styli
            .iter()
            .filter(|s| s.is_eraser())
            .map(|s| (s.vendor_id, s.id))
            .collect();
        // The aliases of a stylus share its list: look through each list once.
        let mut has_eraser: HashMap<*const [(u32, u32)], bool> = HashMap::new();
        for s in &mut styli {
            s.has_eraser = *has_eraser
                .entry(Rc::as_ptr(&s.paired))
                .or_insert_with(|| s.paired.iter().any(|p| erasers.contains(p)));
        }

        for s in &styli {
            if let Some(group) = &s.group {
                match self.groups.get_mut(&**group) {
                    Some(ids) => {
                        ids.insert(s.id);
                    }
                    None => {
                        self.groups.insert(group.to_string(), HashSet::from([s.id]));
                    }
                }
            }
        }
        self.styli = styli.into_iter().map(Rc::new).collect();
    }

    /// `libwacom_stylus_get_for_id`: the stylus with this tool id, the vendor being Wacom's 0x56a.
    pub fn stylus_for_id(&self, id: u32) -> Option<Rc<WacomStylus>> {
        self.styli
            .iter()
            .find(|s| s.vendor_id == WACOM_VENDOR_ID && s.id == id)
            .cloned()
    }

    /// `libwacom_list_styli_from_database`
    pub fn styli(&self) -> impl Iterator<Item = &Rc<WacomStylus>> {
        self.styli.iter()
    }

    /// Whether `dev` lists the stylus with tool id `id` (`libwacom_get_supported_styli`).
    pub fn supports_stylus(&self, dev: &WacomDevice, id: u32) -> bool {
        dev.styli.iter().any(|entry| match entry {
            StylusRef::Id(i) => *i == id,
            StylusRef::Group(g) => self.groups.get(g).is_some_and(|ids| ids.contains(&id)),
        })
    }

    /// `libwacom_new_from_path` (without the fallback to a generic device) for a device with these ids.
    ///
    /// Entries whose name or `uniq` differs from the device's do not match. Of the others the one that is most
    /// specific wins, in libwacom's order: name and `uniq`, then `uniq`, then name, then neither. Entries equally
    /// specific go to the one of the higher-priority file.
    pub fn find(
        &self,
        bus: WacomBus,
        vendor_id: u32,
        product_id: u32,
        name: &str,
        uniq: Option<&str>,
    ) -> Option<Rc<WacomDevice>> {
        let mut best: Option<(u8, &Rc<WacomDevice>)> = None;

        for dev in &self.devices {
            for m in &dev.matches {
                if m.bus != bus || m.vendor_id != vendor_id || m.product_id != product_id {
                    continue;
                }
                if m.name.as_deref().is_some_and(|n| n != name) {
                    continue;
                }
                if m.uniq.as_deref().is_some_and(|u| Some(u) != uniq) {
                    continue;
                }
                let score = match (m.name.is_some(), m.uniq.is_some()) {
                    (true, true) => 3,
                    (false, true) => 2,
                    (true, false) => 1,
                    (false, false) => 0,
                };
                if best.is_none_or(|(s, _)| score > s) {
                    best = Some((score, dev));
                }
            }
        }
        best.map(|(_, dev)| dev.clone())
    }

    /// `libwacom_new_from_usbid`: the entry for these ids on the USB, i2c or Bluetooth bus, in that order of
    /// preference. Entries that name a device or a `uniq` are not entries for the bare ids.
    pub fn find_by_ids(&self, vendor_id: u32, product_id: u32) -> Option<Rc<WacomDevice>> {
        // PORT: libwacom prefers USB over i2c over Bluetooth, and never returns a serial entry (probed).
        for bus in [WacomBus::Usb, WacomBus::I2c, WacomBus::Bluetooth] {
            let found = self.devices.iter().find(|dev| {
                dev.matches.iter().any(|m| {
                    m.bus == bus
                        && m.vendor_id == vendor_id
                        && m.product_id == product_id
                        && m.name.is_none()
                        && m.uniq.is_none()
                })
            });
            if let Some(dev) = found {
                return Some(dev.clone());
            }
        }
        None
    }

    /// `libwacom_list_devices_from_database`
    pub fn devices(&self) -> impl Iterator<Item = &Rc<WacomDevice>> {
        self.devices.iter()
    }
}

/// Replaces the data directories (highest priority first) that the database of this context is read from, for
/// tests and as an off switch: an empty list means no libwacom data. A database that was already loaded is dropped.
/// `None` goes back to `libwacom_data_dirs()`.
///
/// Call it before the first device is added (for the path backend: between creating the context and adding
/// devices; for the udev backend: before `libinput_udev_assign_seat`). It does not configure the devices that exist:
/// they keep what they decided from the data they saw (reversible, AES, pad buttons and mode groups), while the
/// tools of those devices have no name until a later device loads a database again.
pub fn libinput_libwacom_set_data_dirs(li: &Libinput, dirs: Option<Vec<PathBuf>>) {
    *li.libwacom_dirs.borrow_mut() = dirs;
    *li.libwacom.borrow_mut() = None;
}

/// `libinput_libwacom_ref`: the database of this context, loaded when first needed.
///
/// `None` when the system has no libwacom data; that is not remembered, the next call looks again (upstream
/// retries at every `libinput_libwacom_ref` while it has no database). A database that was found is kept for the
/// life of the context (upstream drops it with its last user and reads the files again at the next one).
pub fn libinput_libwacom_db(li: &Libinput) -> Option<Rc<WacomDatabase>> {
    if let Some(db) = li.libwacom.borrow().clone() {
        return Some(db);
    }

    let load = match li.libwacom_dirs.borrow().as_ref() {
        Some(dirs) => WacomDatabase::load_dir_list(dirs),
        None => WacomDatabase::load_system(),
    };
    // libwacom prints these as warnings, which libinput's default priority shows: the log priorities are `Error`,
    // `Info` and `Debug`, so they are errors here. They concern files that an administrator or user wrote.
    for warning in &load.warnings {
        crate::log_error!(li, "libwacom: {}\n", warning);
    }
    for error in &load.errors {
        crate::log_error!(li, "libwacom: {}\n", error);
    }
    let Some(db) = load.db else {
        if load.errors.is_empty() {
            crate::log_debug!(li, "libwacom: no tablet data found\n");
        } else {
            // PORT: upstream logs this for every failed `libwacom_database_new`; here a system that has no libwacom
            // PORT: data at all is not an error (the library is optional), only one whose data is refused.
            crate::log_error!(li, "Failed to initialize libwacom context\n");
        }
        return None;
    };

    crate::log_debug!(li, "libwacom: {} tablets\n", db.devices.len());
    let db = Rc::new(db);
    *li.libwacom.borrow_mut() = Some(db.clone());
    Some(db)
}

/// `libwacom_stylus_get_for_id(libinput->libwacom.db, tool_id)`: the stylus of a tool, from the database that the
/// context holds (the tablets load it; this does not look for one).
pub fn libinput_libwacom_stylus(li: &Libinput, tool_id: u32) -> Option<Rc<WacomStylus>> {
    let db = li.libwacom.borrow().clone()?;
    db.stylus_for_id(tool_id)
}

/// The value of a udev property of the device or the nearest of its parents that has it.
fn udev_prop(device: &Device, prop: &str) -> Option<String> {
    let mut d = Some(device.clone());
    while let Some(dev) = d {
        if let Some(v) = dev.property_value(prop) {
            return Some(v.to_owned());
        }
        d = dev.parent();
    }
    None
}

/// udev quotes `NAME` and `UNIQ`: a leading and a trailing quote each go if there are any.
fn strip_quotes(s: &str) -> &str {
    let s = s.strip_prefix('"').unwrap_or(s);
    s.strip_suffix('"').unwrap_or(s)
}

/// A udev property that is a boolean (`g_udev_device_get_property_as_boolean`): `1` or `true`.
fn udev_flag(device: &Device, prop: &str) -> bool {
    device
        .property_value(prop)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// `libwacom_new_from_path` drops the last component of a `uniq` that has two or more: the firmware id
/// `HUION_T22d_221230` of a Huion tablet is `HUION_T22d` in the data files (the regex `(.*_.*)_.*$`, group 1).
pub fn libwacom_shorten_uniq(uniq: &str) -> &str {
    match uniq.rfind('_') {
        Some(i) if uniq[..i].contains('_') => &uniq[..i],
        _ => uniq,
    }
}

/// The name and `uniq` that `libwacom_new_from_path` looks a device up by, or `None` if it does not look it up by
/// them: it takes only devices that udev tags as a tablet or a touchpad (the property is a true boolean, on the
/// device or on its parent) and that have a `NAME` (on the device or one of its parents). The values are those of
/// the udev properties `NAME` and `UNIQ` (parents included, without the quotes), and the `evdev_uniq` where udev
/// has no `UNIQ`. An empty `uniq` is none.
pub fn wacom_lookup_key(
    udev_device: &Device,
    evdev_uniq: Option<&str>,
) -> Option<(String, Option<String>)> {
    let parent = udev_device.parent();
    let tagged = |prop: &str| {
        udev_flag(udev_device, prop) || parent.as_ref().is_some_and(|p| udev_flag(p, prop))
    };
    if !tagged("ID_INPUT_TABLET") && !tagged("ID_INPUT_TOUCHPAD") {
        return None;
    }

    let name = strip_quotes(&udev_prop(udev_device, "NAME")?).to_owned();
    let uniq = udev_prop(udev_device, "UNIQ")
        .map(|u| strip_quotes(&u).to_owned())
        .or_else(|| evdev_uniq.map(str::to_owned))
        .filter(|u| !u.is_empty())
        .map(|u| libwacom_shorten_uniq(&u).to_owned());

    Some((name, uniq))
}

/// The libwacom entry of a device and the database it came from, as `tablet_init` and `pad_init` look it up: by the
/// device's bus, ids, name and `uniq` (`libwacom_new_from_path`), then by ids (`libwacom_new_from_usbid`).
pub fn evdev_device_wacom(device: &EvdevDevice) -> Option<(Rc<WacomDatabase>, Rc<WacomDevice>)> {
    let db = libinput_libwacom_db(&evdev_libinput_context(device))?;
    let vid = evdev_device_get_id_vendor(device);
    let pid = evdev_device_get_id_product(device);
    let evdev_uniq = device.evdev.borrow().get_uniq().map(str::to_owned);

    let by_path = WacomBus::from_evdev(evdev_device_get_id_bustype(device)).and_then(|bus| {
        let (name, uniq) = wacom_lookup_key(&device.udev_device, evdev_uniq.as_deref())?;
        db.find(bus, vid, pid, &name, uniq.as_deref())
    });
    let dev = by_path.or_else(|| db.find_by_ids(vid, pid))?;
    Some((db, dev))
}

/// `evdev_device_wacom`, and the info message of `tablet_init` and `pad_init` when there is a database that does
/// not know the device.
pub fn evdev_device_wacom_logged(
    device: &EvdevDevice,
) -> Option<(Rc<WacomDatabase>, Rc<WacomDevice>)> {
    let found = evdev_device_wacom(device);

    if found.is_none() && evdev_libinput_context(device).libwacom.borrow().is_some() {
        crate::evdev_log_info!(
            device,
            "device \"{}\" ({:04x}:{:04x}) is not known to libwacom\n",
            evdev_device_get_name(device),
            evdev_device_get_id_vendor(device),
            evdev_device_get_id_product(device)
        );
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    const INTUOS: &str = "
[Device]
Name=Wacom Intuos Pro M
DeviceMatch=usb|056a|0357;bluetooth|056a|0360;
IntegratedIn=
Styli=@intuos4;0x842;
PairedID=usb|056a|0358;

[Features]
Stylus=true
Reversible=true
";

    const AES: &str = "
[Device]
Name=Wacom ISDv4 4800
DeviceMatch=i2c|056a|4800
IntegratedIn=Display;System
Styli=@isdv4-aes;

[Features]
Reversible=false
";

    const STYLI: &str = "
[0x56a:0x1]
Name=AES Pen
Group=isdv4-aes

[0x56a:0x11]
AliasOf=0x1

[0x56a:0x21]
Group=intuos4
";

    /// A scratch directory that is removed when it goes out of scope.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            // Below the target directory of the build, as the tests of this crate do, and never in a temporary
            // directory that may be empty: `std::env::temp_dir()` is empty when `$TMPDIR` is, which would put the
            // files in the source tree.
            let base = match option_env!("CARGO_TARGET_TMPDIR") {
                Some(dir) => PathBuf::from(dir),
                None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp"),
            };
            let path = base.join(format!(
                "hypertk-libwacom-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            // A database needs a stylus file. This one defines a stylus of its own so that no test sees it.
            let id = 0x7000
                + tag
                    .bytes()
                    .fold(0_u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
                    % 0x1000;
            fs::write(
                path.join("0-default.stylus"),
                format!("[0x1234:{id:#x}]\nName=Default\n"),
            )
            .unwrap();
            TempDir(path)
        }

        fn file(&self, name: &str, content: impl AsRef<[u8]>) -> &TempDir {
            fs::write(self.0.join(name), content).unwrap();
            self
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn tablet(name: &str, matches: &str, extra: &str) -> String {
        format!("[Device]\nName={name}\nDeviceMatch={matches}\n{extra}\n")
    }

    fn db_of(dirs: &[&Path]) -> WacomDatabase {
        WacomDatabase::load_dirs(dirs).db.unwrap()
    }

    fn db() -> WacomDatabase {
        let dir = TempDir::new("basic");
        dir.file("intuos.tablet", INTUOS)
            .file("aes.tablet", AES)
            .file("styli.stylus", STYLI);
        db_of(&[dir.path()])
    }

    #[test]
    fn match_parsing() {
        let m = WacomMatch::parse("usb|256c|006e||GM001_T213").unwrap();
        assert_eq!((m.vendor_id, m.product_id), (0x256c, 0x6e));
        assert_eq!(m.name, None);
        assert_eq!(m.uniq.as_deref(), Some("GM001_T213"));
        assert!(WacomMatch::parse("generic").is_none());
        assert!(WacomMatch::parse("usb|zz|0001").is_none());
        assert!(WacomMatch::parse("usb|056a").is_none());
        assert!(WacomMatch::parse("usb").is_none());
        // does not fit 32 bits
        assert!(WacomMatch::parse("usb|1ffffffff|0001").is_none());
    }

    #[test]
    fn reversible_and_integration() {
        let db = db();
        let intuos = db.find_by_ids(0x56a, 0x357).unwrap();
        assert!(intuos.is_reversible());
        assert!(!intuos.is_integrated_in_system_or_display());
        let aes = db.find(WacomBus::I2c, 0x56a, 0x4800, "any", None).unwrap();
        assert!(!aes.is_reversible());
        assert!(aes.is_integrated_in_system_or_display());
        // the i2c entry is found by ids as well
        assert_eq!(db.find_by_ids(0x56a, 0x4800).unwrap().name, aes.name);
    }

    #[test]
    fn aes_stylus_through_alias() {
        let db = db();
        let aes = db.find(WacomBus::I2c, 0x56a, 0x4800, "any", None).unwrap();
        assert!(db.supports_stylus(&aes, AES_STYLUS_ID));
        let intuos = db.find_by_ids(0x56a, 0x357).unwrap();
        assert!(!db.supports_stylus(&intuos, AES_STYLUS_ID));
        assert!(db.supports_stylus(&intuos, 0x842));
    }

    #[test]
    fn pairing_reads_the_first_paired_id_only() {
        let db = db();
        let intuos = db.find_by_ids(0x56a, 0x357).unwrap();
        assert_eq!(intuos.paired_match().unwrap().product_id, 0x358);

        // libwacom does not read `PairedIDs`
        let dev = parse_tablet_file(&tablet(
            "x",
            "usb|1|2",
            "PairedIDs=usb|3|4;\nPairedID=usb|5|6;usb|7|8",
        ))
        .unwrap();
        assert_eq!(dev.paired_match().unwrap().vendor_id, 5);
        let dev = parse_tablet_file(&tablet("x", "usb|1|2", "PairedIDs=usb|3|4;")).unwrap();
        assert!(dev.paired_match().is_none());
    }

    #[test]
    fn no_data_gives_no_database() {
        let missing = Path::new("/nonexistent/hypertk-libwacom-test");
        let load = WacomDatabase::load_dirs(&[missing]);
        assert!(load.db.is_none());
        assert!(load.warnings.is_empty());

        let dir = TempDir::new("empty");
        dir.file("README", "not a tablet").file("x.stylus", STYLI);
        assert!(WacomDatabase::load_dirs(&[dir.path()]).db.is_none());
    }

    #[test]
    fn find_prefers_name_and_uniq_then_uniq_then_name_then_neither() {
        // Huion/Gaomon: the entries for the same ids differ by name and `uniq`.
        let dir = TempDir::new("precedence");
        dir.file("a-bare.tablet", tablet("bare", "bluetooth|256c|8251", ""))
            .file(
                "b-name.tablet",
                tablet("name", "bluetooth|256c|8251|Pen", ""),
            )
            .file(
                "c-uniq.tablet",
                tablet("uniq", "bluetooth|256c|8251||HUION_T23a", ""),
            )
            .file(
                "d-both.tablet",
                tablet("both", "bluetooth|256c|8251|Pen|HUION_T23a", ""),
            )
            .file(
                "e-other-uniq.tablet",
                tablet("other uniq", "bluetooth|256c|8251||OTHER", ""),
            );
        let db = db_of(&[dir.path()]);
        let find = |name: &str, uniq: Option<&str>| {
            db.find(WacomBus::Bluetooth, 0x256c, 0x8251, name, uniq)
                .map(|d| d.name.clone())
        };

        assert_eq!(find("Pen", Some("HUION_T23a")).as_deref(), Some("both"));
        assert_eq!(find("Other", Some("HUION_T23a")).as_deref(), Some("uniq"));
        assert_eq!(find("Pen", None).as_deref(), Some("name"));
        assert_eq!(find("Pen", Some("x")).as_deref(), Some("name"));
        assert_eq!(find("Other", None).as_deref(), Some("bare"));
        assert_eq!(find("Other", Some("OTHER")).as_deref(), Some("other uniq"));
        // a device without `uniq`, or with an empty one, matches no entry that names one
        assert_eq!(find("Other", Some("")).as_deref(), Some("bare"));
        assert!(
            db.find(WacomBus::Usb, 0x256c, 0x8251, "Pen", None)
                .is_none()
        );
    }

    #[test]
    fn find_without_a_bare_entry_does_not_match_a_uniq_entry() {
        let dir = TempDir::new("uniq-only");
        dir.file("a.tablet", tablet("a", "usb|256c|006e||GM001_T213", ""));
        let db = db_of(&[dir.path()]);
        assert!(db.find(WacomBus::Usb, 0x256c, 0x6e, "x", None).is_none());
        assert!(
            db.find(WacomBus::Usb, 0x256c, 0x6e, "x", Some(""))
                .is_none()
        );
        assert!(db.find_by_ids(0x256c, 0x6e).is_none());
        assert!(
            db.find(WacomBus::Usb, 0x256c, 0x6e, "x", Some("GM001_T213"))
                .is_some()
        );
    }

    #[test]
    fn find_by_ids_takes_usb_then_i2c_then_bluetooth_and_skips_named_entries() {
        let dir = TempDir::new("by-ids");
        dir.file("a-bt.tablet", tablet("bt", "bluetooth|1|2", ""))
            .file("b-named.tablet", tablet("named", "usb|1|2|Pen", ""))
            .file("c-serial.tablet", tablet("serial", "serial|1|3", ""));
        let db = db_of(&[dir.path()]);
        assert_eq!(db.find_by_ids(1, 2).unwrap().name, "bt");
        // a serial-only entry is not returned
        assert!(db.find_by_ids(1, 3).is_none());

        dir.file("d-i2c.tablet", tablet("i2c", "i2c|1|2", ""));
        let db = db_of(&[dir.path()]);
        assert_eq!(db.find_by_ids(1, 2).unwrap().name, "i2c");

        dir.file("e-usb.tablet", tablet("usb", "usb|1|2", ""));
        let db = db_of(&[dir.path()]);
        assert_eq!(db.find_by_ids(1, 2).unwrap().name, "usb");
    }

    #[test]
    fn a_file_replaces_the_file_of_the_same_name_in_a_lower_directory() {
        let high = TempDir::new("high");
        let low = TempDir::new("low");
        // the override lists other matches than the original and the original is gone
        high.file(
            "t.tablet",
            tablet("override", "usb|1|9", "[Features]\nReversible=true"),
        )
        .file("only-high.tablet", tablet("only high", "usb|2|2", ""));
        low.file("t.tablet", tablet("system", "usb|1|1", ""))
            .file("only-low.tablet", tablet("only low", "usb|3|3", ""));
        let load = WacomDatabase::load_dirs(&[high.path(), low.path()]);
        assert!(load.warnings.is_empty());
        let db = load.db.unwrap();

        assert_eq!(db.find_by_ids(1, 9).unwrap().name, "override");
        assert!(db.find_by_ids(1, 1).is_none());
        assert_eq!(db.find_by_ids(2, 2).unwrap().name, "only high");
        assert_eq!(db.find_by_ids(3, 3).unwrap().name, "only low");
        assert_eq!(db.devices().count(), 3);
    }

    #[test]
    fn shared_matches_refuse_the_database_unless_they_are_in_one_file() {
        // two different files: no database, and the error names both
        let dir = TempDir::new("dup-files");
        dir.file("a.tablet", tablet("A", "usb|1|2", ""))
            .file("b.tablet", tablet("B", "usb|1|2", ""));
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.db.is_none());
        assert_eq!(load.errors.len(), 1);
        assert!(load.errors[0].contains("b.tablet") && load.errors[0].contains("a.tablet"));

        // one file that lists a match twice, as the data of the XP-Pen Artist 12 does
        let dir = TempDir::new("dup-one-file");
        dir.file("a.tablet", tablet("A", "usb|1|2;usb|1|2;usb|1|3", ""));
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.errors.is_empty() && load.warnings.is_empty());
        assert_eq!(load.db.unwrap().devices().count(), 1);

        // a user file that takes over the match of a system file under another name
        let user = TempDir::new("dup-user");
        let system = TempDir::new("dup-system");
        user.file("my-intuos.tablet", tablet("Mine", "usb|1|2", ""));
        system.file("intuos.tablet", tablet("System", "usb|1|2", ""));
        assert!(
            WacomDatabase::load_dirs(&[user.path(), system.path()])
                .db
                .is_none()
        );
    }

    #[test]
    fn the_generic_device_is_no_warning_and_no_stylus_files_means_no_database() {
        let dir = TempDir::new("generic");
        dir.file(
            "generic.tablet",
            "[Device]\nName=Generic\nDeviceMatch=generic\n",
        )
        .file("a.tablet", tablet("A", "usb|1|2", ""));
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(
            load.warnings.is_empty() && load.errors.is_empty(),
            "{load:?}"
        );
        assert_eq!(load.db.unwrap().devices().count(), 1);

        // tablets but no stylus file: libwacom's `Zero tablet or stylus files found`
        let dir = TempDir::new("no-stylus");
        fs::remove_file(dir.path().join("0-default.stylus")).unwrap();
        dir.file("a.tablet", tablet("A", "usb|1|2", ""));
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.db.is_none());
        assert_eq!(load.errors.len(), 1);

        // a set that has only the fallback device is a database without devices: the styli are still there
        let dir = TempDir::new("only-generic");
        dir.file(
            "generic.tablet",
            "[Device]\nName=Generic\nDeviceMatch=generic\n",
        )
        .file("s.stylus", "[0x56a:0x5]\nName=Pen\n");
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.errors.is_empty(), "{load:?}");
        let db = load.db.unwrap();
        assert_eq!(db.devices().count(), 0);
        assert_eq!(db.stylus_for_id(5).unwrap().name(), "Pen");

        // tablet files that are none count for nothing
        let dir = TempDir::new("only-garbage");
        dir.file("a.tablet", "[Device]\nName=No match\n");
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.db.is_none());
        assert_eq!(load.errors.len(), 1);

        // a stylus file and no tablet
        let dir = TempDir::new("no-tablet");
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.db.is_none());
        assert_eq!(load.errors.len(), 1);
    }

    #[test]
    fn a_stylus_defined_twice_keeps_the_last_definition_and_warns() {
        let high = TempDir::new("styl-high");
        let low = TempDir::new("styl-low");
        high.file("a.tablet", tablet("a", "usb|1|2", "Styli=@g;"))
            .file(
                "wacom.stylus",
                "[0x56a:0x802]\nName=Mine\nGroup=g\n[0x56a:0x1]\nName=Only mine\n",
            );
        low.file(
            "wacom.stylus",
            "[0x56a:0x802]\nName=Grip Pen\nGroup=g\n[0x56a:0x11]\nName=Pen\n",
        );
        // a second file of one directory decides by its name
        low.file("zz.stylus", "[0x56a:0x11]\nName=Later file\n")
            .file("aa.stylus", "[0x56a:0x11]\nName=Earlier file\n");

        let load = WacomDatabase::load_dirs(&[high.path(), low.path()]);
        // 0x802 was defined twice, 0x11 three times
        assert_eq!(load.warnings.len(), 3, "{:?}", load.warnings);
        let db = load.db.unwrap();
        // the system's definition wins over the user's, and no stylus of the user's file is lost
        assert_eq!(db.stylus_for_id(0x802).unwrap().name(), "Grip Pen");
        assert_eq!(db.stylus_for_id(0x1).unwrap().name(), "Only mine");
        assert_eq!(db.stylus_for_id(0x11).unwrap().name(), "Later file");
    }

    #[test]
    fn a_stylus_header_without_a_vendor_is_wacom() {
        let db = stylus_db("[0x7]\nName=Old\nType=Airbrush\n[0x0:0x8]\nName=Vendor zero\n");
        assert_eq!(db.stylus_for_id(7).unwrap().name(), "Old");
        assert_eq!(
            db.stylus_for_id(7).unwrap().type_(),
            WacomStylusType::Airbrush
        );
        assert!(db.stylus_for_id(8).is_none());
    }

    #[test]
    fn an_alias_of_a_puck_is_a_general_stylus_and_every_other_type_is_inherited() {
        let db = stylus_db(
            "[0x56a:0x20]\nName=P\nType=Puck\nButtons=5\n[0x56a:0x21]\nAliasOf=0x20\n\
             [0x56a:0x22]\nAliasOf=0x21\n[0x56a:0x23]\nType=Puck\nAliasOf=0x20\n\
             [0x56a:0x30]\nName=M\nType=Mobile\n[0x56a:0x31]\nAliasOf=0x30\n",
        );
        let ty = |id| db.stylus_for_id(id).unwrap().type_();
        assert_eq!(ty(0x20), WacomStylusType::Puck);
        assert_eq!(ty(0x21), WacomStylusType::General);
        assert_eq!(ty(0x22), WacomStylusType::General);
        // a puck that says so itself is one
        assert_eq!(ty(0x23), WacomStylusType::Puck);
        assert_eq!(ty(0x31), WacomStylusType::Mobile);
        assert_eq!(db.stylus_for_id(0x21).unwrap().num_buttons(), 5);
    }

    #[test]
    fn a_stylus_with_an_absurd_number_of_buttons_is_cut_and_reported() {
        let dir = TempDir::new("buttons");
        dir.file("a.tablet", tablet("a", "usb|1|2", "")).file(
            "p.stylus",
            "[0x56a:0x96]\nType=Puck\nButtons=2147483647\n[0x56a:0x97]\nButtons=-5\n",
        );
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert_eq!(load.warnings.len(), 1, "{:?}", load.warnings);
        let db = load.db.unwrap();
        assert_eq!(
            db.stylus_for_id(0x96).unwrap().num_buttons(),
            MAX_STYLUS_BUTTONS
        );
        assert_eq!(db.stylus_for_id(0x97).unwrap().num_buttons(), -5);
    }

    #[test]
    fn the_data_directories_follow_xdg_config_home_then_home() {
        let tail = [
            PathBuf::from(LIBWACOM_LOCAL_DATA_DIR),
            PathBuf::from(LIBWACOM_SYSTEM_DATA_DIR),
        ];
        let dirs = data_dirs_of(Some("/xdg".into()), Some("/home/u".to_owned()));
        assert_eq!(
            dirs,
            [
                PathBuf::from("/xdg/libwacom"),
                tail[0].clone(),
                tail[1].clone()
            ]
        );
        // set but empty is still set
        let dirs = data_dirs_of(Some("".into()), Some("/home/u".to_owned()));
        assert_eq!(dirs[0], PathBuf::from("/libwacom"));
        let dirs = data_dirs_of(None, Some("/home/u".to_owned()));
        assert_eq!(dirs[0], PathBuf::from("/home/u/.config/libwacom"));
        // a home that is set but empty is the root
        let dirs = data_dirs_of(None, Some(String::new()));
        assert_eq!(dirs[0], PathBuf::from("/.config/libwacom"));
        // no home: the two system directories
        assert_eq!(data_dirs_of(None, None), tail);
    }

    #[test]
    fn the_uniq_of_a_device_is_shortened_like_libwacom_does() {
        assert_eq!(libwacom_shorten_uniq("HUION_T22d_221230"), "HUION_T22d");
        assert_eq!(libwacom_shorten_uniq("A_B"), "A_B");
        assert_eq!(libwacom_shorten_uniq("A_B_C_D"), "A_B_C");
        assert_eq!(libwacom_shorten_uniq("PLAIN"), "PLAIN");
        assert_eq!(libwacom_shorten_uniq("_"), "_");
        assert_eq!(libwacom_shorten_uniq("__"), "_");
        assert_eq!(libwacom_shorten_uniq(""), "");
        assert_eq!(strip_quotes("\"Wacom Pen\""), "Wacom Pen");
        assert_eq!(strip_quotes("Wacom Pen"), "Wacom Pen");
        assert_eq!(strip_quotes("\""), "");
        // the empty values the kernel gives: NAME="" and UNIQ="" are empty
        assert_eq!(strip_quotes("\"\""), "");
        assert_eq!(strip_quotes("\"a"), "a");
        assert_eq!(strip_quotes("a\""), "a");
    }

    #[test]
    fn stylus_alias_cycles_and_missing_targets_end() {
        let dir = TempDir::new("alias");
        dir.file("a.tablet", tablet("a", "usb|1|2", "Styli=@g;"))
            .file(
                "s.stylus",
                "[0x56a:0x1]\nAliasOf=0x2\n[0x56a:0x2]\nAliasOf=0x1\n[0x56a:0x3]\nAliasOf=0x3\n\
                 [0x56a:0x4]\nAliasOf=0x99\n[0x56a:0x5]\nGroup=g\n[0x56a:0x6]\nAliasOf=0x5\n",
            );
        let db = db_of(&[dir.path()]);
        let dev = db.find_by_ids(1, 2).unwrap();
        for id in 1..=4 {
            assert!(!db.supports_stylus(&dev, id), "stylus {id}");
        }
        assert!(db.supports_stylus(&dev, 5));
        assert!(db.supports_stylus(&dev, 6));
    }

    #[test]
    fn an_alias_stays_within_its_vendor() {
        let dir = TempDir::new("vendor");
        dir.file("a.tablet", tablet("a", "usb|1|2", "Styli=@g;"))
            .file(
                "s.stylus",
                "[0x1:0x1]\nGroup=g\n[0x56a:0x11]\nAliasOf=0x1\n",
            );
        let db = db_of(&[dir.path()]);
        let dev = db.find_by_ids(1, 2).unwrap();
        assert!(db.supports_stylus(&dev, 1));
        assert!(!db.supports_stylus(&dev, 0x11));
    }

    #[test]
    fn a_stylus_group_that_is_no_stylus_is_skipped_and_a_file_that_is_no_key_file_is_too() {
        let dir = TempDir::new("bogus");
        dir.file("a.tablet", tablet("a", "usb|1|2", "Styli=@a;@b;@z;"))
            .file(
                "a.stylus",
                "[0x56a:0x1]\nGroup=a\n[bogus]\nGroup=b\n[0x56a:0x zz]\nGroup=b\n",
            )
            .file("b.stylus", "[0x56a:0x2]\nGroup=b\n")
            // a key before the first group: libwacom does not read the file at all
            .file("c.stylus", "Group=z\n[0x56a:0x3]\nGroup=z\n");
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert_eq!(load.warnings.len(), 1, "{:?}", load.warnings);
        assert!(load.warnings[0].contains("c.stylus: skipped"));
        let db = load.db.unwrap();
        let dev = db.find_by_ids(1, 2).unwrap();
        assert!(db.supports_stylus(&dev, 1));
        assert!(db.supports_stylus(&dev, 2));
        assert!(!db.supports_stylus(&dev, 3));
        assert_eq!(db.groups.get("a").unwrap(), &HashSet::from([1]));
        assert_eq!(db.groups.get("b").unwrap(), &HashSet::from([2]));
        assert!(!db.groups.contains_key("z"));
    }

    #[test]
    fn tablet_file_syntax_edge_cases() {
        // CRLF, a comment, whitespace around a key, an empty value
        let text = "[Device]\r\nName=Crlf\r\n# a comment\r\n  DeviceMatch  =usb|1|2\r\nIntegratedIn=\r\n\
                    [Features]\r\nReversible=true\r\n";
        let dev = parse_tablet_file(text).unwrap();
        assert_eq!(dev.name, "Crlf");
        assert!(dev.is_reversible());

        // booleans as GKeyFile reads them, with the whitespace that GLib tolerates after them
        for (value, expected) in [
            ("true", true),
            ("1", true),
            ("true ", true),
            ("1\t", true),
            ("false", false),
            ("0", false),
            ("True", false),
            ("yes", false),
            ("", false),
        ] {
            let dev = parse_tablet_file(&tablet(
                "x",
                "usb|1|2",
                &format!("[Features]\nReversible={value}"),
            ))
            .unwrap();
            assert_eq!(dev.is_reversible(), expected, "Reversible={value:?}");
        }

        // files that `GKeyFile` cannot read are no files: a line that is nothing, a key before the first group, an
        // empty key, a group that is not closed, a byte order mark
        for text in [
            "[Device]\nDeviceMatch=usb|1|2\nnonsense\n",
            "DeviceMatch=usb|1|2\n[Device]\nName=x\n",
            "[Device]\nDeviceMatch=usb|1|2\n =x\n",
            "[Device]\nDeviceMatch=usb|1|2\n[Features\nReversible=true\n",
            "\u{feff}[Device]\nName=Bom\nDeviceMatch=usb|1|2\n",
            "[Device\n",
        ] {
            assert!(
                matches!(parse_tablet(text), TabletFile::Invalid(_)),
                "{text:?}"
            );
        }

        // a truncated file: no usable match
        assert!(parse_tablet_file("[Device]\nName=x\nDeviceMatch=usb|1").is_none());
        assert!(parse_tablet_file("").is_none());
    }

    #[test]
    fn bad_files_are_skipped_and_reported_and_the_good_one_loads() {
        let dir = TempDir::new("bad-files");
        dir.file("a-good.tablet", tablet("good", "usb|1|2", ""))
            .file("b-binary.tablet", [0xff_u8, 0xfe, 0x00, 0x80])
            .file("c-nomatch.tablet", "[Device]\nName=x\n");
        // a directory and a dangling symlink are named like data files
        fs::create_dir(dir.path().join("d-dir.tablet")).unwrap();
        std::os::unix::fs::symlink("d-loop.tablet", dir.path().join("d-loop.tablet")).unwrap();
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert_eq!(load.warnings.len(), 4, "{:?}", load.warnings);
        assert_eq!(load.db.unwrap().find_by_ids(1, 2).unwrap().name, "good");
    }

    #[test]
    fn a_fifo_an_oversized_file_and_a_device_do_not_stall_or_exhaust_the_loader() {
        let dir = TempDir::new("special");
        dir.file("a-good.tablet", tablet("good", "usb|1|2", ""))
            .file("c-huge.tablet", vec![b'#'; MAX_DATA_FILE_SIZE as usize + 1]);

        let fifo = dir.path().join("b-fifo.tablet");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        std::os::unix::fs::symlink("/dev/zero", dir.path().join("d-zero.tablet")).unwrap();

        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert_eq!(load.warnings.len(), 3, "{:?}", load.warnings);
        assert_eq!(load.db.unwrap().find_by_ids(1, 2).unwrap().name, "good");

        // the file name is not text
        let name = std::ffi::OsStr::from_bytes(b"e-\xff.tablet");
        fs::write(dir.path().join(name), tablet("odd", "usb|1|3", "")).unwrap();
        assert!(db_of(&[dir.path()]).find_by_ids(1, 3).is_some());
    }

    fn stylus_db(styli: &str) -> WacomDatabase {
        let dir = TempDir::new("styli");
        dir.file("a.tablet", tablet("a", "usb|1|2", "Styli=@g;"))
            .file("s.stylus", styli);
        db_of(&[dir.path()])
    }

    #[test]
    fn stylus_attributes_and_defaults() {
        let db = stylus_db(
            "[0x56a:0x842]\nName=Pro Pen 2\nGroup=g\nButtons=2\nAxes=Tilt;Pressure;Distance;\nType=General\n\
             PairedStylusIds=0x56a:0x84a;\n\
             [0x56a:0x84a]\nName=Pro Pen 2 Eraser\nGroup=g\nEraserType=Invert\nButtons=2\nType=General\n\
             PairedStylusIds=0x56a:0x842;\n\
             [0x56a:0x96]\nName=Lens Cursor\nType=Puck\nAxes=Distance;\nHasLens=true\nHasWheel=true\nButtons=5\n\
             [0x56a:0x1]\nName=Bare\n",
        );

        let pen = db.stylus_for_id(0x842).unwrap();
        assert_eq!(pen.name(), "Pro Pen 2");
        assert_eq!(pen.num_buttons(), 2);
        assert_eq!(
            pen.axes(),
            WACOM_AXIS_TYPE_TILT | WACOM_AXIS_TYPE_PRESSURE | WACOM_AXIS_TYPE_DISTANCE
        );
        assert_eq!(pen.type_(), WacomStylusType::General);
        // a pen that is paired with an eraser has one, and is none itself
        assert!(pen.has_eraser());
        assert!(!pen.is_eraser());
        assert_eq!(pen.eraser_type(), WacomEraserType::None);

        let eraser = db.stylus_for_id(0x84a).unwrap();
        assert!(eraser.is_eraser());
        assert!(!eraser.has_eraser());
        assert_eq!(eraser.eraser_type(), WacomEraserType::Invert);

        let lens = db.stylus_for_id(0x96).unwrap();
        assert_eq!(lens.type_(), WacomStylusType::Puck);
        assert!(lens.has_lens() && lens.has_wheel() && !lens.is_generic());
        assert_eq!(lens.num_buttons(), 5);

        // a stylus without a Type, Axes or Buttons: libwacom takes it for a general one
        let bare = db.stylus_for_id(0x1).unwrap();
        assert_eq!(bare.type_(), WacomStylusType::General);
        assert_eq!(bare.axes(), 0);
        assert_eq!(bare.num_buttons(), 0);
        assert!(db.stylus_for_id(0x2).is_none());
    }

    #[test]
    fn stylus_lookup_by_id_assumes_wacom_vendor() {
        let db = stylus_db(
            "[0x0:0xfffff]\nName=General Pen\nIsGenericStylus=true\n[0x56a:0x5]\nName=Wacom\n",
        );
        assert!(db.stylus_for_id(0xfffff).is_none());
        assert_eq!(db.stylus_for_id(5).unwrap().name(), "Wacom");
        assert!(db.styli().any(|s| s.vendor_id == 0 && s.is_generic()));
    }

    #[test]
    fn stylus_alias_takes_what_it_does_not_say() {
        let db = stylus_db(
            "[0x56a:0x49]\nName=Bamboo Ink\nGroup=g\nButtons=1\nAxes=Pressure\nEraserType=Button\nType=Mobile\n\
             [0x56a:0x8051]\nButtons=0\nAxes=Tilt;Pressure\nAliasOf=0x49\n\
             [0x56a:0x10002]\nPairedStylusIds=0x56a:0x1000a;\nAliasOf=0x56a:0x49\n\
             [0x56a:0x271]\nAliasOf=0x8051\n",
        );

        let own = db.stylus_for_id(0x8051).unwrap();
        // what the alias says wins, the rest is the aliased stylus's
        assert_eq!(own.num_buttons(), 0);
        assert_eq!(own.axes(), WACOM_AXIS_TYPE_TILT | WACOM_AXIS_TYPE_PRESSURE);
        assert_eq!(own.name(), "Bamboo Ink");
        assert_eq!(own.type_(), WacomStylusType::Mobile);
        assert_eq!(own.eraser_type(), WacomEraserType::Button);
        assert!(own.is_eraser());

        // an alias of an alias, an alias with a vendor, and its group
        let chain = db.stylus_for_id(0x271).unwrap();
        assert_eq!(chain.num_buttons(), 0);
        assert_eq!(chain.name(), "Bamboo Ink");
        assert!(!db.stylus_for_id(0x10002).unwrap().has_wheel());
        let dev = db.find_by_ids(1, 2).unwrap();
        for id in [0x49, 0x8051, 0x271, 0x10002] {
            assert!(db.supports_stylus(&dev, id), "{id:#x}");
        }
    }

    #[test]
    fn stylus_lists_and_keys_edge_cases() {
        let db = stylus_db(
            "[0x56a:0x1]\r\nName=First\r\nAxes=Tilt;Bogus;;Slider\r\nType=NoSuchType\r\nEraserType=Sideways\r\n\
             Buttons=many\r\nPairedStylusIds=0x56a:0x2;zz;0x3\r\n\
             [0x56a:0x2]\r\nName=Two\r\nEraserType=Invert\r\n",
        );
        let first = db.stylus_for_id(1).unwrap();
        assert_eq!(first.name(), "First");
        assert_eq!(first.axes(), WACOM_AXIS_TYPE_TILT | WACOM_AXIS_TYPE_SLIDER);
        assert_eq!(first.type_(), WacomStylusType::General);
        assert_eq!(first.eraser_type(), WacomEraserType::None);
        // `Buttons=many` is no number: libwacom takes two buttons
        assert_eq!(first.num_buttons(), 2);
        // its pairing with the eraser 0x2 counts, the entries that are not styli do not
        assert!(first.has_eraser());
    }

    fn pad_of(buttons: &str, features: &str, class: &str) -> WacomDevice {
        parse_tablet_file(&format!(
            "[Device]\nName=pad\nDeviceMatch=usb|1|2\n{class}\n[Features]\n{features}\n[Buttons]\n{buttons}\n"
        ))
        .unwrap()
    }

    #[test]
    fn pad_buttons_flags_codes_and_modes() {
        // an Intuos Pro: a ring with a button that steps through its four modes
        let dev = pad_of(
            "Left=A;B;C;D;E;F;G;H;I\nRing=I\nRingNumModes=4",
            "StatusLEDs=Ring",
            "",
        );
        assert_eq!(dev.num_buttons(), 9);
        assert_eq!(
            dev.button_flags(8),
            WACOM_BUTTON_POSITION_LEFT | WACOM_BUTTON_RING_MODESWITCH
        );
        assert_eq!(dev.button_flags(0), WACOM_BUTTON_POSITION_LEFT);
        assert_eq!(dev.button_led_group(8), 0);
        assert_eq!(dev.button_led_group(0), -1);
        assert_eq!(dev.button_modeswitch_mode(8), WACOM_MODE_SWITCH_NEXT);
        assert_eq!(dev.ring_num_modes(), 4);
        assert_eq!(dev.ring2_num_modes(), 0);
        // no EvdevCodes: BTN_0 to BTN_9, then BTN_A.., then BTN_BASE..
        assert_eq!(dev.button_evdev_code(0), 0x100);
        assert_eq!(dev.button_evdev_code(8), 0x108);
        assert_eq!(dev.button_flags(9), 0);
        assert_eq!(dev.button_evdev_code(9), 0);
        assert_eq!(dev.button_led_group(9), -1);

        let big = pad_of("Left=A;B;C;D;E;F;G;H;I;J;K;L;M;N;O;P;Q;R;S;T", "", "");
        assert_eq!(big.num_buttons(), 20);
        let codes: Vec<u32> = (9..20).map(|i| big.button_evdev_code(i)).collect();
        assert_eq!(
            codes,
            [
                0x109, 0x130, 0x131, 0x132, 0x133, 0x134, 0x135, 0x126, 0x127, 0, 0
            ]
        );
    }

    #[test]
    fn pad_several_buttons_switch_to_modes_and_modes_default_to_their_number() {
        // a Cintiq 24HD: three buttons per ring, the LED groups in the order the file gives
        let dev = pad_of(
            "Left=A;B;C;D;E;F;G;H\nRight=I;J;K;L;M;N;O;P\nRing=A;B;C\nRing2=I;J;K",
            "StatusLEDs=Ring2;Ring",
            "",
        );
        assert_eq!((dev.ring_num_modes(), dev.ring2_num_modes()), (3, 3));
        assert_eq!(dev.button_led_group(0), 1);
        assert_eq!(dev.button_led_group(8), 0);
        assert_eq!(
            [0, 1, 2, 8, 9, 10].map(|b| dev.button_modeswitch_mode(b)),
            [0, 1, 2, 0, 1, 2]
        );
        assert_eq!(dev.button_modeswitch_mode(3), WACOM_MODE_SWITCH_NEXT);
        assert_eq!(
            dev.button_flags(8) & WACOM_BUTTON_DIRECTION,
            WACOM_BUTTON_POSITION_RIGHT
        );

        // an OLED is no mode switch
        let oled = pad_of("Left=A;B\nOLEDs=A;B", "", "");
        assert_eq!(oled.button_flags(0) & WACOM_BUTTON_MODESWITCH, 0);
        assert_eq!(oled.button_flags(0) & WACOM_BUTTON_OLED, WACOM_BUTTON_OLED);
        assert_eq!(oled.button_modeswitch_mode(0), WACOM_MODE_SWITCH_NEXT);
    }

    #[test]
    fn pad_mode_counts_come_from_buttons_not_features() {
        let dev = pad_of("Left=A;B\nDial=A", "DialNumModes=4", "");
        // the key in `[Features]` is ignored: the dial has one button and so one mode
        assert_eq!(dev.dial_num_modes(), 1);
        let dev = pad_of(
            "Left=A;B\nDial=A\nDialNumModes=4\nDial2=B\nStripsNumModes=-3",
            "",
            "",
        );
        assert_eq!(dev.dial_num_modes(), 4);
        assert_eq!(dev.dial2_num_modes(), 1);
        // a count below 0 is added to the number of switch buttons, as libwacom does
        assert_eq!(dev.strips_num_modes(), -3);
        let dev = pad_of("Left=A;B\nRing=A;B\nRingNumModes=-3", "", "");
        assert_eq!(dev.ring_num_modes(), -1);
        let none = pad_of("Left=A", "DialNumModes=4", "");
        assert_eq!(none.dial_num_modes(), 0);
        // a count of 0 is none given: the buttons that switch the ring count
        let zero = pad_of("Left=A;B;C\nRing=A;B;C\nRingNumModes=0", "", "");
        assert_eq!(zero.ring_num_modes(), 3);
    }

    #[test]
    fn pad_evdev_codes_as_names_numbers_and_fallbacks() {
        // a name that starts with BTN, a number in base 16 with and without 0x
        let dev = pad_of(
            "Left=A;B;C;D;E;F\nEvdevCodes=BTN_LEFT;0x131;132;0X133",
            "",
            "",
        );
        assert_eq!(dev.button_evdev_code(0), 0x110);
        assert_eq!(dev.button_evdev_code(1), 0x131);
        assert_eq!(dev.button_evdev_code(2), 0x132);
        assert_eq!(dev.button_evdev_code(3), 0x133);
        // the buttons the list does not reach get the default of their index
        assert_eq!(dev.button_evdev_code(4), 0x104);
        assert_eq!(dev.button_evdev_code(5), 0x105);
    }

    #[test]
    fn one_evdev_code_that_is_none_discards_all_of_them() {
        for list in [
            "BTN_0;BTN_NOT_A_CODE;BTN_2",
            // a decimal number is read as hex, which is out of the range of the BTN codes
            "BTN_0;999;BTN_2",
            "0xzz;BTN_1;BTN_2",
            "BTN_0;;BTN_2",
            // names that do not start with BTN, and codes outside 0x100..0x13f
            "KEY_A;BTN_1;BTN_2",
            "BTN_0;0x1e;BTN_2",
            "BTN_0;BTN_TOOL_PEN;BTN_2",
            "BTN_0;0xffff;BTN_2",
            "BTN_0; BTN_1;BTN_2",
        ] {
            let dev = pad_of(&format!("Left=A;B;C\nEvdevCodes={list}"), "", "");
            let codes: Vec<u32> = (0..3).map(|i| dev.button_evdev_code(i)).collect();
            assert_eq!(codes, [0x100, 0x101, 0x102], "{list}");
        }
        // with all of them fine, they are used; the last of the BTN codes and the first
        let dev = pad_of("Left=A;B\nEvdevCodes=BTN_9;0x13f", "", "");
        assert_eq!(dev.button_evdev_code(0), 0x109);
        assert_eq!(dev.button_evdev_code(1), 0x13f);
    }

    #[test]
    fn evdev_codes_that_are_not_names_are_read_as_strtol_reads_them() {
        for (entry, expected) in [
            ("131", Some(0x131)),
            ("0x131", Some(0x131)),
            ("0X131", Some(0x131)),
            (" 0x131", Some(0x131)),
            ("\t+131", Some(0x131)),
            ("+0x131", Some(0x131)),
            ("0131", Some(0x131)),
            ("0", Some(0)),
            ("0x", None),
            ("0xg", None),
            ("", None),
            (" ", None),
            ("+", None),
            ("131 ", None),
            ("13 1", None),
            ("0x131x", None),
            ("1_31", None),
        ] {
            assert_eq!(strtol16(entry), expected, "{entry:?}");
        }
        // a negative number is no code
        assert!(strtol16("-0x130").is_some_and(|c| c & !0x3f != 0x100));
        // and a number that does not fit is none
        assert_eq!(strtol16("ffffffffffffffffff"), None);

        for (list, expected) in [
            ("0x131; 0x130", Some([0x131, 0x130])),
            ("+131;0x130", Some([0x131, 0x130])),
            ("-0x130;0x130", None),
            ("0x131;0x130 ", None),
        ] {
            let dev = pad_of(&format!("Left=A;B\nEvdevCodes={list}"), "", "");
            let codes = [dev.button_evdev_code(0), dev.button_evdev_code(1)];
            assert_eq!(codes, expected.unwrap_or([0x100, 0x101]), "{list}");
        }
    }

    #[test]
    fn modes_count_different_buttons_and_the_raw_length_decides_if_there_are_several() {
        // the same button twice is one button
        let dev = pad_of("Left=A;B\nRing=A;A", "", "");
        assert_eq!(dev.ring_num_modes(), 1);
        // two entries, one of which is no letter: A still goes to its mode, and the mode of the place
        let dev = pad_of("Left=A;B\nRing=A;x", "", "");
        assert_eq!(dev.button_modeswitch_mode(0), 0);
        assert_eq!(dev.ring_num_modes(), 1);
        // an entry that is no letter takes a place
        let dev = pad_of("Left=A;B;C\nRing=A;x;C", "", "");
        assert_eq!(dev.button_modeswitch_mode(0), 0);
        assert_eq!(dev.button_modeswitch_mode(2), 1);
        // one entry is a button that steps through the modes
        let dev = pad_of("Left=A;B\nRing=A", "", "");
        assert_eq!(dev.button_modeswitch_mode(0), WACOM_MODE_SWITCH_NEXT);
    }

    #[test]
    fn pad_graphire_and_bamboo_have_mouse_buttons() {
        for class in ["Class=Graphire", "Class=Bamboo"] {
            let dev = pad_of("Top=A;B;C;D;E", "", class);
            let codes: Vec<u32> = (0..5).map(|i| dev.button_evdev_code(i)).collect();
            // the pad has the buttons of a mouse, and no code for a fifth one
            assert_eq!(codes, [0x110, 0x111, 0x115, 0x116, 0]);
        }
        let intuos = pad_of("Top=A;B", "", "Class=Intuos3");
        assert_eq!(intuos.button_evdev_code(1), 0x101);
    }

    #[test]
    fn pad_letters_that_are_not_buttons_are_ignored() {
        let dev = pad_of("Left=A;B;;a;1;AB;C\nRing=Z;B", "", "");
        // the buttons are the different letters any key names, here A, B, C and Z; the others are none
        assert_eq!(dev.num_buttons(), 4);
        assert_eq!(
            dev.button_flags(1) & WACOM_BUTTON_RING_MODESWITCH,
            WACOM_BUTTON_RING_MODESWITCH
        );
        assert_eq!(dev.button_flags(25), WACOM_BUTTON_RING_MODESWITCH);
        assert_eq!(dev.button_flags(5), 0);
        assert_eq!(dev.button_evdev_code(5), 0);

        // a letter named in a mode switch list only is a button too; a gap in the letters is not one
        let dev = pad_of("Left=A;C\nRing=B", "", "");
        assert_eq!(dev.num_buttons(), 3);
        let dev = pad_of("Left=A;C", "", "");
        assert_eq!(dev.num_buttons(), 2);
        assert_eq!(dev.button_flags(2), WACOM_BUTTON_POSITION_LEFT);
        assert_eq!(dev.button_flags(1), 0);

        let nothing =
            parse_tablet_file("[Device]\nDeviceMatch=usb|1|2\n[Buttons]\nLeft=\n").unwrap();
        assert_eq!(nothing.num_buttons(), 0);
        assert_eq!(nothing.button_modeswitch_mode(0), WACOM_MODE_SWITCH_NEXT);
    }

    #[test]
    fn status_leds_name_the_ring_strip_and_dial() {
        let dev = pad_of(
            "Left=A;B;C;D;E;F\nRing=A\nRing2=B\nStrip=C\nStrip2=D\nDial=E\nDial2=F",
            "StatusLEDs=Dial2;Strip;Ring;Bogus;Strip2;Dial;Ring2",
            "",
        );
        assert_eq!(
            (0..6).map(|b| dev.button_led_group(b)).collect::<Vec<_>>(),
            [2, 5, 1, 3, 4, 0]
        );
    }

    #[test]
    fn the_files_are_read_as_gkeyfile_reads_them() {
        // the whitespace around a key and before a value goes; the whitespace after a value and inside a list entry
        // is part of it
        let dev = parse_tablet_file(
            "[Device]\nName = Spaced \nDeviceMatch=usb|1|2; usb|1|3\nStyli=0x11; 0x12;0x13\n\
             [Features]\nReversible= true\n[Buttons]\nLeft=A; B; C\n",
        )
        .unwrap();
        assert_eq!(dev.name, "Spaced ");
        assert!(dev.is_reversible());
        // " usb|1|3" is no match, " 0x12" no stylus id and " B" no button
        assert_eq!(dev.matches.len(), 1);
        assert_eq!(dev.num_buttons(), 1);
        assert_eq!(dev.styli, [StylusRef::Id(0x11), StylusRef::Id(0x13)]);

        // trailing whitespace of a value spoils what is not a number or a boolean: probed against libwacom
        let dev = parse_tablet_file(
            "[Device]\nDeviceMatch=usb|1|2 \nName=x\n[Device]\nDeviceMatch=usb|1|3\n",
        )
        .unwrap();
        assert_eq!(dev.matches[0].product_id, 3);
        assert!(parse_tablet_file("[Device]\nDeviceMatch=usb|1|2 \n").is_none());
        let dev = parse_tablet_file(&tablet(
            "x",
            "usb|1|2",
            "IntegratedIn=Display \nPairedID=usb|1|3 \nClass=Bamboo \n[Buttons]\nLeft=A;B \nStatusLEDs=Ring \n",
        ))
        .unwrap();
        assert!(!dev.is_integrated_in_system_or_display());
        assert!(dev.paired_match().is_none());
        assert_eq!(dev.num_buttons(), 1);
        assert_eq!(dev.button_evdev_code(0), 0x100);

        let styli = stylus_db(
            "[0x56a:0x1]\nType=Puck \nEraserType=Invert \nAxes=Tilt;Pressure \nButtons=4 \n",
        );
        let s = styli.stylus_for_id(1).unwrap();
        assert_eq!(s.type_(), WacomStylusType::General);
        assert_eq!(s.eraser_type(), WacomEraserType::None);
        assert_eq!(s.axes(), WACOM_AXIS_TYPE_TILT);
        // GLib takes the whitespace after a number
        assert_eq!(s.num_buttons(), 4);

        // a key that is given twice keeps its last value, and groups of one name are one group
        let dev = parse_tablet_file(
            "[Device]\nName=One\nDeviceMatch=usb|1|2\nDeviceMatch=usb|1|3\n[Buttons]\nLeft=A;B\n\
             [Features]\nReversible=true\n[Device]\nName=Two\n[Buttons]\nLeft=C\n[Features]\nStylus=true\n",
        )
        .unwrap();
        assert_eq!(dev.name, "Two");
        assert_eq!(dev.matches.len(), 1);
        assert_eq!(dev.matches[0].product_id, 3);
        assert_eq!(dev.num_buttons(), 1);
        assert!(dev.is_reversible());

        // a closing `|` is an empty name and a closing `||` an empty `uniq`: other matches than the bare one
        let dir = TempDir::new("trailing-bar");
        dir.file("a.tablet", tablet("A", "usb|1|2", ""))
            .file("b.tablet", tablet("B", "usb|1|2|", ""))
            .file("c.tablet", tablet("C", "usb|1|2||", ""));
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(load.errors.is_empty(), "{load:?}");
        let db = load.db.unwrap();
        assert_eq!(db.find_by_ids(1, 2).unwrap().name, "A");
        assert_eq!(db.find(WacomBus::Usb, 1, 2, "", None).unwrap().name, "B");
        assert_eq!(
            db.find(WacomBus::Usb, 1, 2, "", Some("")).unwrap().name,
            "C"
        );
        assert_eq!(db.find(WacomBus::Usb, 1, 2, "x", None).unwrap().name, "A");
    }

    #[test]
    fn strings_are_unescaped_as_gkeyfile_does() {
        assert_eq!(unescape("Esc\\sName"), "Esc Name");
        assert_eq!(unescape("a\\tb\\nc\\rd\\\\e"), "a\tb\nc\rd\\e");
        // an escape that is none is kept
        assert_eq!(unescape("a\\qb\\"), "a\\qb\\");

        // a list is split at the `;` that is not escaped, and each entry is unescaped
        assert_eq!(split_list("A\\;B;C\\sD;"), ["A;B", "C D"]);
        assert_eq!(split_list(";;"), ["", ""]);
        assert!(split_list("").is_empty());

        // the name of a match and the name of the device are escaped strings
        let dev = parse_tablet_file("[Device]\nName=Esc\\sName\nDeviceMatch=usb|1|4|Foo\\sBar\n")
            .unwrap();
        assert_eq!(dev.name, "Esc Name");
        assert_eq!(dev.matches[0].name.as_deref(), Some("Foo Bar"));
    }

    #[test]
    fn groups_of_a_stylus_in_other_words_are_other_groups_and_the_later_replaces_the_earlier() {
        let dir = TempDir::new("same-section");
        dir.file("a.tablet", tablet("a", "usb|1|2", "")).file(
            "s.stylus",
            // the same group twice is one group, `[0x802]` is another one that names the same stylus
            "[0x56a:0x802]\nName=Grip Pen\nButtons=3\n[0x56a:0x802]\nType=Puck\n\
                 [0x802]\nName=Later\n[0x56a:0x1]\nName=Other\n",
        );
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert_eq!(load.warnings.len(), 1, "{:?}", load.warnings);
        let pen = load.db.unwrap().stylus_for_id(0x802).unwrap();
        // nothing of the earlier group is left
        assert_eq!(pen.name(), "Later");
        assert_eq!(pen.num_buttons(), 0);
        assert_eq!(pen.type_(), WacomStylusType::General);
        assert_eq!(pen.axes(), 0);

        // the one group that is given twice is merged
        let db = stylus_db("[0x56a:0x803]\nName=A\nButtons=3\n[0x56a:0x803]\nType=Puck\n");
        let pen = db.stylus_for_id(0x803).unwrap();
        assert_eq!((pen.num_buttons(), pen.type_()), (3, WacomStylusType::Puck));
    }

    #[test]
    fn stylus_buttons_that_are_missing_or_no_number() {
        let dir = TempDir::new("buttons-bad");
        dir.file("a.tablet", tablet("a", "usb|1|2", "")).file(
            "p.stylus",
            "[0x56a:1]\nName=None given\n[0x56a:2]\nButtons=\n[0x56a:3]\nButtons=3x\n[0x56a:4]\nButtons=0x3\n\
             [0x56a:5]\nButtons=3\n[0x56a:6]\nButtons=-5\n",
        );
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        // libwacom takes two buttons, with a warning, for a value that is no number, and none where there is none
        assert_eq!(load.warnings.len(), 3, "{:?}", load.warnings);
        let db = load.db.unwrap();
        let buttons = |id| db.stylus_for_id(id).unwrap().num_buttons();
        assert_eq!([1, 2, 3, 4, 5, 6].map(buttons), [0, 2, 2, 2, 3, -5]);
    }

    #[test]
    fn a_file_full_of_aliases_and_pairings_loads_quickly() {
        // 2000 aliases of one stylus that is paired with 2000 others: the aliases share what they take
        let mut stylus = String::from("[0x56a:0x1]\nName=Big\nGroup=g\nPairedStylusIds=");
        for id in 0x1000..0x1000 + 2000 {
            stylus.push_str(&format!("0x56a:{id:#x};"));
        }
        stylus.push('\n');
        // one of the paired styli is an eraser, so that the pairing is looked through
        stylus.push_str("[0x56a:0x1000]\nName=Eraser\nEraserType=Invert\n");
        for id in 0x4000..0x4000 + 2000 {
            stylus.push_str(&format!("[0x56a:{id:#x}]\nAliasOf=0x1\n"));
        }
        // and a tablet file with 5000 different matches
        let mut matches = String::new();
        for product in 0..5000 {
            matches.push_str(&format!("usb|1|{product:x};"));
        }
        let dir = TempDir::new("quick");
        dir.file("a.tablet", tablet("a", &matches, "Styli=@g;"))
            .file("s.stylus", stylus);

        let start = std::time::Instant::now();
        let load = WacomDatabase::load_dirs(&[dir.path()]);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        let db = load.db.unwrap();
        assert_eq!(db.styli().count(), 2001 + 1 + 1);
        assert_eq!(db.stylus_for_id(0x4000).unwrap().name(), "Big");
        assert!(db.stylus_for_id(0x4000).unwrap().has_eraser());
        assert!(db.stylus_for_id(0x1).unwrap().has_eraser());
        assert!(db.find_by_ids(1, 4999).is_some());
        // a group of so many styli is a set
        let dev = db.find_by_ids(1, 0).unwrap();
        assert!(db.supports_stylus(&dev, 0x4000 + 1999));
    }

    /// The lookups that the order of the matches decides, against the data of `/usr/share/libwacom` (skipped where
    /// that directory has none): the entries must be found, whatever else is in the user's directories.
    #[test]
    fn installed_data_lookups() {
        let system = [Path::new(LIBWACOM_SYSTEM_DATA_DIR)];
        if data_files(system[0], "tablet").is_empty() {
            return;
        }
        let db = WacomDatabase::load_dirs(&system)
            .db
            .expect("the installed data loads");

        // A Huion Inspiroy Frego S over Bluetooth is told from the Keydial K20 by its `uniq`.
        let dev = db
            .find(WacomBus::Bluetooth, 0x256c, 0x8251, "x", Some("HUION_T23a"))
            .expect("the Frego S");
        assert!(dev.name.contains("Frego"), "{}", dev.name);
        // The Bluetooth Intuos Pro M is found by its ids.
        let dev = db.find_by_ids(0x56a, 0x360).expect("the Intuos Pro M");
        assert!(dev.name.contains("Intuos Pro"), "{}", dev.name);
        assert!(dev.is_reversible());
        // The stylus of a Pro Pen 2 and the pad of an Intuos Pro, as libwacom reports them.
        let pen = db.stylus_for_id(0x842).expect("the Pro Pen 2");
        assert_eq!(pen.name(), "Pro Pen 2");
        assert_eq!(pen.num_buttons(), 2);
        assert!(pen.has_eraser() && !pen.is_eraser());
        let pad = db.find_by_ids(0x56a, 0x315).expect("the Intuos Pro pad");
        assert_eq!(pad.num_buttons(), 9);
        assert_eq!(pad.ring_num_modes(), 4);
        assert_eq!(pad.button_led_group(0), 0);
        // The AES tablet of the HID 4800 lists the Lenovo pen 0x11 through its alias.
        let aes = db
            .find(WacomBus::I2c, 0x56a, 0x4800, "x", None)
            .expect("the ISDv4 4800");
        assert!(db.supports_stylus(&aes, AES_STYLUS_ID));
        // The shipped data has no conflicts and no skipped file.
        let load = WacomDatabase::load_dirs(&system);
        assert!(
            load.warnings.is_empty() && load.errors.is_empty(),
            "{load:?}"
        );
    }
}
