//! HyperTK, no upstream counterpart: crate root of `hypertk-anim`.
//!
//! Interpolators, animators with explicit time, springs, fling and scrollers
//! for HyperTK, translated from Android (AOSP android17-qpr2-release,
//! Apache-2.0) where the source is local and written from the published
//! description where it is not. The crate knows no clock and no toolkit type:
//! every stateful object takes the current time (`CLOCK_MONOTONIC` as a
//! [`std::time::Duration`]) from its caller, which is `hypertk`'s frame clock
//! in the toolkit and plain numbers in tests.
//!
//! The public interface is fixed in `docs/api/hypertk-anim.md`; the doc
//! comments of this crate's stubs are part of that contract.
//!
//! | module | what | origin |
//! |---|---|---|
//! | [`interpolator`] | [`TimeInterpolator`], [`Interpolator`] and Android's `android.view.animation` interpolators | `frameworks/base/core/java/android/view/animation/*Interpolator.java` (translated) |
//! | [`path`] | [`PathInterpolator`]: cubic and quadratic Béziers, SVG path data, QML Bézier curves | `PathInterpolator.java` (translated); the path flattening is written from its description (Skia's `Path.approximate` is native) |
//! | [`systemui`] | SystemUI's `Interpolators` | `frameworks/libs/systemui/animationlib/.../Interpolators.java` (translated) |
//! | [`material`] | Material 3 easing and duration tokens | the published M3 motion tokens; the curves equal `Interpolators.java`'s |
//! | [`easing`] | the QML easing curves ([`Easing`]) | written from Robert Penner's published easing equations and Qt's documented parameters |
//! | [`animator`] | [`Animator`]: duration, interpolator, start delay, repeat, reverse | written from the documented behaviour of Android's `ValueAnimator` (not local) |
//! | [`spring`] | [`SpringForce`], [`SpringAnimation`], the shell's `step`/`settled` | written from the description of androidx `SpringForce`/`SpringAnimation` (not local); matches hyper-shell's `Modules/Recents/motion.js` |
//! | [`fling`] | [`FlingAnimation`]: Launcher3's drop-target fling | `packages/apps/Launcher3/src/com/android/launcher3/util/FlingAnimation.java` (translated) |
//! | [`scroller`] | [`OverScroller`], [`Scroller`]: Android's spline fling | written from the description and published constants of Android's `OverScroller` and `Scroller` (not local) |
//! | [`resistance`] | Launcher3's resistance curves | `AnimatorControllerWithResistance.java`, `TaskViewDismissTouchController.kt` (translated) |
//! | [`animatable`] | [`Animatable`]: values the toolkit can animate | HyperTK |
//! | [`tween`] | [`Tween`]: a value-to-value motion stepped by explicit time, for programs without the toolkit | HyperTK |
//!
//! Velocity tracking is not here: it is `hypertk_input::velocity`.

#![forbid(unsafe_code)]

pub mod animatable;
pub mod animator;
pub mod easing;
pub mod fling;
pub mod interpolator;
pub mod material;
pub mod path;
pub mod resistance;
pub mod scroller;
pub mod spring;
pub mod systemui;
pub mod tween;

pub use animatable::Animatable;
pub use animator::{Animator, AnimatorFrame, AnimatorState, RepeatCount, RepeatMode};
pub use easing::Easing;
pub use fling::FlingAnimation;
pub use interpolator::{Interpolator, TimeInterpolator};
pub use material::EasingToken;
pub use path::{PathError, PathInterpolator, PathSegment};
pub use scroller::{OverScroller, Scroller};
pub use spring::{SpringAnimation, SpringForce, SpringFrame, SpringState};
pub use systemui::SystemUi;
pub use tween::Tween;
