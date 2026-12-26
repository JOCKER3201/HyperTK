// Ported from libinput 1.31.3 (MIT):
//   src/libinput-feature.h
// See LICENSES/libinput-MIT.txt.

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibinputFeature {
    ButtonDebouncing = 1,
    WheelDebouncing,
    TouchpadJumpDetection,
    TouchpadHysteresis,
    TouchpadPalmDetection,
}

/// `_LIBINPUT_N_FEATURES`
pub const LIBINPUT_N_FEATURES: u32 = 6;
