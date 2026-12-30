//! HyperTK, no upstream counterpart: the typed replies of HyperWM's `j/`
//! requests, field for field as its `crates/compositor/src/ipc/s1/commands.rs`
//! writes them (Rust names in snake case, the JSON names in `serde(rename)`).

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::event::Address;

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Address, D::Error> {
        let text = String::deserialize(deserializer)?;
        Address::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("not an address: {text:?}")))
    }
}

/// A workspace's type (`"normal"`, `"special"`; `Unknown` for `""`, which a
/// monitor without a special workspace has).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceKind {
    #[default]
    Normal,
    Special,
    #[serde(other)]
    Unknown,
}

/// A monitor's or client's workspace: `{address, id?, type, name}`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Default)]
pub struct WorkspaceRef {
    /// The addressable name; empty for none.
    pub address: String,
    /// The number of a numbered workspace.
    #[serde(default)]
    pub id: Option<u32>,
    #[serde(rename = "type")]
    pub kind: WorkspaceKind,
    /// The display name.
    pub name: String,
}

/// `hardwareDetails` of a monitor.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HardwareDetails {
    pub backend: String,
    pub hdr: bool,
    pub chroma: bool,
    pub bt2020: bool,
    pub vrr_capable: bool,
}

/// One entry of `j/monitors` (`j/monitors all` includes disabled ones; a
/// kiosk output is listed either way, after the desktop's monitors).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub width: i32,
    pub height: i32,
    pub physical_width: i32,
    pub physical_height: i32,
    pub refresh_rate: f64,
    pub x: i32,
    pub y: i32,
    pub active_workspace: WorkspaceRef,
    pub special_workspace: WorkspaceRef,
    /// Left, top, right, bottom.
    pub reserved: [i32; 4],
    pub scale: f64,
    pub transform: i32,
    pub focused: bool,
    pub dpms_status: bool,
    pub vrr: bool,
    /// Hex without `0x` (`"0"` for none).
    pub solitary: String,
    pub solitary_blocked_by: Option<Vec<String>>,
    pub actively_tearing: bool,
    pub tearing_blocked_by: Option<Vec<String>>,
    /// Hex without `0x`.
    pub direct_scanout_to: String,
    pub direct_scanout_blocked_by: Option<Vec<String>>,
    pub disabled: bool,
    pub current_format: String,
    /// A monitor id or `"none"`.
    pub mirror_of: String,
    /// `"WIDTHxHEIGHT@RATEHz"`.
    pub available_modes: Vec<String>,
    pub color_management_preset: String,
    pub sdr_brightness: f64,
    pub sdr_saturation: f64,
    pub sdr_min_luminance: f64,
    pub sdr_max_luminance: f64,
    pub hardware_cursors_in_use: bool,
    pub hardware_details: HardwareDetails,
    /// Whether this is a kiosk output: HyperWM writes `"kiosk": true` only for
    /// one (and lists it with and without `all`), the key is absent for every
    /// other monitor. A kiosk output is not part of the desktop, so code that
    /// lists desktop outputs skips it.
    #[serde(default)]
    pub kiosk: bool,
}

/// One entry of `j/workspaces` (and the reply of `j/activeworkspace`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Workspace {
    /// The addressable name: the key of workspaces in events.
    pub address: String,
    #[serde(default)]
    pub id: Option<u32>,
    #[serde(rename = "type")]
    pub kind: WorkspaceKind,
    /// The display name.
    pub name: String,
    /// The monitor's name, `"?"` without one.
    pub monitor: String,
    #[serde(rename = "monitorID")]
    pub monitor_id: Option<i64>,
    pub windows: u32,
    #[serde(rename = "hasfullscreen")]
    pub has_fullscreen: bool,
    #[serde(rename = "lastwindow")]
    pub last_window: Address,
    #[serde(rename = "lastwindowtitle")]
    pub last_window_title: String,
    #[serde(rename = "ispersistent")]
    pub is_persistent: bool,
    #[serde(rename = "tiledLayout")]
    pub tiled_layout: String,
}

/// One entry of `j/clients` (and the reply of `j/activewindow`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub address: Address,
    pub mapped: bool,
    pub hidden: bool,
    pub visible: bool,
    pub accepts_input: bool,
    pub at: [i32; 2],
    pub size: [i32; 2],
    pub workspace: WorkspaceRef,
    pub floating: bool,
    pub monitor: i64,
    pub class: String,
    pub title: String,
    pub initial_class: String,
    pub initial_title: String,
    pub pid: i32,
    pub xwayland: bool,
    pub pinned: bool,
    pub pin_fullscreened: bool,
    /// The compositor's internal fullscreen mode bits.
    pub fullscreen: u8,
    pub fullscreen_client: u8,
    pub fullscreen_handler: String,
    pub allowed_over_fullscreen: bool,
    pub grouped: Vec<Address>,
    pub tags: Vec<String>,
    pub swallowing: Address,
    #[serde(rename = "focusHistoryID")]
    pub focus_history_id: i32,
    pub inhibiting_idle: bool,
    pub xdg_tag: String,
    pub xdg_description: String,
    pub content_type: String,
    pub tearing_hint: bool,
    /// Hex without `0x`.
    pub stable_id: String,
}

/// A layer level: the index in `j/layers`' `levels`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LayerLevel {
    Background = 0,
    Bottom = 1,
    Top = 2,
    Overlay = 3,
}

impl LayerLevel {
    /// The level of a `levels` key of `j/layers` (`0` to `3`).
    pub(crate) fn from_index(index: usize) -> Option<LayerLevel> {
        match index {
            0 => Some(LayerLevel::Background),
            1 => Some(LayerLevel::Bottom),
            2 => Some(LayerLevel::Top),
            3 => Some(LayerLevel::Overlay),
            _ => None,
        }
    }
}

/// A JSON object read in document order (serde_json's own map sorts keys,
/// and the order of monitors in `j/layers` is the compositor's).
struct Ordered<T>(Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Ordered<T>, D::Error> {
        struct OrderedVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for OrderedVisitor<T> {
            type Value = Ordered<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered<T>, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, T>()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }

        deserializer.deserialize_map(OrderedVisitor(PhantomData))
    }
}

/// `{"levels": {"0": [...], ...}}` of one monitor in `j/layers`.
#[derive(Deserialize)]
struct MonitorLayers {
    levels: Ordered<Vec<RawLayer>>,
}

/// One layer as `j/layers` writes it; the geometry is a double on the wire.
#[derive(Deserialize)]
struct RawLayer {
    address: Address,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    alpha: f64,
    namespace: String,
    pid: i32,
}

/// A double geometry value as the nearest integer (saturating).
fn round_i32(value: f64) -> i32 {
    value.round() as i32
}

/// One mapped layer surface, flattened out of `j/layers`
/// (`{MONITOR: {levels: {"0": [...], ...}}}`).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub monitor: String,
    pub level: LayerLevel,
    pub address: Address,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub alpha: f64,
    pub namespace: String,
    pub pid: i32,
}

impl Layer {
    /// Flattens a `j/layers` reply, by monitor in the reply's order, then level.
    pub fn parse_reply(json: &str) -> Result<Vec<Layer>, serde_json::Error> {
        let monitors: Ordered<MonitorLayers> = serde_json::from_str(json)?;
        let mut layers = Vec::new();
        for (monitor, entry) in monitors.0 {
            let mut levels: Vec<(LayerLevel, Vec<RawLayer>)> = entry
                .levels
                .0
                .into_iter()
                .filter_map(|(key, raw)| Some((LayerLevel::from_index(key.parse().ok()?)?, raw)))
                .collect();
            levels.sort_by_key(|(level, _)| *level);
            for (level, raw_layers) in levels {
                for raw in raw_layers {
                    layers.push(Layer {
                        monitor: monitor.clone(),
                        level,
                        address: raw.address,
                        x: round_i32(raw.x),
                        y: round_i32(raw.y),
                        w: round_i32(raw.w),
                        h: round_i32(raw.h),
                        alpha: raw.alpha,
                        namespace: raw.namespace,
                        pid: raw.pid,
                    });
                }
            }
        }
        Ok(layers)
    }
}

/// A pointer device of `j/devices`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mouse {
    pub address: Address,
    pub name: String,
    pub default_speed: f64,
    /// -1 when unset.
    pub scroll_factor: f64,
}

/// A keyboard of `j/devices`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Keyboard {
    pub address: Address,
    pub name: String,
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: String,
    /// `none` on the socket (bare, not JSON) reads as `None`.
    pub active_layout_index: Option<u32>,
    pub active_keymap: String,
    #[serde(rename = "capsLock")]
    pub caps_lock: bool,
    #[serde(rename = "numLock")]
    pub num_lock: bool,
    pub main: bool,
}

/// A device with a name (touch devices, switches, a pad's tablet).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NamedDevice {
    pub address: Address,
    pub name: String,
}

/// An entry of `tablets`: a pad (`type: "tabletPad"`, `belongsTo`), a tablet
/// (`name`) or a tool (`type: "tabletTool"`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TabletDevice {
    pub address: Address,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "belongsTo", default)]
    pub belongs_to: Option<NamedDevice>,
}

/// The reply of `j/devices`.
#[derive(Clone, Debug, PartialEq, Deserialize, Default)]
pub struct Devices {
    pub mice: Vec<Mouse>,
    pub keyboards: Vec<Keyboard>,
    pub tablets: Vec<TabletDevice>,
    pub touch: Vec<NamedDevice>,
    pub switches: Vec<NamedDevice>,
}

impl Devices {
    /// Parses a `j/devices` reply, reading a bare `none` value as `null`.
    pub fn parse_reply(json: &str) -> Result<Devices, serde_json::Error> {
        serde_json::from_str(&replace_bare_words(json))
    }
}

/// One entry of `j/workspacerules`; absent keys are unset rule fields.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRule {
    pub workspace_string: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub monitor: Option<String>,
    #[serde(default)]
    pub default: Option<bool>,
    #[serde(default)]
    pub persistent: Option<bool>,
    /// Top, right, bottom, left.
    #[serde(default)]
    pub gaps_in: Option<[i64; 4]>,
    #[serde(default)]
    pub gaps_out: Option<[i64; 4]>,
    #[serde(default)]
    pub border_size: Option<i64>,
    #[serde(default)]
    pub border: Option<bool>,
    #[serde(default)]
    pub rounding: Option<bool>,
    #[serde(default)]
    pub decorate: Option<bool>,
    #[serde(default)]
    pub shadow: Option<bool>,
    #[serde(default)]
    pub default_name: Option<String>,
    #[serde(default)]
    pub on_created_empty: Option<String>,
}

/// Replaces every bare word outside strings that is not a JSON literal
/// (`none` in `"active_layout_index": none`) by `null`.
fn replace_bare_words(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = json.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c.is_ascii_alphabetic() {
            let mut end = start + c.len_utf8();
            while let Some(&(index, next)) = chars.peek() {
                if !next.is_ascii_alphanumeric() && next != '_' {
                    break;
                }
                end = index + next.len_utf8();
                chars.next();
            }
            let word = &json[start..end];
            out.push_str(if matches!(word, "true" | "false" | "null") {
                word
            } else {
                "null"
            });
        } else {
            out.push(c);
        }
    }
    out
}

/// The value of `j/getoption NAME`, by the key it comes in.
#[derive(Clone, Debug, PartialEq)]
pub enum OptionData {
    Int(i64),
    Bool(bool),
    Float(f64),
    Vec2([f64; 2]),
    Str(String),
    Custom(String),
    Css(String),
    Gradient(String),
    FontWeight(String),
}

/// The reply of `j/getoption NAME`.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionValue {
    pub option: String,
    pub value: OptionData,
    /// Whether the user's configuration set it.
    pub set: bool,
}

impl OptionValue {
    /// Parses a reply; also accepts the unescaped `str` values HyperWM
    /// writes for some string options (the text between the quotes as is).
    pub fn parse_reply(json: &str) -> Result<OptionValue, serde_json::Error> {
        match serde_json::from_str::<RawOption>(json) {
            Ok(raw) => raw.into_value(),
            Err(error) => parse_unescaped_option(json).ok_or(error),
        }
    }

    /// The value as an integer (`Int`, `Bool` as 0/1, `Float` truncated).
    pub fn as_i64(&self) -> Option<i64> {
        match self.value {
            OptionData::Int(value) => Some(value),
            OptionData::Bool(value) => Some(i64::from(value)),
            OptionData::Float(value) => Some(value as i64),
            _ => None,
        }
    }

    /// The value as a float (`Int`, `Float`).
    pub fn as_f64(&self) -> Option<f64> {
        match self.value {
            OptionData::Int(value) => Some(value as f64),
            OptionData::Float(value) => Some(value),
            _ => None,
        }
    }
}

/// `"set"` is `true`/`false` on the wire (a number is accepted too).
fn deserialize_set<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum BoolOrNumber {
        Bool(bool),
        Number(i64),
    }
    Ok(match BoolOrNumber::deserialize(deserializer)? {
        BoolOrNumber::Bool(value) => value,
        BoolOrNumber::Number(value) => value != 0,
    })
}

/// The reply of `j/getoption NAME` as JSON: the option name, one value key
/// named after its type, and `set`.
#[derive(Deserialize)]
struct RawOption {
    option: String,
    #[serde(deserialize_with = "deserialize_set")]
    set: bool,
    int: Option<i64>,
    bool: Option<bool>,
    float: Option<f64>,
    vec2: Option<[f64; 2]>,
    str: Option<String>,
    custom: Option<String>,
    css: Option<String>,
    gradient: Option<String>,
    font_weight: Option<String>,
}

impl RawOption {
    fn into_value(self) -> Result<OptionValue, serde_json::Error> {
        let value = if let Some(value) = self.int {
            OptionData::Int(value)
        } else if let Some(value) = self.bool {
            OptionData::Bool(value)
        } else if let Some(value) = self.float {
            OptionData::Float(value)
        } else if let Some(value) = self.vec2 {
            OptionData::Vec2(value)
        } else if let Some(value) = self.str {
            OptionData::Str(value)
        } else if let Some(value) = self.custom {
            OptionData::Custom(value)
        } else if let Some(value) = self.css {
            OptionData::Css(value)
        } else if let Some(value) = self.gradient {
            OptionData::Gradient(value)
        } else if let Some(value) = self.font_weight {
            OptionData::FontWeight(value)
        } else {
            return Err(serde_json::Error::custom(
                "no value key in the option reply",
            ));
        };
        Ok(OptionValue {
            option: self.option,
            value,
            set: self.set,
        })
    }
}

/// Reads `{"option": "NAME", "str": "VALUE", "set": BOOL }` when VALUE holds
/// quotes, backslashes or newlines that HyperWM did not escape: the value
/// is the text between its opening quote and the last `", "set": `.
fn parse_unescaped_option(text: &str) -> Option<OptionValue> {
    let text = text.trim();
    let body = text.strip_prefix('{')?.strip_suffix('}')?.trim();
    let body = body.strip_prefix("\"option\": \"")?;
    let (option, body) = body.split_once("\", \"")?;
    let (key, body) = body.split_once("\": \"")?;
    let (value, set) = body.rsplit_once("\", \"set\": ")?;
    let set = match set.trim() {
        "true" | "1" => true,
        "false" | "0" => false,
        _ => return None,
    };
    let value = value.to_owned();
    let value = match key {
        "str" => OptionData::Str(value),
        "custom" => OptionData::Custom(value),
        "css" => OptionData::Css(value),
        "gradient" => OptionData::Gradient(value),
        "font_weight" => OptionData::FontWeight(value),
        _ => return None,
    };
    Some(OptionValue {
        option: option.to_owned(),
        value,
        set,
    })
}
