// Ported from libinput 1.31.3 (MIT):
//   src/quirks.h
//   src/quirks.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct quirks_context` and `struct quirks` are `Rc`s (`*_ref` = clone, `*_unref` = drop); the context's
// PORT: bookkeeping list of handed-out quirks is not kept (it only served an assert).
// PORT: properties are `Rc<Property>`; the floating AttrEventCode/AttrInputProp property has its value in a RefCell.
// PORT: getters return `Option<T>` instead of `bool` plus out-parameter.
// PORT: the log handler is a closure taking `(priority, message)`; the libinput context is captured by it.
// PORT: `quirks_init_subsystem_with` takes explicit DMI/DT strings and the runtime quirks directory (tests);
// PORT: `quirks_init_subsystem` computes them as upstream does.
// PORT: DMI is read from /sys/devices/virtual/dmi/id/modalias with hypertk-uevent (Linux); on FreeBSD it is built from
// PORT: kenv(2) (`init_dmi_freebsd`, see `init_dmi`).

use crate::libinput::LibinputLogPriority;
use crate::libinput_versionsort::versionsort;
use crate::util_prop_parsers::{
    parse_boolean_property, parse_dimension_property, parse_evcode_property,
    parse_input_prop_property, parse_range_property,
};
use crate::util_strings::{
    safe_atod, safe_atou, safe_atou_base, strendswith, strstartswith, strv_from_string,
};
use hypertk_uevent::Device;
use hypertk_uevent::glob::fnmatch;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuirkDimensions {
    pub x: usize,
    pub y: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuirkRange {
    pub lower: i32,
    pub upper: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuirkTuple {
    pub first: i32,
    pub second: i32,
    pub third: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuirkTuples {
    pub tuples: [QuirkTuple; 32],
    pub ntuples: usize,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quirk {
    None = 0,
    ModelAlpsSerialTouchpad = 100,
    ModelAppleTouchpad,
    ModelAppleTouchpadOnebutton,
    ModelBouncingKeys,
    ModelChromebook,
    ModelClevoW740su,
    ModelDellCanvasTotem,
    ModelHpPavilionDm4Touchpad,
    ModelHpZbookStudioG3,
    ModelInvertHorizontalScrolling,
    ModelLenovoScrollpoint,
    ModelLenovoT450Touchpad,
    ModelLenovoX1gen6Touchpad,
    ModelLenovoX230,
    ModelScrollOnMiddleClick,
    ModelSynapticsSerialTouchpad,
    ModelSystem76Bonobo,
    ModelSystem76Galago,
    ModelSystem76Kudu,
    ModelTabletModeNoSuspend,
    ModelTabletModeSwitchUnreliable,
    ModelTouchpadPhantomClicks,
    ModelTouchpadVisibleMarker,
    ModelTrackball,
    ModelWacomTouchpad,
    /// Guard: do not modify
    LastModelQuirk,
    AttrSizeHint = 300,
    AttrEventCode,
    AttrInputProp,
    AttrIsVirtual,
    AttrKeyboardIntegration,
    AttrLidSwitchReliability,
    AttrMscTimestamp,
    AttrPalmPressureThreshold,
    AttrPalmSizeThreshold,
    AttrPressureRange,
    AttrResolutionHint,
    AttrTabletSmoothing,
    AttrThumbPressureThreshold,
    AttrThumbSizeThreshold,
    AttrTouchSizeRange,
    AttrTpkbcomboLayout,
    AttrTrackpointIntegration,
    AttrTrackpointMultiplier,
    AttrUseVelocityAveraging,
    /// Guard: do not modify
    LastAttrQuirk,
}

const MODEL_QUIRKS: [Quirk; 25] = [
    Quirk::ModelAlpsSerialTouchpad,
    Quirk::ModelAppleTouchpad,
    Quirk::ModelAppleTouchpadOnebutton,
    Quirk::ModelBouncingKeys,
    Quirk::ModelChromebook,
    Quirk::ModelClevoW740su,
    Quirk::ModelDellCanvasTotem,
    Quirk::ModelHpPavilionDm4Touchpad,
    Quirk::ModelHpZbookStudioG3,
    Quirk::ModelInvertHorizontalScrolling,
    Quirk::ModelLenovoScrollpoint,
    Quirk::ModelLenovoT450Touchpad,
    Quirk::ModelLenovoX1gen6Touchpad,
    Quirk::ModelLenovoX230,
    Quirk::ModelScrollOnMiddleClick,
    Quirk::ModelSynapticsSerialTouchpad,
    Quirk::ModelSystem76Bonobo,
    Quirk::ModelSystem76Galago,
    Quirk::ModelSystem76Kudu,
    Quirk::ModelTabletModeNoSuspend,
    Quirk::ModelTabletModeSwitchUnreliable,
    Quirk::ModelTouchpadPhantomClicks,
    Quirk::ModelTouchpadVisibleMarker,
    Quirk::ModelTrackball,
    Quirk::ModelWacomTouchpad,
];

/// `enum quirks_log_priorities`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuirksLogPriority {
    Noise,
    Debug,
    Info,
    Error,
    ParserError,
}

/// `enum quirks_log_type`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QlogType {
    LibinputLogging,
    CustomLogPriorities,
}

/// Receives quirks log messages. With `QlogType::CustomLogPriorities` the
/// `Noise` and `ParserError` priorities are passed as Debug and Error.
pub type QuirksLogHandler = Rc<dyn Fn(LibinputLogPriority, &str)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PropertyType {
    Uint,
    Int,
    String,
    Bool,
    Dimension,
    Range,
    Double,
    Tuples,
    UintArray,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // PT_INT and PT_UINT_ARRAY exist upstream but no attribute parser produces them
enum PropertyValue {
    B(bool),
    U(u32),
    I(i32),
    S(String),
    D(f64),
    Dim(QuirkDimensions),
    Range(QuirkRange),
    Tuples(Box<QuirkTuples>),
    Array(Vec<u32>),
}

#[derive(Debug)]
struct Property {
    id: Quirk,
    type_: PropertyType,
    value: RefCell<PropertyValue>,
}

const M_NAME: u32 = 1 << 0;
const M_BUS: u32 = 1 << 1;
const M_VID: u32 = 1 << 2;
const M_PID: u32 = 1 << 3;
const M_DMI: u32 = 1 << 4;
const M_UDEV_TYPE: u32 = 1 << 5;
const M_DT: u32 = 1 << 6;
const M_VERSION: u32 = 1 << 7;
const M_UNIQ: u32 = 1 << 8;
const M_LAST: u32 = M_UNIQ;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Bustype {
    #[default]
    Unknown,
    Usb,
    Bluetooth,
    Ps2,
    Rmi,
    I2c,
    Spi,
}

const UDEV_MOUSE: u32 = 1 << 1;
const UDEV_POINTINGSTICK: u32 = 1 << 2;
const UDEV_TOUCHPAD: u32 = 1 << 3;
const UDEV_TABLET: u32 = 1 << 4;
const UDEV_TABLET_PAD: u32 = 1 << 5;
const UDEV_JOYSTICK: u32 = 1 << 6;
const UDEV_KEYBOARD: u32 = 1 << 7;

#[derive(Clone, Debug)]
struct Match {
    bits: u32,
    name: Option<String>,
    uniq: Option<String>,
    bus: Bustype,
    vendor: u32,
    /// zero-terminated
    product: [u32; 64],
    version: u32,
    /// dmi modalias with preceding "dmi:"
    dmi: Option<String>,
    /// We can have more than one type set, so this is a bitfield
    udev_type: u32,
    /// device tree compatible (first) string
    dt: Option<String>,
}

impl Match {
    fn new() -> Self {
        Self {
            bits: 0,
            name: None,
            uniq: None,
            bus: Bustype::Unknown,
            vendor: 0,
            product: [0; 64],
            version: 0,
            dmi: None,
            udev_type: 0,
            dt: None,
        }
    }
}

#[derive(Debug)]
struct Section {
    /// to check for empty sections
    has_match: bool,
    /// to check for empty sections
    has_property: bool,
    /// the [Section Name]
    name: String,
    match_: Match,
    properties: Vec<Rc<Property>>,
}

/// The quirks matching one device (`struct quirks`).
#[derive(Debug, Default)]
pub struct Quirks {
    /// Not owned in upstream, just a collection of pointers.
    properties: RefCell<Vec<Rc<Property>>>,
}

/// `struct quirks_context`
pub struct QuirksContext {
    log_handler: QuirksLogHandler,
    log_type: QlogType,
    dmi: Option<String>,
    dt: Option<String>,
    sections: RefCell<Vec<Section>>,
}

impl QuirksContext {
    fn log(&self, priority: QuirksLogPriority, message: &str) {
        let p = match priority {
            // We don't use this if we're logging through libinput
            QuirksLogPriority::Noise | QuirksLogPriority::ParserError => {
                if self.log_type == QlogType::LibinputLogging {
                    return;
                }
                if priority == QuirksLogPriority::Noise {
                    LibinputLogPriority::Debug
                } else {
                    LibinputLogPriority::Error
                }
            }
            // These map straight to libinput priorities
            QuirksLogPriority::Debug => LibinputLogPriority::Debug,
            QuirksLogPriority::Info => LibinputLogPriority::Info,
            QuirksLogPriority::Error => LibinputLogPriority::Error,
        };
        (self.log_handler)(p, message);
    }
}

macro_rules! qlog_debug { ($ctx:expr, $($a:tt)*) => { $ctx.log(QuirksLogPriority::Noise, &format!($($a)*)) }; }
macro_rules! qlog_error { ($ctx:expr, $($a:tt)*) => { $ctx.log(QuirksLogPriority::Error, &format!($($a)*)) }; }
macro_rules! qlog_parser { ($ctx:expr, $($a:tt)*) => { $ctx.log(QuirksLogPriority::ParserError, &format!($($a)*)) }; }

pub fn quirk_get_name(q: Quirk) -> Option<&'static str> {
    use Quirk as Q;
    Some(match q {
        Q::ModelAlpsSerialTouchpad => "ModelALPSSerialTouchpad",
        Q::ModelAppleTouchpad => "ModelAppleTouchpad",
        Q::ModelAppleTouchpadOnebutton => "ModelAppleTouchpadOneButton",
        Q::ModelBouncingKeys => "ModelBouncingKeys",
        Q::ModelChromebook => "ModelChromebook",
        Q::ModelClevoW740su => "ModelClevoW740SU",
        Q::ModelDellCanvasTotem => "ModelDellCanvasTotem",
        Q::ModelHpPavilionDm4Touchpad => "ModelHPPavilionDM4Touchpad",
        Q::ModelHpZbookStudioG3 => "ModelHPZBookStudioG3",
        Q::ModelInvertHorizontalScrolling => "ModelInvertHorizontalScrolling",
        Q::ModelLenovoScrollpoint => "ModelLenovoScrollPoint",
        Q::ModelLenovoT450Touchpad => "ModelLenovoT450Touchpad",
        Q::ModelLenovoX1gen6Touchpad => "ModelLenovoX1Gen6Touchpad",
        Q::ModelLenovoX230 => "ModelLenovoX230",
        Q::ModelScrollOnMiddleClick => "ModelScrollOnMiddleClick",
        Q::ModelSynapticsSerialTouchpad => "ModelSynapticsSerialTouchpad",
        Q::ModelSystem76Bonobo => "ModelSystem76Bonobo",
        Q::ModelSystem76Galago => "ModelSystem76Galago",
        Q::ModelSystem76Kudu => "ModelSystem76Kudu",
        Q::ModelTabletModeNoSuspend => "ModelTabletModeNoSuspend",
        Q::ModelTabletModeSwitchUnreliable => "ModelTabletModeSwitchUnreliable",
        Q::ModelTouchpadVisibleMarker => "ModelTouchpadVisibleMarker",
        Q::ModelTouchpadPhantomClicks => "ModelTouchpadPhantomClicks",
        Q::ModelTrackball => "ModelTrackball",
        Q::ModelWacomTouchpad => "ModelWacomTouchpad",
        Q::AttrSizeHint => "AttrSizeHint",
        Q::AttrTouchSizeRange => "AttrTouchSizeRange",
        Q::AttrPalmSizeThreshold => "AttrPalmSizeThreshold",
        Q::AttrLidSwitchReliability => "AttrLidSwitchReliability",
        Q::AttrKeyboardIntegration => "AttrKeyboardIntegration",
        Q::AttrTrackpointIntegration => "AttrPointingStickIntegration",
        Q::AttrTpkbcomboLayout => "AttrTPKComboLayout",
        Q::AttrPressureRange => "AttrPressureRange",
        Q::AttrPalmPressureThreshold => "AttrPalmPressureThreshold",
        Q::AttrResolutionHint => "AttrResolutionHint",
        Q::AttrTrackpointMultiplier => "AttrTrackpointMultiplier",
        Q::AttrThumbPressureThreshold => "AttrThumbPressureThreshold",
        Q::AttrUseVelocityAveraging => "AttrUseVelocityAveraging",
        Q::AttrTabletSmoothing => "AttrTabletSmoothing",
        Q::AttrThumbSizeThreshold => "AttrThumbSizeThreshold",
        Q::AttrMscTimestamp => "AttrMscTimestamp",
        Q::AttrEventCode => "AttrEventCode",
        Q::AttrInputProp => "AttrInputProp",
        Q::AttrIsVirtual => "AttrIsVirtual",
        Q::None | Q::LastModelQuirk | Q::LastAttrQuirk => std::process::abort(),
    })
}

fn matchflagname(f: u32) -> &'static str {
    match f {
        M_NAME => "MatchName",
        M_BUS => "MatchBus",
        M_VID => "MatchVendor",
        M_PID => "MatchProduct",
        M_VERSION => "MatchVersion",
        M_DMI => "MatchDMIModalias",
        M_UDEV_TYPE => "MatchUdevType",
        M_DT => "MatchDeviceTree",
        M_UNIQ => "MatchUniq",
        _ => std::process::abort(),
    }
}

fn property_new(id: Quirk, type_: PropertyType, value: PropertyValue) -> Rc<Property> {
    Rc::new(Property {
        id,
        type_,
        value: RefCell::new(value),
    })
}

#[cfg(target_os = "linux")]
fn init_dmi_linux() -> Option<String> {
    let udev = hypertk_uevent::Udev::new();
    let modalias = Device::new_from_syspath(&udev, "/sys/devices/virtual/dmi/id")
        .ok()
        .and_then(|d| d.property_value("MODALIAS").map(str::to_owned));
    // Not sure whether this could ever really fail, if so we should
    // open the sysfs file directly.
    Some(modalias.unwrap_or_else(|| "dmi:*".to_owned()))
}

// PORT: `init_dmi_freebsd` is split in two so that everything except the system call is built and tested on every
// PORT: platform: `dmi_modalias_freebsd` formats the modalias from a lookup function, `kenv_get` (FreeBSD only) is the
// PORT: lookup through kenv(2). The constants and the prototype below were checked against the `libc` crate's FreeBSD
// PORT: bindings (`KENV_GET`, `KENV_MVALLEN`, `kenv`), which mirror <kenv.h>; no FreeBSD toolchain was available, so the
// PORT: FreeBSD-only shim itself has not been compiled. rustix has no kenv(2) wrapper and the project avoids a new
// PORT: dependency, so the function is declared here; it lives in libc, which the standard library already links.
#[cfg(target_os = "freebsd")]
mod kenv_sys {
    use std::ffi::{c_char, c_int};

    pub(super) const KENV_GET: c_int = 0;
    pub(super) const KENV_MVALLEN: usize = 128;

    unsafe extern "C" {
        pub(super) fn kenv(
            action: c_int,
            name: *const c_char,
            value: *mut c_char,
            len: c_int,
        ) -> c_int;
    }
}

/// `kenv(KENV_GET, name, buf, LEN)` into a zeroed `KENV_MVALLEN + 1` byte buffer, returned as a string.
// PORT: upstream leaves its buffer uninitialized when kenv() fails and then reads it; here a failed lookup yields an
// PORT: empty string (the buffer is zeroed), which is the only defined behavior.
#[cfg(target_os = "freebsd")]
fn kenv_get(name: &str) -> String {
    let Ok(cname) = std::ffi::CString::new(name) else {
        return String::new();
    };
    let mut buf = [0u8; kenv_sys::KENV_MVALLEN + 1];
    // SAFETY: `cname` is a valid NUL-terminated string and `buf` is writable for the `len` bytes passed.
    let ret = unsafe {
        kenv_sys::kenv(
            kenv_sys::KENV_GET,
            cname.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len() as std::ffi::c_int,
        )
    };
    if ret < 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// The modalias that `init_dmi_freebsd` builds from the `smbios.*` kernel environment variables.
#[cfg(any(target_os = "freebsd", test))]
fn dmi_modalias_freebsd(mut kenv_get: impl FnMut(&str) -> String) -> String {
    let bios_vendor = kenv_get("smbios.bios.vendor");
    let bios_version = kenv_get("smbios.bios.version");
    let bios_date = kenv_get("smbios.bios.reldate");
    let sys_vendor = kenv_get("smbios.system.maker");
    let product_name = kenv_get("smbios.system.product");
    let product_version = kenv_get("smbios.system.version");
    let board_vendor = kenv_get("smbios.planar.maker");
    let board_name = kenv_get("smbios.planar.product");
    let board_version = kenv_get("smbios.planar.version");
    let chassis_vendor = kenv_get("smbios.chassis.vendor");
    let chassis_type = kenv_get("smbios.chassis.type");
    let chassis_version = kenv_get("smbios.chassis.version");

    let chassis_type_num = match chassis_type.as_str() {
        "Desktop" => 0x3,
        "Portable" => 0x8,
        "Laptop" => 0x9,
        "Notebook" => 0xA,
        "Tablet" => 0x1E,
        "Convertible" => 0x1F,
        "Detachable" => 0x20,
        _ => 0x2,
    };

    format!(
        "dmi:bvn{bios_vendor}:bvr{bios_version}:bd{bios_date}:svn{sys_vendor}:pn{product_name}:pvr{product_version}:\
         rvn{board_vendor}:rn{board_name}:rvr{board_version}:cvn{chassis_vendor}:ct{chassis_type_num}:cvr{chassis_version}:"
    )
}

#[cfg(target_os = "freebsd")]
fn init_dmi_freebsd() -> String {
    dmi_modalias_freebsd(kenv_get)
}

fn init_dmi() -> Option<String> {
    if std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_some() {
        return Some("dmi:".to_owned());
    }

    #[cfg(target_os = "linux")]
    return init_dmi_linux();
    #[cfg(target_os = "freebsd")]
    return Some(init_dmi_freebsd());
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    return None;
}

fn init_dt() -> Option<String> {
    if std::env::var_os("LIBINPUT_RUNNING_TEST_SUITE").is_some() {
        return Some(String::new());
    }
    let data = std::fs::read("/sys/firmware/devicetree/base/compatible").ok()?;
    // devicetree/base/compatible has multiple null-terminated entries
    // but we only care about the first one here
    let first = data.split(|&b| b == 0 || b == b'\n').next().unwrap_or(&[]);
    Some(String::from_utf8_lossy(&first[..first.len().min(1023)]).into_owned())
}

fn section_new(path: &str, name: &str) -> Section {
    let base = Path::new(path)
        .file_name()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_default();
    Section {
        has_match: false,
        has_property: false,
        name: format!("{name} ({base})"),
        match_: Match::new(),
        properties: Vec::new(),
    }
}

fn parse_hex(value: &str) -> Option<u32> {
    if !strstartswith(value, "0x") {
        return None;
    }
    let parsed = safe_atou_base(value, 16)?;
    if !value.bytes().all(|c| b"0123456789xABCDEF".contains(&c)) || parsed > 0xFFFF {
        return None;
    }
    Some(parsed)
}

fn parse_match(ctx: &QuirksContext, s: &mut Section, key: &str, value: &str) -> bool {
    macro_rules! check_set_bit {
        ($bit:expr) => {
            if s.match_.bits & $bit != 0 {
                return false;
            }
            s.match_.bits |= $bit;
        };
    }

    assert!(!value.is_empty());

    match key {
        "MatchName" => {
            check_set_bit!(M_NAME);
            s.match_.name = Some(value.to_owned());
        }
        "MatchUniq" => {
            check_set_bit!(M_UNIQ);
            s.match_.uniq = Some(value.to_owned());
        }
        "MatchBus" => {
            check_set_bit!(M_BUS);
            s.match_.bus = match value {
                "usb" => Bustype::Usb,
                "bluetooth" => Bustype::Bluetooth,
                "ps2" => Bustype::Ps2,
                "rmi" => Bustype::Rmi,
                "i2c" => Bustype::I2c,
                "spi" => Bustype::Spi,
                _ => return false,
            };
        }
        "MatchVendor" => {
            check_set_bit!(M_VID);
            let Some(vendor) = parse_hex(value) else {
                return false;
            };
            s.match_.vendor = vendor;
        }
        "MatchProduct" => {
            let mut product = [0u32; 64];
            let max = product.len() - 1;
            let strs = strv_from_string(value, ";").unwrap_or_default();
            for (i, p) in strs.iter().take(max).enumerate() {
                match parse_hex(p) {
                    Some(v) => product[i] = v,
                    None => return false,
                }
            }
            check_set_bit!(M_PID);
            s.match_.product = product;
        }
        "MatchVersion" => {
            check_set_bit!(M_VERSION);
            let Some(version) = parse_hex(value) else {
                return false;
            };
            s.match_.version = version;
        }
        "MatchDMIModalias" => {
            check_set_bit!(M_DMI);
            if !strstartswith(value, "dmi:") {
                qlog_parser!(ctx, "{}: MatchDMIModalias must start with 'dmi:'\n", s.name);
                return false;
            }
            s.match_.dmi = Some(value.to_owned());
        }
        "MatchUdevType" => {
            check_set_bit!(M_UDEV_TYPE);
            s.match_.udev_type = match value {
                "touchpad" => UDEV_TOUCHPAD,
                "mouse" => UDEV_MOUSE,
                "pointingstick" => UDEV_POINTINGSTICK,
                "keyboard" => UDEV_KEYBOARD,
                "joystick" => UDEV_JOYSTICK,
                "tablet" => UDEV_TABLET,
                "tablet-pad" => UDEV_TABLET_PAD,
                _ => return false,
            };
        }
        "MatchDeviceTree" => {
            check_set_bit!(M_DT);
            s.match_.dt = Some(value.to_owned());
        }
        _ => {
            qlog_error!(ctx, "Unknown match key '{}'\n", key);
            return false;
        }
    }

    s.has_match = true;
    true
}

fn parse_model(ctx: &QuirksContext, s: &mut Section, key: &str, value: &str) -> bool {
    assert!(strstartswith(key, "Model"));

    let Some(b) = parse_boolean_property(Some(value)) else {
        return false;
    };

    for q in MODEL_QUIRKS {
        if Some(key) == quirk_get_name(q) {
            s.properties
                .push(property_new(q, PropertyType::Bool, PropertyValue::B(b)));
            s.has_property = true;
            return true;
        }
    }

    qlog_error!(ctx, "Unknown key {} in {}\n", key, s.name);
    false
}

fn parse_attr(ctx: &QuirksContext, s: &mut Section, key: &str, value: &str) -> bool {
    use PropertyType as PT;
    use PropertyValue as PV;
    use Quirk as Q;

    let name = |q: Quirk| quirk_get_name(q).unwrap_or("");
    let string_in = |allowed: &[&str]| allowed.contains(&value).then(|| PV::S(value.to_owned()));

    let parsed: Option<(Quirk, PT, PV)> = if key == name(Q::AttrSizeHint) {
        parse_dimension_property(Some(value)).map(|(x, y)| {
            (
                Q::AttrSizeHint,
                PT::Dimension,
                PV::Dim(QuirkDimensions { x, y }),
            )
        })
    } else if key == name(Q::AttrTouchSizeRange) {
        parse_range_property(Some(value)).map(|(upper, lower)| {
            (
                Q::AttrTouchSizeRange,
                PT::Range,
                PV::Range(QuirkRange { lower, upper }),
            )
        })
    } else if key == name(Q::AttrPalmSizeThreshold) {
        safe_atou(value).map(|v| (Q::AttrPalmSizeThreshold, PT::Uint, PV::U(v)))
    } else if key == name(Q::AttrLidSwitchReliability) {
        string_in(&["reliable", "write_open", "unreliable"])
            .map(|v| (Q::AttrLidSwitchReliability, PT::String, v))
    } else if key == name(Q::AttrKeyboardIntegration) {
        string_in(&["internal", "external"]).map(|v| (Q::AttrKeyboardIntegration, PT::String, v))
    } else if key == name(Q::AttrTrackpointIntegration) {
        string_in(&["internal", "external"]).map(|v| (Q::AttrTrackpointIntegration, PT::String, v))
    } else if key == name(Q::AttrTpkbcomboLayout) {
        string_in(&["below"]).map(|v| (Q::AttrTpkbcomboLayout, PT::String, v))
    } else if key == name(Q::AttrPressureRange) {
        parse_range_property(Some(value)).map(|(upper, lower)| {
            (
                Q::AttrPressureRange,
                PT::Range,
                PV::Range(QuirkRange { lower, upper }),
            )
        })
    } else if key == name(Q::AttrPalmPressureThreshold) {
        safe_atou(value).map(|v| (Q::AttrPalmPressureThreshold, PT::Uint, PV::U(v)))
    } else if key == name(Q::AttrResolutionHint) {
        parse_dimension_property(Some(value)).map(|(x, y)| {
            (
                Q::AttrResolutionHint,
                PT::Dimension,
                PV::Dim(QuirkDimensions { x, y }),
            )
        })
    } else if key == name(Q::AttrTrackpointMultiplier) {
        safe_atod(value).map(|d| (Q::AttrTrackpointMultiplier, PT::Double, PV::D(d)))
    } else if key == name(Q::AttrUseVelocityAveraging) {
        parse_boolean_property(Some(value))
            .map(|b| (Q::AttrUseVelocityAveraging, PT::Bool, PV::B(b)))
    } else if key == name(Q::AttrTabletSmoothing) {
        parse_boolean_property(Some(value)).map(|b| (Q::AttrTabletSmoothing, PT::Bool, PV::B(b)))
    } else if key == name(Q::AttrThumbPressureThreshold) {
        safe_atou(value).map(|v| (Q::AttrThumbPressureThreshold, PT::Uint, PV::U(v)))
    } else if key == name(Q::AttrThumbSizeThreshold) {
        safe_atou(value).map(|v| (Q::AttrThumbSizeThreshold, PT::Uint, PV::U(v)))
    } else if key == name(Q::AttrMscTimestamp) {
        string_in(&["watch"]).map(|v| (Q::AttrMscTimestamp, PT::String, v))
    } else if key == name(Q::AttrEventCode) {
        match parse_evcode_property(value, 32) {
            Some(events) if !events.is_empty() => {
                let mut t = QuirkTuples::default();
                for (i, e) in events.iter().enumerate() {
                    t.tuples[i] = QuirkTuple {
                        first: e.type_ as i32,
                        second: e.code as i32,
                        third: e.value,
                    };
                }
                t.ntuples = events.len();
                Some((Q::AttrEventCode, PT::Tuples, PV::Tuples(Box::new(t))))
            }
            _ => None,
        }
    } else if key == name(Q::AttrInputProp) {
        match parse_input_prop_property(value, 32) {
            Some(props) if !props.is_empty() => {
                let mut t = QuirkTuples::default();
                for (i, p) in props.iter().enumerate() {
                    t.tuples[i] = QuirkTuple {
                        first: p.prop as i32,
                        second: p.enabled as i32,
                        third: 0,
                    };
                }
                t.ntuples = props.len();
                Some((Q::AttrInputProp, PT::Tuples, PV::Tuples(Box::new(t))))
            }
            _ => None,
        }
    } else if key == name(Q::AttrIsVirtual) {
        parse_boolean_property(Some(value)).map(|b| (Q::AttrIsVirtual, PT::Bool, PV::B(b)))
    } else {
        qlog_error!(ctx, "Unknown key {} in {}\n", key, s.name);
        None
    };

    match parsed {
        Some((id, type_, value)) => {
            s.properties.push(property_new(id, type_, value));
            s.has_property = true;
            true
        }
        None => false,
    }
}

fn parse_value_line(ctx: &QuirksContext, s: &mut Section, line: &str) -> bool {
    let Some(strv) = strv_from_string(line, "=") else {
        return false;
    };
    if strv.len() != 2 {
        return false;
    }

    let key = strv[0].as_str();
    let value = strv[1].as_str();
    if key.is_empty() || value.is_empty() {
        return false;
    }

    // Whatever the value is, it's not supposed to be in quotes
    if value.starts_with('"') || value.starts_with('\'') {
        return false;
    }

    if strstartswith(key, "Match") {
        parse_match(ctx, s, key, value)
    } else if strstartswith(key, "Model") {
        parse_model(ctx, s, key, value)
    } else if strstartswith(key, "Attr") {
        parse_attr(ctx, s, key, value)
    } else {
        qlog_error!(ctx, "Unknown value prefix {}\n", line);
        false
    }
}

fn parse_file(ctx: &QuirksContext, path: &str) -> bool {
    #[derive(PartialEq)]
    enum State {
        Section,
        Match,
        MatchOrValue,
        ValueOrSection,
    }
    let mut state = State::Section;
    let mut lineno: i32 = -1;

    qlog_debug!(ctx, "{}\n", path);

    // Not using open_restricted here, if we can't access
    // our own data files, our installation is screwed up.
    let content = match std::fs::read(path) {
        Ok(c) => c,
        Err(e) => {
            // If the file doesn't exist that's fine. Only way this can
            // happen is for the custom override file.
            if e.kind() == std::io::ErrorKind::NotFound {
                return true;
            }
            qlog_error!(ctx, "{}: failed to open file\n", path);
            return false;
        }
    };
    let content = String::from_utf8_lossy(&content);

    // The sections parsed from this file; appended to the context as upstream appends while parsing.
    let mut current: Option<Section> = None;

    let push = |ctx: &QuirksContext, s: Option<Section>| {
        if let Some(s) = s {
            ctx.sections.borrow_mut().push(s);
        }
    };

    for raw in content.split_inclusive('\n') {
        // PORT: fgets with a 512-byte buffer; longer lines are split as upstream would.
        lineno += 1;
        let mut line: &str = raw;

        if let Some(pos) = line.find('#') {
            // remove the comment and the preceding whitespaces too
            line = line[..pos].trim_end_matches([' ', '\t']);
        } else if let Some(pos) = line.find('\n') {
            // strip the trailing newline
            line = &line[..pos];
        }
        if line.is_empty() {
            continue;
        }

        // We don't use quotes for strings, so we really don't want
        // erroneous trailing whitespaces
        if line.ends_with([' ', '\t']) {
            qlog_parser!(ctx, "{}:{}: Trailing whitespace '{}'\n", path, lineno, line);
            push(ctx, current);
            return false;
        }

        match line.as_bytes()[0] {
            b'\n' | b'#' => {}
            // white space not allowed
            b' ' | b'\t' => {
                qlog_parser!(
                    ctx,
                    "{}:{}: Preceding whitespace '{}'\n",
                    path,
                    lineno,
                    line
                );
                push(ctx, current);
                return false;
            }
            // section title
            b'[' => {
                if !line.ends_with(']') {
                    qlog_parser!(ctx, "{}:{}: Closing ] missing '{}'\n", path, lineno, line);
                    push(ctx, current);
                    return false;
                }

                if state != State::Section && state != State::ValueOrSection {
                    qlog_parser!(
                        ctx,
                        "{}:{}: expected section before {}\n",
                        path,
                        lineno,
                        line
                    );
                    push(ctx, current);
                    return false;
                }
                if let Some(section) = &current {
                    if !section.has_match || !section.has_property {
                        qlog_parser!(
                            ctx,
                            "{}:{}: previous section {} was empty\n",
                            path,
                            lineno,
                            section.name
                        );
                        push(ctx, current);
                        return false; // Previous section was empty
                    }
                }

                state = State::Match;
                push(ctx, current.take());
                current = Some(section_new(path, line));
            }
            first => {
                // entries must start with A-Z
                if !first.is_ascii_uppercase() {
                    qlog_parser!(ctx, "{}:{}: Unexpected line {}\n", path, lineno, line);
                    push(ctx, current);
                    return false;
                }
                match state {
                    State::Section => {
                        qlog_parser!(
                            ctx,
                            "{}:{}: expected [Section], got {}\n",
                            path,
                            lineno,
                            line
                        );
                        push(ctx, current);
                        return false;
                    }
                    State::Match => {
                        if !strstartswith(line, "Match") {
                            qlog_parser!(
                                ctx,
                                "{}:{}: expected MatchFoo=bar, have {}\n",
                                path,
                                lineno,
                                line
                            );
                            push(ctx, current);
                            return false;
                        }
                        state = State::MatchOrValue;
                    }
                    State::MatchOrValue => {
                        if !strstartswith(line, "Match") {
                            state = State::ValueOrSection;
                        }
                    }
                    State::ValueOrSection => {
                        if strstartswith(line, "Match") {
                            qlog_parser!(
                                ctx,
                                "{}:{}: expected value or [Section], have {}\n",
                                path,
                                lineno,
                                line
                            );
                            push(ctx, current);
                            return false;
                        }
                    }
                }

                let section = current
                    .as_mut()
                    .expect("state machine guarantees a section");
                if !parse_value_line(ctx, section, line) {
                    qlog_parser!(ctx, "{}:{}: failed to parse {}\n", path, lineno, line);
                    push(ctx, current);
                    return false;
                }
            }
        }
    }

    let Some(section) = current else {
        qlog_parser!(ctx, "{}: is an empty file\n", path);
        return false;
    };

    if !section.has_match || !section.has_property {
        qlog_parser!(
            ctx,
            "{}:{}: previous section {} was empty\n",
            path,
            lineno,
            section.name
        );
        push(ctx, Some(section));
        return false; // Previous section was empty
    }

    push(ctx, Some(section));
    true
}

fn is_data_file(name: &str) -> bool {
    strendswith(name, ".quirks")
}

fn parse_files(ctx: &QuirksContext, data_path: &Path, allow_empty_directory: bool) -> bool {
    let mut names: Vec<String> = match std::fs::read_dir(data_path) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| is_data_file(n))
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort_by(|a, b| versionsort(a, b));

    if names.is_empty() {
        if allow_empty_directory {
            return true;
        }
        qlog_error!(ctx, "{}: failed to find data files\n", data_path.display());
        return false;
    }

    for name in &names {
        let path = format!("{}/{}", data_path.display(), name);
        if !parse_file(ctx, &path) {
            return false;
        }
    }
    true
}

/// Initializes the quirks subsystem from `data_path`, the override file and
/// `$XDG_RUNTIME_DIR/libinput/`. Returns `None` on any parser error.
pub fn quirks_init_subsystem(
    data_path: &str,
    override_file: Option<&str>,
    log_handler: QuirksLogHandler,
    log_type: QlogType,
) -> Option<Rc<QuirksContext>> {
    let xdg_runtime_dir = match std::env::var("XDG_RUNTIME_DIR") {
        Ok(d) => d,
        Err(_) => format!("/run/user/{}", rustix::process::geteuid().as_raw()),
    };
    let xdg_runtime_quirks_dir = PathBuf::from(format!("{xdg_runtime_dir}/libinput/"));
    quirks_init_subsystem_with(
        data_path,
        override_file,
        log_handler,
        log_type,
        init_dmi(),
        init_dt(),
        &xdg_runtime_quirks_dir,
    )
}

/// `quirks_init_subsystem` with the DMI modalias, the device tree string and
/// the runtime quirks directory given explicitly.
pub fn quirks_init_subsystem_with(
    data_path: &str,
    override_file: Option<&str>,
    log_handler: QuirksLogHandler,
    log_type: QlogType,
    dmi: Option<String>,
    dt: Option<String>,
    runtime_quirks_dir: &Path,
) -> Option<Rc<QuirksContext>> {
    let ctx = QuirksContext {
        log_handler,
        log_type,
        dmi,
        dt,
        sections: RefCell::new(Vec::new()),
    };

    qlog_debug!(ctx, "{} is data root\n", data_path);

    if ctx.dmi.is_none() && ctx.dt.is_none() {
        return None;
    }

    if !parse_files(&ctx, Path::new(data_path), false) {
        return None;
    }

    if let Some(override_file) = override_file {
        if !parse_file(&ctx, override_file) {
            return None;
        }
    }

    if !parse_files(&ctx, runtime_quirks_dir, true) {
        return None;
    }

    Some(Rc::new(ctx))
}

pub fn quirks_context_ref(ctx: &Rc<QuirksContext>) -> Rc<QuirksContext> {
    ctx.clone()
}

pub fn quirks_context_unref(ctx: Rc<QuirksContext>) {
    drop(ctx);
}

pub fn quirks_unref(q: Rc<Quirks>) {
    drop(q);
}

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

fn strip_quotes(str_: &str) -> String {
    // udev NAME is in quotes, strip them
    let s = str_.strip_prefix('"').unwrap_or(str_);
    let mut s = s.to_owned();
    if s.len() > 1 && s.ends_with('"') {
        s.pop();
    }
    s
}

fn match_fill_name(m: &mut Match, device: &Device) {
    let Some(str_) = udev_prop(device, "NAME") else {
        return;
    };
    m.name = Some(strip_quotes(&str_));
    m.bits |= M_NAME;
}

fn match_fill_uniq(m: &mut Match, device: &Device) {
    let Some(str_) = udev_prop(device, "UNIQ") else {
        return;
    };
    m.uniq = Some(strip_quotes(&str_));
    m.bits |= M_UNIQ;
}

const BUS_USB: u32 = 0x03;
const BUS_BLUETOOTH: u32 = 0x05;
const BUS_I8042: u32 = 0x11;
const BUS_RMI: u32 = 0x1D;
const BUS_I2C: u32 = 0x18;
const BUS_SPI: u32 = 0x1C;

fn match_fill_bus_vid_pid(m: &mut Match, device: &Device) {
    let Some(str_) = udev_prop(device, "PRODUCT") else {
        return;
    };

    // ID_VENDOR_ID/ID_PRODUCT_ID/ID_BUS aren't filled in for virtual
    // devices so we have to resort to PRODUCT
    let parts: Vec<&str> = str_.splitn(4, '/').collect();
    if parts.len() != 4 {
        return;
    }
    let hex = |s: &str| -> Option<u32> {
        let s = s.trim_start();
        let end = s.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(s.len());
        u32::from_str_radix(&s[..end], 16).ok()
    };
    let (Some(bus), Some(vendor), Some(product), Some(version)) =
        (hex(parts[0]), hex(parts[1]), hex(parts[2]), hex(parts[3]))
    else {
        return;
    };

    m.product[0] = product;
    m.product[1] = 0;
    m.vendor = vendor;
    m.version = version;
    m.bits |= M_PID | M_VID | M_VERSION;
    let bt = match bus {
        BUS_USB => Bustype::Usb,
        BUS_BLUETOOTH => Bustype::Bluetooth,
        BUS_I8042 => Bustype::Ps2,
        BUS_RMI => Bustype::Rmi,
        BUS_I2C => Bustype::I2c,
        BUS_SPI => Bustype::Spi,
        _ => return,
    };
    m.bus = bt;
    m.bits |= M_BUS;
}

fn match_fill_udev_type(m: &mut Match, device: &Device) {
    const MAPPINGS: [(&str, u32); 8] = [
        ("ID_INPUT_MOUSE", UDEV_MOUSE),
        ("ID_INPUT_POINTINGSTICK", UDEV_POINTINGSTICK),
        ("ID_INPUT_TOUCHPAD", UDEV_TOUCHPAD),
        ("ID_INPUT_TABLET", UDEV_TABLET),
        ("ID_INPUT_TABLET_PAD", UDEV_TABLET_PAD),
        ("ID_INPUT_JOYSTICK", UDEV_JOYSTICK),
        ("ID_INPUT_KEYBOARD", UDEV_KEYBOARD),
        ("ID_INPUT_KEY", UDEV_KEYBOARD),
    ];
    for (prop, flag) in MAPPINGS {
        if udev_prop(device, prop).is_some() {
            m.udev_type |= flag;
        }
    }
    m.bits |= M_UDEV_TYPE;
}

fn match_fill_dmi_dt(m: &mut Match, dmi: &Option<String>, dt: &Option<String>) {
    if let Some(dmi) = dmi {
        m.dmi = Some(dmi.clone());
        m.bits |= M_DMI;
    }
    if let Some(dt) = dt {
        m.dt = Some(dt.clone());
        m.bits |= M_DT;
    }
}

fn match_new(device: &Device, dmi: &Option<String>, dt: &Option<String>) -> Match {
    let mut m = Match::new();
    match_fill_name(&mut m, device);
    match_fill_uniq(&mut m, device);
    match_fill_bus_vid_pid(&mut m, device);
    match_fill_dmi_dt(&mut m, dmi, dt);
    match_fill_udev_type(&mut m, device);
    m
}

fn quirk_merge_event_codes(q: &Quirks, property: &Property) {
    for p in q.properties.borrow().iter() {
        if p.id != property.id {
            continue;
        }

        // We have a duplicated property, merge in with ours
        let mut pv = p.value.borrow_mut(); // leaf
        let PropertyValue::Tuples(pt) = &mut *pv else {
            unreachable!()
        };
        let PropertyValue::Tuples(src) = &*property.value.borrow() else {
            unreachable!()
        };
        let offset = pt.ntuples;
        let max = pt.tuples.len();
        for j in 0..src.ntuples {
            if offset + j >= max {
                break;
            }
            pt.tuples[offset + j] = src.tuples[j];
            pt.ntuples += 1;
        }
        return;
    }

    // First time we add AttrEventCode: create a new property.
    // Unlike the other properties, this one isn't part of a section, it belongs to the quirks
    let newprop = property_new(property.id, property.type_, property.value.borrow().clone());
    q.properties.borrow_mut().push(newprop);
}

fn quirk_apply_section(ctx: &QuirksContext, q: &Quirks, s: &Section) {
    for p in &s.properties {
        qlog_debug!(
            ctx,
            "property added: {} from {}\n",
            quirk_get_name(p.id).unwrap_or(""),
            s.name
        );

        // All quirks but AttrEventCode and AttrInputProp simply overwrite
        // each other; those two are lists that may partially override
        // each other, so they are merged into one floating property.
        if p.id == Quirk::AttrEventCode || p.id == Quirk::AttrInputProp {
            quirk_merge_event_codes(q, p);
        } else {
            q.properties.borrow_mut().push(p.clone());
        }
    }
}

fn quirk_match_section(ctx: &QuirksContext, q: &Quirks, s: &Section, m: &Match) -> bool {
    let mut matched_flags = 0u32;
    let mut flag = 0x1u32;

    while flag <= M_LAST {
        let prev_matched_flags = matched_flags;
        // section doesn't have this bit set, continue
        if s.match_.bits & flag == 0 {
            flag <<= 1;
            continue;
        }

        // Couldn't fill in this bit for the match, so we
        // do not match on it
        if m.bits & flag == 0 {
            qlog_debug!(
                ctx,
                "{} wants {} but we don't have that\n",
                s.name,
                matchflagname(flag)
            );
            flag <<= 1;
            continue;
        }

        let pat = |a: &Option<String>, b: &Option<String>| {
            fnmatch(a.as_deref().unwrap_or(""), b.as_deref().unwrap_or(""))
        };

        // now check the actual matching bit
        match flag {
            M_NAME => {
                if pat(&s.match_.name, &m.name) {
                    matched_flags |= flag;
                }
            }
            M_UNIQ => {
                if pat(&s.match_.uniq, &m.uniq) {
                    matched_flags |= flag;
                }
            }
            M_BUS => {
                if m.bus == s.match_.bus {
                    matched_flags |= flag;
                }
            }
            M_VID => {
                if m.vendor == s.match_.vendor {
                    matched_flags |= flag;
                }
            }
            M_PID => {
                'outer: for &mi in &m.product {
                    if mi == 0 || matched_flags & flag != 0 {
                        break;
                    }
                    for &si in &s.match_.product {
                        if si == 0 {
                            break;
                        }
                        if mi == si {
                            matched_flags |= flag;
                            continue 'outer;
                        }
                    }
                }
            }
            M_VERSION => {
                if m.version == s.match_.version {
                    matched_flags |= flag;
                }
            }
            M_DMI => {
                if pat(&s.match_.dmi, &m.dmi) {
                    matched_flags |= flag;
                }
            }
            M_DT => {
                if pat(&s.match_.dt, &m.dt) {
                    matched_flags |= flag;
                }
            }
            M_UDEV_TYPE => {
                if s.match_.udev_type & m.udev_type != 0 {
                    matched_flags |= flag;
                }
            }
            _ => std::process::abort(),
        }

        if prev_matched_flags != matched_flags {
            qlog_debug!(ctx, "{} matches for {}\n", s.name, matchflagname(flag));
        }
        flag <<= 1;
    }

    if s.match_.bits == matched_flags {
        qlog_debug!(ctx, "{} is full match\n", s.name);
        quirk_apply_section(ctx, q, s);
    }

    true
}

pub fn quirks_fetch_for_device(
    ctx: Option<&QuirksContext>,
    udev_device: &Device,
) -> Option<Rc<Quirks>> {
    let ctx = ctx?;
    qlog_debug!(
        ctx,
        "{}: fetching quirks\n",
        udev_device.devnode().unwrap_or("(null)")
    );

    let q = Quirks::default();
    let m = match_new(udev_device, &ctx.dmi, &ctx.dt);

    for s in ctx.sections.borrow().iter() {
        quirk_match_section(ctx, &q, s, &m);
    }

    if q.properties.borrow().is_empty() {
        return None;
    }

    Some(Rc::new(q))
}

fn quirk_find_prop(q: &Quirks, which: Quirk) -> Option<Rc<Property>> {
    // Run backwards to only handle the last one assigned
    q.properties
        .borrow()
        .iter()
        .rev()
        .find(|p| p.id == which)
        .cloned()
}

pub fn quirks_has_quirk(q: &Quirks, which: Quirk) -> bool {
    quirk_find_prop(q, which).is_some()
}

pub fn quirks_get_int32(q: &Quirks, which: Quirk) -> Option<i32> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Int);
    match *p.value.borrow() {
        PropertyValue::I(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_uint32(q: &Quirks, which: Quirk) -> Option<u32> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Uint);
    match *p.value.borrow() {
        PropertyValue::U(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_double(q: &Quirks, which: Quirk) -> Option<f64> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Double);
    match *p.value.borrow() {
        PropertyValue::D(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_string(q: &Quirks, which: Quirk) -> Option<String> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::String);
    match &*p.value.borrow() {
        PropertyValue::S(v) => Some(v.clone()),
        _ => None,
    }
}

pub fn quirks_get_bool(q: &Quirks, which: Quirk) -> Option<bool> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Bool);
    match *p.value.borrow() {
        PropertyValue::B(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_dimensions(q: &Quirks, which: Quirk) -> Option<QuirkDimensions> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Dimension);
    match *p.value.borrow() {
        PropertyValue::Dim(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_range(q: &Quirks, which: Quirk) -> Option<QuirkRange> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Range);
    match *p.value.borrow() {
        PropertyValue::Range(v) => Some(v),
        _ => None,
    }
}

pub fn quirks_get_tuples(q: &Quirks, which: Quirk) -> Option<QuirkTuples> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::Tuples);
    match *p.value.borrow() {
        PropertyValue::Tuples(ref v) => Some(**v),
        _ => None,
    }
}

pub fn quirks_get_uint32_array(q: &Quirks, which: Quirk) -> Option<Vec<u32>> {
    let p = quirk_find_prop(q, which)?;
    assert_eq!(p.type_, PropertyType::UintArray);
    match &*p.value.borrow() {
        PropertyValue::Array(v) => Some(v.clone()),
        _ => None,
    }
}

// PORT: upstream's getters start with `if (!q) return false;`. The getters above take `&Quirks` (a reference cannot be
// PORT: NULL), so these variants take the possibly missing `struct quirks *` and return the "not set" result for it;
// PORT: callers that hold an `Option<Rc<Quirks>>` use them instead of unwrapping first.

pub fn quirks_get_int32_opt(q: Option<&Quirks>, which: Quirk) -> Option<i32> {
    quirks_get_int32(q?, which)
}

pub fn quirks_get_uint32_opt(q: Option<&Quirks>, which: Quirk) -> Option<u32> {
    quirks_get_uint32(q?, which)
}

pub fn quirks_get_double_opt(q: Option<&Quirks>, which: Quirk) -> Option<f64> {
    quirks_get_double(q?, which)
}

pub fn quirks_get_string_opt(q: Option<&Quirks>, which: Quirk) -> Option<String> {
    quirks_get_string(q?, which)
}

pub fn quirks_get_bool_opt(q: Option<&Quirks>, which: Quirk) -> Option<bool> {
    quirks_get_bool(q?, which)
}

pub fn quirks_get_dimensions_opt(q: Option<&Quirks>, which: Quirk) -> Option<QuirkDimensions> {
    quirks_get_dimensions(q?, which)
}

pub fn quirks_get_range_opt(q: Option<&Quirks>, which: Quirk) -> Option<QuirkRange> {
    quirks_get_range(q?, which)
}

pub fn quirks_get_tuples_opt(q: Option<&Quirks>, which: Quirk) -> Option<QuirkTuples> {
    quirks_get_tuples(q?, which)
}

pub fn quirks_get_uint32_array_opt(q: Option<&Quirks>, which: Quirk) -> Option<Vec<u32>> {
    quirks_get_uint32_array(q?, which)
}

#[cfg(test)]
mod tests {
    use super::dmi_modalias_freebsd;
    use std::collections::HashMap;

    fn modalias(chassis_type: &str) -> String {
        let vars: HashMap<&str, &str> = HashMap::from([
            ("smbios.bios.vendor", "BV"),
            ("smbios.bios.version", "1.2"),
            ("smbios.bios.reldate", "01/02/2020"),
            ("smbios.system.maker", "SV"),
            ("smbios.system.product", "PN"),
            ("smbios.system.version", "PV"),
            ("smbios.planar.maker", "RV"),
            ("smbios.planar.product", "RN"),
            ("smbios.planar.version", "RVR"),
            ("smbios.chassis.vendor", "CV"),
            ("smbios.chassis.type", chassis_type),
            ("smbios.chassis.version", "CVR"),
        ]);
        dmi_modalias_freebsd(|name| vars.get(name).map(|v| (*v).to_owned()).unwrap_or_default())
    }

    #[test]
    fn dmi_freebsd_modalias_layout() {
        assert_eq!(
            modalias("Laptop"),
            "dmi:bvnBV:bvr1.2:bd01/02/2020:svnSV:pnPN:pvrPV:rvnRV:rnRN:rvrRVR:cvnCV:ct9:cvrCVR:"
        );
    }

    #[test]
    fn dmi_freebsd_chassis_types() {
        for (name, num) in [
            ("Desktop", "ct3"),
            ("Portable", "ct8"),
            ("Laptop", "ct9"),
            ("Notebook", "ct10"),
            ("Tablet", "ct30"),
            ("Convertible", "ct31"),
            ("Detachable", "ct32"),
            ("Other", "ct2"),
            ("", "ct2"),
        ] {
            assert!(modalias(name).contains(&format!(":{num}:")), "{name}");
        }
    }

    #[test]
    fn dmi_freebsd_missing_variables_are_empty() {
        assert_eq!(
            dmi_modalias_freebsd(|_| String::new()),
            "dmi:bvn:bvr:bd:svn:pn:pvr:rvn:rn:rvr:cvn:ct2:cvr:"
        );
    }

    #[test]
    fn dmi_freebsd_asks_for_the_upstream_variables() {
        let mut asked = Vec::new();
        dmi_modalias_freebsd(|name| {
            asked.push(name.to_owned());
            String::new()
        });
        assert_eq!(
            asked,
            [
                "smbios.bios.vendor",
                "smbios.bios.version",
                "smbios.bios.reldate",
                "smbios.system.maker",
                "smbios.system.product",
                "smbios.system.version",
                "smbios.planar.maker",
                "smbios.planar.product",
                "smbios.planar.version",
                "smbios.chassis.vendor",
                "smbios.chassis.type",
                "smbios.chassis.version",
            ]
        );
    }
}
