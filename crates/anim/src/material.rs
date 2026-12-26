//! HyperTK, no upstream counterpart: Material 3 motion tokens.
//!
//! The duration tokens are the published Material 3 values
//! (`md.sys.motion.duration.*`); the easing tokens' curves are those of
//! SystemUI's `Interpolators.java` (AOSP android17-qpr2-release,
//! `frameworks/libs/systemui/animationlib`), which implements the same
//! tokens: standard (0.2, 0, 0, 1), standard accelerate (0.3, 0, 1, 1),
//! standard decelerate (0, 0, 0, 1), emphasized (the two-segment path of
//! `Interpolators.EMPHASIZED`), emphasized accelerate (0.3, 0, 0.8, 0.15),
//! emphasized decelerate (0.05, 0.7, 0.1, 1), legacy (0.4, 0, 0.2, 1),
//! legacy accelerate (0.4, 0, 1, 1), legacy decelerate (0, 0, 0.2, 1).

use std::time::Duration;

use crate::interpolator::Interpolator;
use crate::systemui::SystemUi;

/// `md.sys.motion.duration.short1`.
pub const DURATION_SHORT1: Duration = Duration::from_millis(50);
/// `md.sys.motion.duration.short2`.
pub const DURATION_SHORT2: Duration = Duration::from_millis(100);
/// `md.sys.motion.duration.short3`.
pub const DURATION_SHORT3: Duration = Duration::from_millis(150);
/// `md.sys.motion.duration.short4`.
pub const DURATION_SHORT4: Duration = Duration::from_millis(200);
/// `md.sys.motion.duration.medium1`.
pub const DURATION_MEDIUM1: Duration = Duration::from_millis(250);
/// `md.sys.motion.duration.medium2`.
pub const DURATION_MEDIUM2: Duration = Duration::from_millis(300);
/// `md.sys.motion.duration.medium3`.
pub const DURATION_MEDIUM3: Duration = Duration::from_millis(350);
/// `md.sys.motion.duration.medium4`.
pub const DURATION_MEDIUM4: Duration = Duration::from_millis(400);
/// `md.sys.motion.duration.long1`.
pub const DURATION_LONG1: Duration = Duration::from_millis(450);
/// `md.sys.motion.duration.long2`.
pub const DURATION_LONG2: Duration = Duration::from_millis(500);
/// `md.sys.motion.duration.long3`.
pub const DURATION_LONG3: Duration = Duration::from_millis(550);
/// `md.sys.motion.duration.long4`.
pub const DURATION_LONG4: Duration = Duration::from_millis(600);
/// `md.sys.motion.duration.extra-long1`.
pub const DURATION_EXTRA_LONG1: Duration = Duration::from_millis(700);
/// `md.sys.motion.duration.extra-long2`.
pub const DURATION_EXTRA_LONG2: Duration = Duration::from_millis(800);
/// `md.sys.motion.duration.extra-long3`.
pub const DURATION_EXTRA_LONG3: Duration = Duration::from_millis(900);
/// `md.sys.motion.duration.extra-long4`.
pub const DURATION_EXTRA_LONG4: Duration = Duration::from_millis(1000);

/// A Material 3 easing token (`md.sys.motion.easing.*`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EasingToken {
    /// `linear`.
    Linear,
    /// `standard`.
    Standard,
    /// `standard.accelerate`.
    StandardAccelerate,
    /// `standard.decelerate`.
    StandardDecelerate,
    /// `emphasized`.
    Emphasized,
    /// `emphasized.accelerate`.
    EmphasizedAccelerate,
    /// `emphasized.decelerate`.
    EmphasizedDecelerate,
    /// `legacy`.
    Legacy,
    /// `legacy.accelerate`.
    LegacyAccelerate,
    /// `legacy.decelerate`.
    LegacyDecelerate,
}

impl EasingToken {
    /// The token's curve (equal to the matching `SystemUi` interpolator).
    pub fn interpolator(self) -> Interpolator {
        match self {
            EasingToken::Linear => SystemUi::Linear.interpolator(),
            EasingToken::Standard => SystemUi::Standard.interpolator(),
            EasingToken::StandardAccelerate => SystemUi::StandardAccelerate.interpolator(),
            EasingToken::StandardDecelerate => SystemUi::StandardDecelerate.interpolator(),
            EasingToken::Emphasized => SystemUi::Emphasized.interpolator(),
            EasingToken::EmphasizedAccelerate => SystemUi::EmphasizedAccelerate.interpolator(),
            EasingToken::EmphasizedDecelerate => SystemUi::EmphasizedDecelerate.interpolator(),
            EasingToken::Legacy => SystemUi::Legacy.interpolator(),
            EasingToken::LegacyAccelerate => SystemUi::LegacyAccelerate.interpolator(),
            EasingToken::LegacyDecelerate => SystemUi::LegacyDecelerate.interpolator(),
        }
    }
}

impl From<EasingToken> for Interpolator {
    fn from(token: EasingToken) -> Interpolator {
        token.interpolator()
    }
}
