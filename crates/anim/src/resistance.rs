// Translated from AOSP android17-qpr2-release (Apache-2.0):
//   packages/apps/Launcher3/quickstep/src/com/android/quickstep/util/AnimatorControllerWithResistance.java
//   packages/apps/Launcher3/quickstep/src/com/android/launcher3/uioverrides/touchcontrollers/TaskViewDismissTouchController.kt
//   packages/apps/Launcher3/src/com/android/launcher3/Utilities.java (getProgress, mapToRange, boundToRange)
// See LICENSE (Apache-2.0) and NOTICE.
//
// PORT: the animation controllers and views are the caller's; only the
//   curves and their parameters are here. `updateTrackpadGestureOverviewTransition()`
//   is a flag the caller passes (`damping_multiplier` 1 when it is off).

//! Launcher3's resistance curves, as hyper-shell uses them (the overview
//! past its target, a card dragged below its place).

use crate::interpolator::{Interpolator, TimeInterpolator};

/// `task_dismiss_max_undershoot` (dp).
pub const TASK_DISMISS_MAX_UNDERSHOOT_DP: f32 = 25.0;

/// `RecentsResistanceParams`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RecentsResistance {
    /// `FROM_APP(0.75f, 0.5f, 1f, false, 1f)`.
    FromApp,
    /// `FROM_APP_TABLET(1f, 0.7f, 1f, true, 1f)`.
    FromAppTablet,
    /// `FROM_APP_TRACKPAD(1f, 0.95f, 0f, true, 0.03f)`.
    FromAppTrackpad,
    /// `FROM_OVERVIEW(1f, 0.75f, 0.5f, false, 1f)`.
    FromOverview,
    /// `FROM_OVERVIEW_DESKTOP(1f, 0.95f, 0.15f, false, 1f)`.
    FromOverviewDesktop,
    /// `FROM_HOME(1f, 0.85f, 0.5f, false, 1f)`.
    FromHome,
}

/// The fields of a `RecentsResistanceParams` value.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ResistanceParams {
    /// `scaleStartResist`.
    pub scale_start_resist: f32,
    /// `scaleMaxResist`.
    pub scale_max_resist: f32,
    /// `translationFactor`.
    pub translation_factor: f32,
    /// `stopScalingAtTop`.
    pub stop_scaling_at_top: bool,
    /// `dampingMultiplier`.
    pub damping_multiplier: f32,
}

impl RecentsResistance {
    /// The parameters of the enum constant.
    pub fn params(self) -> ResistanceParams {
        let (
            scale_start_resist,
            scale_max_resist,
            translation_factor,
            stop_scaling_at_top,
            damping_multiplier,
        ) = match self {
            RecentsResistance::FromApp => (0.75, 0.5, 1.0, false, 1.0),
            RecentsResistance::FromAppTablet => (1.0, 0.7, 1.0, true, 1.0),
            RecentsResistance::FromAppTrackpad => (1.0, 0.95, 0.0, true, 0.03),
            RecentsResistance::FromOverview => (1.0, 0.75, 0.5, false, 1.0),
            RecentsResistance::FromOverviewDesktop => (1.0, 0.95, 0.15, false, 1.0),
            RecentsResistance::FromHome => (1.0, 0.85, 0.5, false, 1.0),
        };
        ResistanceParams {
            scale_start_resist,
            scale_max_resist,
            translation_factor,
            stop_scaling_at_top,
            damping_multiplier,
        }
    }
}

/// `setProgress`'s resistance progress: 0 up to progress 1, then
/// `getProgress(progress, 1, max_progress) × damping_multiplier`; 0 when
/// `max_progress <= 1`.
pub fn resist_progress(progress: f32, max_progress: f32, damping_multiplier: f32) -> f32 {
    if max_progress <= 1.0 {
        return 0.0;
    }
    if progress <= 1.0 {
        0.0
    } else {
        get_progress(progress, 1.0, max_progress) * damping_multiplier
    }
}

/// The scale interpolator of `createRecentsResistanceAnim`: identity up to
/// `start_resist`, `max_resist` from `stop_resist` on, and between them
/// `start_resist + DECELERATE(getProgress(t, start_resist, stop_resist)) ×
/// (max_resist − start_resist)`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ScaleResistance {
    /// `startResist` (a progress of the scale animation).
    pub start_resist: f32,
    /// `maxResist`.
    pub max_resist: f32,
    /// `stopResist`.
    pub stop_resist: f32,
}

impl ScaleResistance {
    /// `createRecentsResistanceAnim`'s computation: `start_scale` and
    /// `end_scale` (the unresisted scale at the end of the drag) give
    /// `startResist = getProgress(scale_start_resist, start_scale,
    /// end_scale)` and `maxResist = getProgress(scale_max_resist, ...)`;
    /// `stop_resist` is `1 − start_rect_top / end_rect_top` when the params
    /// stop scaling at the top, else 1 (the caller computes it).
    pub fn new(
        params: ResistanceParams,
        start_scale: f32,
        end_scale: f32,
        stop_resist: f32,
    ) -> ScaleResistance {
        ScaleResistance {
            start_resist: get_progress(params.scale_start_resist, start_scale, end_scale),
            max_resist: get_progress(params.scale_max_resist, start_scale, end_scale),
            stop_resist,
        }
    }
}

impl TimeInterpolator for ScaleResistance {
    fn get_interpolation(&self, input: f32) -> f32 {
        if input <= self.start_resist {
            return input;
        }
        if input >= self.stop_resist {
            return self.max_resist;
        }
        let resist_progress = get_progress(input, self.start_resist, self.stop_resist);
        let resist_progress = Interpolator::decelerate().interpolate(resist_progress);
        self.start_resist + resist_progress * (self.max_resist - self.start_resist)
    }
}

/// `TaskViewDismissTouchController.getBoundedDisplacement`:
/// `mapToRange(displacement, 0, dismiss_length, 0, max_displacement,
/// DECELERATE)` (the card's undershoot below its place uses
/// `max_displacement` = [`TASK_DISMISS_MAX_UNDERSHOOT_DP`] × px per dp).
pub fn bounded_displacement(displacement: f32, dismiss_length: f32, max_displacement: f32) -> f32 {
    map_to_range(
        displacement,
        0.0,
        dismiss_length,
        0.0,
        max_displacement,
        &Interpolator::decelerate(),
    )
}

/// `Utilities.getProgress(current, min, max)`: `|current − min| / |max − min|`.
pub fn get_progress(current: f32, min: f32, max: f32) -> f32 {
    (current - min).abs() / (max - min).abs()
}

/// `Utilities.mapToRange(value, min, max, toMin, toMax, interpolator)`.
pub fn map_to_range(
    value: f32,
    min: f32,
    max: f32,
    to_min: f32,
    to_max: f32,
    interpolator: &dyn TimeInterpolator,
) -> f32 {
    if min == max || to_min == to_max {
        log::error!("map_to_range: range has 0 length");
        return to_min;
    }
    let progress = get_progress(value, min, max);
    map_range(interpolator.get_interpolation(progress), to_min, to_max)
}

/// `Utilities.mapRange(value, min, max)`.
fn map_range(value: f32, min: f32, max: f32) -> f32 {
    min + (value * (max - min))
}

/// `Utilities.boundToRange(value, lowerBound, upperBound)`.
pub fn bound_to_range(value: f32, lower: f32, upper: f32) -> f32 {
    lower.max(value.min(upper))
}
