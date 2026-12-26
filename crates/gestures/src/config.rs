// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   frameworks/base/core/java/android/view/ViewConfiguration.java
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: only the constants of touch interaction, as public fields scaled by
//   the caller's px-per-dp factor (Android scales them by the display
//   density and reads overrides from resources and settings; HyperTK has
//   neither).
// PORT: `pointer_slop` is HyperTK's (Android uses the touch slop for mice).
// PORT: moved here from hypertk-input in fleet 3 (hypertk-input re-exports
//   this module).

//! Android's `ViewConfiguration`: the distances and times of touch
//! interaction.

use std::time::Duration;

/// `TAP_TIMEOUT` (ms).
const TAP_TIMEOUT: u64 = 100;
/// `DOUBLE_TAP_TIMEOUT` (ms).
const DOUBLE_TAP_TIMEOUT: u64 = 300;
/// `DOUBLE_TAP_MIN_TIME` (ms).
const DOUBLE_TAP_MIN_TIME: u64 = 40;
/// `DEFAULT_LONG_PRESS_TIMEOUT` (ms).
const DEFAULT_LONG_PRESS_TIMEOUT: u64 = 400;
/// `TOUCH_SLOP` (dp).
const TOUCH_SLOP: f32 = 8.0;
/// `DOUBLE_TAP_TOUCH_SLOP = TOUCH_SLOP` (dp).
const DOUBLE_TAP_TOUCH_SLOP: f32 = TOUCH_SLOP;
/// `PAGING_TOUCH_SLOP = TOUCH_SLOP * 2` (dp).
const PAGING_TOUCH_SLOP: f32 = TOUCH_SLOP * 2.0;
/// `DOUBLE_TAP_SLOP` (dp).
const DOUBLE_TAP_SLOP: f32 = 100.0;
/// `MINIMUM_FLING_VELOCITY` (dp/s).
const MINIMUM_FLING_VELOCITY: f32 = 50.0;
/// `MAXIMUM_FLING_VELOCITY` (dp/s).
const MAXIMUM_FLING_VELOCITY: f32 = 8000.0;

/// Distances and times of touch interaction, scaled to the screen
/// (Android's `ViewConfiguration`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ViewConfiguration {
    /// Movement before a touch becomes a drag (`TOUCH_SLOP` 8 dp).
    pub touch_slop: f32,
    /// Movement before a mouse or touchpad press becomes a drag. Android
    /// uses the touch slop for mice too, so it equals `touch_slop` unless the
    /// toolkit lowers it.
    pub pointer_slop: f32,
    /// Paging slop (`2 × TOUCH_SLOP`).
    pub paging_touch_slop: f32,
    /// Distance between two taps of a double tap (`DOUBLE_TAP_SLOP` 100 dp).
    pub double_tap_slop: f32,
    /// Movement allowed during the first tap of a double tap
    /// (`DOUBLE_TAP_TOUCH_SLOP` = `TOUCH_SLOP`).
    pub double_tap_touch_slop: f32,
    /// Slowest fling (`MINIMUM_FLING_VELOCITY` 50 dp/s).
    pub minimum_fling_velocity: f32,
    /// Fastest fling (`MAXIMUM_FLING_VELOCITY` 8000 dp/s).
    pub maximum_fling_velocity: f32,
    /// Time before a press is a tap rather than a scroll start
    /// (`TAP_TIMEOUT` 100 ms).
    pub tap_timeout: Duration,
    /// Long press (`DEFAULT_LONG_PRESS_TIMEOUT` 400 ms).
    pub long_press_timeout: Duration,
    /// Most time between two taps of a double tap (`DOUBLE_TAP_TIMEOUT`
    /// 300 ms).
    pub double_tap_timeout: Duration,
    /// Least time between two taps (`DOUBLE_TAP_MIN_TIME` 40 ms).
    pub double_tap_min_time: Duration,
}

impl ViewConfiguration {
    /// The values for a screen with `px_per_dp` logical pixels per dp (1.0
    /// for the shell's logical pixels; the toolkit passes its dp factor).
    pub fn new(px_per_dp: f32) -> ViewConfiguration {
        let touch_slop = TOUCH_SLOP * px_per_dp;
        ViewConfiguration {
            touch_slop,
            pointer_slop: touch_slop,
            paging_touch_slop: PAGING_TOUCH_SLOP * px_per_dp,
            double_tap_slop: DOUBLE_TAP_SLOP * px_per_dp,
            double_tap_touch_slop: DOUBLE_TAP_TOUCH_SLOP * px_per_dp,
            minimum_fling_velocity: MINIMUM_FLING_VELOCITY * px_per_dp,
            maximum_fling_velocity: MAXIMUM_FLING_VELOCITY * px_per_dp,
            tap_timeout: Duration::from_millis(TAP_TIMEOUT),
            long_press_timeout: Duration::from_millis(DEFAULT_LONG_PRESS_TIMEOUT),
            double_tap_timeout: Duration::from_millis(DOUBLE_TAP_TIMEOUT),
            double_tap_min_time: Duration::from_millis(DOUBLE_TAP_MIN_TIME),
        }
    }

    /// The drag slop for a device: the touch slop for touch screens and
    /// styluses, the pointer slop for mice and touchpads.
    pub fn slop_for(&self, device: crate::motion::DeviceClass) -> f32 {
        if crate::motion::DeviceSet::TOUCH.contains(device) {
            self.touch_slop
        } else {
            self.pointer_slop
        }
    }
}

impl Default for ViewConfiguration {
    /// The values at 1 logical pixel per dp.
    fn default() -> Self {
        ViewConfiguration::new(1.0)
    }
}
