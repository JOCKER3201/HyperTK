// Ported from libinput 1.31.3 (MIT):
//   test/litest-int.h (struct litest_test_device, struct litest_device_interface)
//   test/litest.h (enum litest_device_type, the LITEST_* feature bits)
// See LICENSES/libinput-MIT.txt.
//
// PORT: function pointers take a `&LitestDevice` (the C `struct litest_device *`), the `-1` terminated
// PORT: arrays are slices, the `LITEST_AUTO_ASSIGN` marker is [`AUTO`] and `.private` is a boxed `dyn Any`.

//! The data model of a litest device definition.

use super::litest::LitestDevice;
pub use hypertk_evdev::InputId;

/// `LITEST_AUTO_ASSIGN`: the framework replaces this value (x, y, tracking id, slot, ...).
pub const AUTO: i32 = i32::MIN;

/// `LITEST_BTN_TOOL_AUTO`: the `BTN_TOOL_*` code of the current tool (`KEY_MAX << 1`).
pub const LITEST_BTN_TOOL_AUTO: u16 = hypertk_evdev::KEY_MAX << 1;

/// `LITEST_ANY`
pub const LITEST_ANY: u64 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceType {
    AcerHawaiiTouchpad,
    GenericUsbcomboTouchpad,
    Aiptek,
    Alps3fg,
    AlpsDualpoint,
    AlpsSemiMt,
    Appletouch,
    AtmelHover,
    Bcm5974,
    ElantechTouchpad,
    GenericPressurepad,
    MagicTrackpad,
    SynapticsClickpadX220,
    SynapticsHoverSemiMt,
    SynapticsI2c,
    SynapticsPhantomclicks,
    SynapticsPressurepad,
    SynapticsRmi4,
    SynapticsTopbuttonpad,
    SynapticsTouchpad,
    TouchpadPalmpressureZero,
    WacomIntuos5Finger,
    CalibratedTouchscreen,
    GenericMultitouchScreen,
    GenericSingletouch,
    MsSurfaceCover,
    MultitouchFuzzScreen,
    Nexus4TouchScreen,
    ProtocolAScreen,
    TouchscreenInvalidRange,
    TouchscreenMtToolType,
    WacomIsdv4E6Finger,
    Mouse,
    MousePs2,
    Keyboard,
    Trackpoint,
    AbsinfoOverride,
    AcerHawaiiKeyboard,
    GenericUsbcomboKeyboard,
    AnkerMouseKbd,
    AppleKeyboard,
    CyborgRat,
    HpWmiHotkeys,
    IgnoredMouse,
    KeyboardAllCodes,
    KeyboardBlackwidow,
    KeyboardBladeStealth,
    KeyboardBladeStealthVideoswitch,
    KeyboardLogitechMediaKeyboardElite,
    KeyboardQuirked,
    LenovoScrollpoint,
    LogitechTrackball,
    Magicmouse,
    MouseFormatString,
    MouseGladius,
    MouseLowDpi,
    MouseRoccat,
    MouseVirtual,
    MouseWheelClickAngle,
    MouseWheelClickCount,
    MouseWheelTilt,
    MouseWheelHiresDisabled,
    MsNanoTransceiverMouse,
    SonyVaioKeys,
    SynapticsTrackpointButtons,
    ThinkpadExtrabuttons,
    VmwareVirtmouse,
    WheelOnly,
    XenVirtualPointer,
    LidSwitch,
    LidSwitchSurface3,
    KeypadSlideSwitch,
    TabletModeUnreliable,
    DellCanvasTotem,
    DellCanvasTotemTouch,
    GpioKeys,
    Yubikey,
    ElanTablet,
    HuionTablet,
    HuionQ620mDial,
    PloopyPavonisStylus,
    QemuTablet,
    TabletDoubledialPad,
    TabletRelDialPad,
    UclogicTablet,
    WacomBamboo16fgPen,
    WacomBamboo2fgFinger,
    WacomBamboo2fgPad,
    WacomBamboo2fgPen,
    WacomCalibratedTabletPen,
    WacomCintiq12wxPen,
    WacomCintiq13hdtFinger,
    WacomCintiq13hdtPad,
    WacomCintiq13hdtPen,
    WacomCintiq24hdtPad,
    WacomCintiq24hdPen,
    WacomCintiqPro16Finger,
    WacomCintiqPro16Pad,
    WacomCintiqPro16Pen,
    WacomEkr,
    WacomHid4800Pen,
    WacomIntuos3Pad,
    WacomIntuos5Pad,
    WacomIntuos5Pen,
    WacomIsdv44200Pen,
    WacomIsdv4524cPen,
    WacomIsdv4E6Pen,
    WacomMobilestudioPro16Pad,
    Waltop,
}

pub const LITEST_TOUCHPAD: u64 = 1 << 0;
pub const LITEST_CLICKPAD: u64 = 1 << 1;
pub const LITEST_BUTTON: u64 = 1 << 2;
pub const LITEST_KEYS: u64 = 1 << 3;
pub const LITEST_RELATIVE: u64 = 1 << 4;
pub const LITEST_WHEEL: u64 = 1 << 5;
pub const LITEST_TOUCH: u64 = 1 << 6;
pub const LITEST_SINGLE_TOUCH: u64 = 1 << 7;
pub const LITEST_APPLE_CLICKPAD: u64 = 1 << 8;
pub const LITEST_TOPBUTTONPAD: u64 = 1 << 9;
pub const LITEST_SEMI_MT: u64 = 1 << 10;
pub const LITEST_POINTINGSTICK: u64 = 1 << 11;
pub const LITEST_FAKE_MT: u64 = 1 << 12;
pub const LITEST_ABSOLUTE: u64 = 1 << 13;
pub const LITEST_PROTOCOL_A: u64 = 1 << 14;
pub const LITEST_HOVER: u64 = 1 << 15;
pub const LITEST_ELLIPSE: u64 = 1 << 16;
pub const LITEST_TABLET: u64 = 1 << 17;
pub const LITEST_DISTANCE: u64 = 1 << 18;
pub const LITEST_TOOL_SERIAL: u64 = 1 << 19;
pub const LITEST_TILT: u64 = 1 << 20;
pub const LITEST_TABLET_PAD: u64 = 1 << 21;
pub const LITEST_RING: u64 = 1 << 22;
pub const LITEST_STRIP: u64 = 1 << 23;
pub const LITEST_TRACKBALL: u64 = 1 << 24;
pub const LITEST_LEDS: u64 = 1 << 25;
pub const LITEST_SWITCH: u64 = 1 << 26;
pub const LITEST_IGNORED: u64 = 1 << 27;
pub const LITEST_NO_DEBOUNCE: u64 = 1 << 28;
pub const LITEST_TOOL_MOUSE: u64 = 1 << 29;
pub const LITEST_DIRECT: u64 = 1 << 30;
pub const LITEST_TOTEM: u64 = 1 << 31;
pub const LITEST_FORCED_PROXOUT: u64 = 1 << 32;
pub const LITEST_PRECALIBRATED: u64 = 1 << 33;
pub const LITEST_DIAL: u64 = 1 << 34;

/// `struct input_event` as used by the device event templates.
#[derive(Clone, Copy, Debug)]
pub struct EventTemplate {
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

impl EventTemplate {
    pub const fn new(type_: u16, code: u16, value: i32) -> Self {
        Self { type_, code, value }
    }
}

/// `struct axis_replacement`
#[derive(Clone, Copy, Debug)]
pub struct AxisReplacement {
    pub evcode: u16,
    pub value: f64,
}

/// One `struct input_absinfo` entry of a device's `absinfo` list (`value` is `code` here).
#[derive(Clone, Copy, Debug)]
pub struct AbsDef {
    pub code: u16,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

pub type TouchDownFn = fn(&LitestDevice, u32, f64, f64) -> bool;
pub type TouchUpFn = fn(&LitestDevice, u32) -> bool;
pub type TabletProximityInFn =
    fn(&LitestDevice, u16, &mut f64, &mut f64, Option<&[AxisReplacement]>) -> bool;
pub type TabletProximityOutFn = fn(&LitestDevice, u16) -> bool;
pub type TabletPositionFn =
    fn(&LitestDevice, &mut f64, &mut f64, Option<&[AxisReplacement]>) -> bool;
pub type CreateFn = fn(&LitestDevice) -> bool;
pub type EventsFn = fn() -> Vec<(u16, u16)>;

/// `struct litest_device_interface` (the per-device `min`, `max` and `tool_type` live on the device).
pub struct Interface {
    pub touch_down: Option<TouchDownFn>,
    pub touch_move: Option<TouchDownFn>,
    pub touch_up: Option<TouchUpFn>,
    /// `get_axis_default`: `Some(value)` for a code the device has a default for, `Some(AUTO)` for a code the C
    /// function accepts without assigning a value (the event is not sent), `None` for the error return (nonzero),
    /// which aborts the test.
    pub get_axis_default: Option<fn(u16) -> Option<i32>>,
    pub touch_down_events: &'static [EventTemplate],
    pub touch_move_events: &'static [EventTemplate],
    /// `None` is a NULL `touch_up_events`: litest sends its default sequence.
    pub touch_up_events: Option<&'static [EventTemplate]>,
    pub tablet_proximity_in_events: &'static [EventTemplate],
    pub tablet_proximity_out_events: &'static [EventTemplate],
    pub tablet_motion_events: &'static [EventTemplate],
    pub tablet_proximity_in: Option<TabletProximityInFn>,
    pub tablet_proximity_out: Option<TabletProximityOutFn>,
    pub tablet_tip_down: Option<TabletPositionFn>,
    pub tablet_tip_up: Option<TabletPositionFn>,
    pub tablet_motion: Option<TabletPositionFn>,
    pub pad_ring_start_events: &'static [EventTemplate],
    pub pad_ring_change_events: &'static [EventTemplate],
    pub pad_ring_end_events: &'static [EventTemplate],
    pub pad_dial_start_events: &'static [EventTemplate],
    pub pad_dial_change_events: &'static [EventTemplate],
    pub pad_dial_end_events: &'static [EventTemplate],
    pub pad_strip_start_events: &'static [EventTemplate],
    pub pad_strip_change_events: &'static [EventTemplate],
    pub pad_strip_end_events: &'static [EventTemplate],
}

impl Interface {
    /// An interface with nothing set, for `..Interface::NONE`.
    pub const NONE: Interface = Interface {
        touch_down: None,
        touch_move: None,
        touch_up: None,
        get_axis_default: None,
        touch_down_events: &[],
        touch_move_events: &[],
        touch_up_events: None,
        tablet_proximity_in_events: &[],
        tablet_proximity_out_events: &[],
        tablet_motion_events: &[],
        tablet_proximity_in: None,
        tablet_proximity_out: None,
        tablet_tip_down: None,
        tablet_tip_up: None,
        tablet_motion: None,
        pad_ring_start_events: &[],
        pad_ring_change_events: &[],
        pad_ring_end_events: &[],
        pad_dial_start_events: &[],
        pad_dial_change_events: &[],
        pad_dial_end_events: &[],
        pad_strip_start_events: &[],
        pad_strip_change_events: &[],
        pad_strip_end_events: &[],
    };
}

/// `struct litest_test_device`
pub struct DeviceDef {
    pub type_: DeviceType,
    pub shortname: &'static str,
    pub features: u64,
    pub interface: Option<&'static Interface>,
    /// `create`: called once the device object exists; every upstream user returns true.
    pub create: Option<CreateFn>,
    pub name: &'static str,
    pub id: InputId,
    /// `(type, code)` pairs; the type `INPUT_PROP_MAX` enables the property `code`.
    pub events: &'static [(u16, u16)],
    pub absinfo: &'static [AbsDef],
    pub quirk_file: Option<&'static str>,
    pub udev_properties: &'static [(&'static str, &'static str)],
    /// Builds the event list at runtime (the `all codes` keyboard); replaces `events`.
    pub events_fn: Option<EventsFn>,
}

/// Looks a definition up by type (`litest_create`'s search of the global device list).
pub fn find(which: DeviceType) -> &'static DeviceDef {
    super::devices::ALL
        .iter()
        .find(|d| d.type_ == which)
        .unwrap_or_else(|| panic!("Invalid device type {which:?}"))
}
