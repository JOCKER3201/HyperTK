// Ported from The Android Open Source Project, android17-qpr2-release
// (Apache-2.0):
//   frameworks/base/core/java/android/view/OrientationEventListener.java
//   (SensorEventListenerImpl.onSensorChanged: the angle)
//
// PORT: the quantisation into four orientations with hysteresis is
//       HyperTK's own rule (the module docs); Android's
//       WindowOrientationListener is not among the sources here.

//! The device orientation from the accelerometer. Owner: svc-hardware.
//!
//! **Angle** ([`device_angle`], `onSensorChanged`): with `X = -x`,
//! `Y = -y`, `Z = -z`, the angle is trusted only when
//! `4 · (X² + Y²) ≥ Z²` (the device is tilted enough from flat); then
//! `orientation = 90 − round(atan2(−Y, X) · 57.29577957855)` normalised to
//! `0..360` (degrees the device is turned clockwise from its natural
//! orientation: 0 natural, 90 left side up, 180 upside down, 270 right side
//! up); else `None` (flat). Java's `Math.round` rounds half up.
//!
//! **Quantisation** ([`OrientationFilter`]): the nearest of 0, 90, 180, 270
//! is adopted when it differs from the current orientation and the angle
//! lies within `45 − HYSTERESIS_DEGREES` (30) degrees of it; the first
//! angle adopts the nearest at once; `None` (flat) keeps the current one.
//! Names as iio-sensor-proxy reports them and HyperDE's README uses them
//! (`normal`, `left-up`, `bottom-up`, `right-up`).

use crate::iio::Acceleration;

/// Degrees of hysteresis on each side of a quadrant's border.
pub const HYSTERESIS_DEGREES: i32 = 15;

/// A screen orientation.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Orientation {
    /// 0°: the natural orientation.
    Normal,
    /// 90°: the left side is up.
    LeftUp,
    /// 180°: upside down.
    BottomUp,
    /// 270°: the right side is up.
    RightUp,
}

impl Orientation {
    /// The angle in degrees (0, 90, 180, 270).
    pub fn degrees(self) -> i32 {
        match self {
            Orientation::Normal => 0,
            Orientation::LeftUp => 90,
            Orientation::BottomUp => 180,
            Orientation::RightUp => 270,
        }
    }

    /// iio-sensor-proxy's name.
    pub fn name(self) -> &'static str {
        match self {
            Orientation::Normal => "normal",
            Orientation::LeftUp => "left-up",
            Orientation::BottomUp => "bottom-up",
            Orientation::RightUp => "right-up",
        }
    }

    /// The `wl_output.transform` (Hyprland's monitor transform) that keeps
    /// the picture upright on a panel whose natural orientation is
    /// `Normal`: 0, 1, 2, 3 for `Normal`, `LeftUp`, `BottomUp`, `RightUp`,
    /// HyperDE's mapping (`ORIENTATION_TRANSFORMS` in its session script,
    /// MIT, which the QML shell's auto-rotation relies on).
    pub fn wl_transform(self) -> u32 {
        match self {
            Orientation::Normal => 0,
            Orientation::LeftUp => 1,
            Orientation::BottomUp => 2,
            Orientation::RightUp => 3,
        }
    }
}

/// `OrientationEventListener`'s angle (module docs).
pub fn device_angle(acceleration: Acceleration) -> Option<i32> {
    // OrientationEventListener works on the sensor values with their sign
    // reversed (X = -values[0], ...).
    let x = -acceleration.x;
    let y = -acceleration.y;
    let z = -acceleration.z;
    let magnitude = x * x + y * y;
    // Flat (or in free fall): the angle in the plane means nothing.
    if magnitude * 4.0 < z * z {
        return None;
    }
    let angle = (-y).atan2(x) * RADIANS_TO_DEGREES;
    // Java's Math.round: halves round up.
    let rounded = (angle + 0.5).floor() as i32;
    Some((90 - rounded).rem_euclid(360))
}

/// `OneEightyOverPi` of `OrientationEventListener`.
const RADIANS_TO_DEGREES: f64 = 57.29577957855;

/// The quantisation with hysteresis (module docs).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct OrientationFilter {
    current: Option<Orientation>,
}

impl OrientationFilter {
    /// A filter without an orientation yet.
    pub fn new() -> OrientationFilter {
        OrientationFilter::default()
    }

    /// The current orientation.
    pub fn current(&self) -> Option<Orientation> {
        self.current
    }

    /// Feeds an angle; returns the new orientation when it changed.
    pub fn update(&mut self, angle: Option<i32>) -> Option<Orientation> {
        let angle = angle?.rem_euclid(360);
        let (nearest, distance) = nearest_orientation(angle);
        match self.current {
            None => {}
            Some(current) if current == nearest => return None,
            Some(_) if distance > 45 - HYSTERESIS_DEGREES => return None,
            Some(_) => {}
        }
        self.current = Some(nearest);
        Some(nearest)
    }
}

/// The orientation whose angle is closest to `angle` (0 to 359) and how far
/// (in degrees) the angle is from it; halfway between two, the larger one.
fn nearest_orientation(angle: i32) -> (Orientation, i32) {
    let orientation = match ((angle + 45) / 90) % 4 {
        0 => Orientation::Normal,
        1 => Orientation::LeftUp,
        2 => Orientation::BottomUp,
        _ => Orientation::RightUp,
    };
    let difference = (angle - orientation.degrees()).abs();
    (orientation, difference.min(360 - difference))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn angle(x: f64, y: f64, z: f64) -> Option<i32> {
        device_angle(Acceleration { x, y, z })
    }

    // The values are computed by hand from OrientationEventListener's
    // onSensorChanged (X = -x, Y = -y, Z = -z; orientation = 90 -
    // round(atan2(-Y, X) in degrees)).
    #[test]
    fn the_angle_follows_android() {
        // Upright: Y = -9.8, atan2(9.8, 0) = 90 degrees, 90 - 90 = 0.
        assert_eq!(angle(0.0, 9.8, 0.0), Some(0));
        // X = -9.8, atan2(0, -9.8) = 180 degrees, 90 - 180 = -90 -> 270.
        assert_eq!(angle(9.8, 0.0, 0.0), Some(270));
        assert_eq!(angle(-9.8, 0.0, 0.0), Some(90));
        assert_eq!(angle(0.0, -9.8, 0.0), Some(180));
        // Flat on a table (either side).
        assert_eq!(angle(0.0, 0.0, 9.8), None);
        assert_eq!(angle(0.0, 0.0, -9.8), None);
        // 4 * 16 = 64 < 81: still too flat; 4 * 25 = 100 >= 81: tilted enough.
        assert_eq!(angle(0.0, 4.0, 9.0), None);
        assert_eq!(angle(0.0, 5.0, 9.0), Some(0));
        // Tilted 45 degrees to the right: X = -7, Y = -7, atan2(7, -7) =
        // 135 degrees, 90 - 135 = -45 -> 315.
        assert_eq!(angle(7.0, 7.0, 0.0), Some(315));
    }

    #[test]
    fn the_filter_quantises_with_hysteresis() {
        let mut filter = OrientationFilter::new();
        assert_eq!(filter.current(), None);
        // The first angle adopts the nearest orientation at once.
        assert_eq!(filter.update(Some(10)), Some(Orientation::Normal));
        // 50 is nearest to 90 but 40 degrees from it (more than 30).
        assert_eq!(filter.update(Some(50)), None);
        assert_eq!(filter.current(), Some(Orientation::Normal));
        // 61 is 29 degrees from 90.
        assert_eq!(filter.update(Some(61)), Some(Orientation::LeftUp));
        // 120 is nearest to 90, the current one.
        assert_eq!(filter.update(Some(120)), None);
        assert_eq!(filter.update(Some(160)), Some(Orientation::BottomUp));
        // Flat: keep what there is.
        assert_eq!(filter.update(None), None);
        assert_eq!(filter.current(), Some(Orientation::BottomUp));
        // 300 is exactly 30 degrees from 270: inside, inclusive.
        assert_eq!(filter.update(Some(300)), Some(Orientation::RightUp));
        // Around the wrap: 350 is 10 from 0.
        assert_eq!(filter.update(Some(350)), Some(Orientation::Normal));
        assert_eq!(filter.update(Some(359)), None);
        assert_eq!(filter.update(Some(1)), None);
    }

    #[test]
    fn the_first_angle_may_be_anywhere() {
        for (angle, want) in [
            (0, Orientation::Normal),
            (44, Orientation::Normal),
            (46, Orientation::LeftUp),
            (200, Orientation::BottomUp),
            (359, Orientation::Normal),
            (-90, Orientation::RightUp),
        ] {
            let mut filter = OrientationFilter::new();
            assert_eq!(filter.update(Some(angle)), Some(want), "{angle}");
        }
    }

    #[test]
    fn the_names_and_transforms_are_hyperdes() {
        let all = [
            Orientation::Normal,
            Orientation::LeftUp,
            Orientation::BottomUp,
            Orientation::RightUp,
        ];
        let names: Vec<&str> = all.iter().map(|orientation| orientation.name()).collect();
        assert_eq!(names, ["normal", "left-up", "bottom-up", "right-up"]);
        let transforms: Vec<u32> = all
            .iter()
            .map(|orientation| orientation.wl_transform())
            .collect();
        assert_eq!(transforms, [0, 1, 2, 3]);
        let degrees: Vec<i32> = all
            .iter()
            .map(|orientation| orientation.degrees())
            .collect();
        assert_eq!(degrees, [0, 90, 180, 270]);
    }
}
