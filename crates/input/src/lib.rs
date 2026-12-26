//! Wayland seat, device classes, Android-style dispatch and gesture detectors for HyperTK.
//!
//! HyperTK, no upstream counterpart (this file). Android's framework code
//! (AOSP android17-qpr2-release, Apache-2.0) is translated where HyperTK
//! follows it: `ViewGroup.dispatchTouchEvent` ([`dispatch`]),
//! `ViewConfiguration` ([`config`]), `GestureDetector` and
//! `ScaleGestureDetector` ([`detectors`]); those files carry their origin
//! headers. [`velocity`] implements Android's `VelocityTracker` strategies
//! from their description (the native source is not in the local AOSP
//! trees). [`config`], [`detectors`] and [`velocity`] live in
//! `hypertk-gestures` and are re-exported here. The public interface is
//! fixed in docs/API.md, section 10.
//!
//! The [`Seat`] turns `wl_pointer`, `wl_keyboard`, `wl_touch`,
//! `zwp_tablet_tool_v2` and `zwp_pointer_gestures_v1` into [`InputEvent`]s
//! with a [`DeviceClass`] (mouse and touchpad told apart by `axis_source`).
//! Keyboard events carry evdev keycodes, modifier masks, the keysym and the
//! text from HyperWM's libxkbcommon port (`hyperwm-xkb`), with compose
//! sequences from the locale's compose table. [`Clipboard`] holds the
//! clipboard and the primary selection. `!Send`.

#![forbid(unsafe_code)]

// Batch 2 (tk-text): keyboard text through hyperwm-xkb (keymap, state,
// keysyms, compose) and the clipboard; docs/API.md section 10.2.
pub mod clipboard;
pub mod dispatch;
mod events;
pub mod keys;
mod seat;

// Fleet 3: the velocity tracker, the gesture detectors and
// `ViewConfiguration` moved to `hypertk-gestures` (with the motion types in
// `events`); they are re-exported under their old paths.
pub use hypertk_gestures::{config, detectors, velocity};

pub use clipboard::{
    Clipboard, MAX_TRANSFER, SelectionData, SelectionKind, TEXT_MIME_TYPES, Transfer,
};
pub use config::ViewConfiguration;
pub use events::{
    Button, Buttons, DeviceClass, DeviceSet, GestureEvent, InputEvent, KeyEvent, KeyState,
    Modifiers, MotionAction, MotionEvent, PointerCoords, Scroll, ScrollSource,
};
pub use keys::{KeyStroke, Keymap, Keysym};
pub use seat::{CursorShape, RepeatInfo, Seat, SeatCapabilities};
