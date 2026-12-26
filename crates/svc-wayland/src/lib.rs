//! HyperTK's Wayland services.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! `docs/api/hypertk-svc-wayland.md`; the doc comments of the stubs are part
//! of that contract.
//!
//! - [`toplevels`]: the compositor's windows (wlr-foreign-toplevel-management
//!   for states and actions, ext-foreign-toplevel-list for identifiers),
//!   QML's `ToplevelManager`.
//! - [`capture`]: live thumbnails of windows and outputs as GPU textures
//!   without a CPU copy (hyprland-toplevel-export, ext-image-copy-capture,
//!   wlr-screencopy; dmabuf, `wl_shm` as the fallback), shown by
//!   `hypertk::CaptureView` (QML's `ScreencopyView`).
//! - [`screenshot`]: one frame of an output, a region or a window into
//!   memory or a PNG file, and the colour picker's single pixel.
//! - [`color`]: the outputs' colour descriptions (color-management-v1).
//! - [`idle`]: idle notification (ext-idle-notify, with and without
//!   inhibitors honoured) and idle inhibition on a surface (idle-inhibit).
//! - [`gamma`] and [`ctm`]: gamma ramps per output (wlr-gamma-control, colour
//!   temperature to ramp) and colour transformation matrices per output
//!   (hyprland-ctm-control).
//! - [`clipboard`]: clipboard management (ext-data-control, wlr-data-control
//!   as the fallback): the selection and the primary selection, offers,
//!   setting them.
//! - [`input_method`] and [`virtual_keyboard`] (batch 6): the seat's input
//!   method (input-method-unstable-v2: activation, surrounding text, content
//!   type, commits, popups) and a virtual keyboard that types any text and
//!   named keys (virtual-keyboard-unstable-v1 with keymaps of its own), for
//!   the on-screen keyboard.
//!
//! **One connection.** Every service binds its globals on the connection the
//! caller passes, which is the `App`'s (`App::connection`, `App::globals`),
//! with its proxies on the default queue: the `App`'s `WaylandSource`
//! dispatches them, no other thread or queue is involved. It has to be the
//! `App`'s connection, because the requests take objects of that connection:
//! idle inhibitors the caller's `wl_surface`, foreign toplevels the `App`'s
//! `wl_seat` (`activate`) and a surface (`set_rectangle`), colour
//! descriptions, gamma, CTM and output capture the `wl_output`s of
//! `hypertk::Screens`; captured frames go into the `App`'s Vulkan device and
//! renderer.
//!
//! Everything is main-thread only (`!Send`). Services are plain objects with
//! getters and `subscribe` (the [`Subscription`] of `hypertk-core`); the
//! toolkit wraps them into properties. Callbacks follow `docs/API.md`
//! section 2.

#![deny(unsafe_op_in_unsafe_fn)]

// svc-wayland-capture: foreign toplevels, capture, screenshots, colours.
pub mod capture;
pub mod color;
pub mod screenshot;
pub mod toplevels;

// svc-wayland-control: idle, gamma, CTM, clipboard.
pub mod clipboard;
pub mod ctm;
pub mod gamma;
pub mod idle;

// input-method (batch 6): the input method and the virtual keyboard.
pub mod input_method;
pub mod virtual_keyboard;

// The contract phase: shared.
pub mod error;

pub use hypertk_core::Subscription;

pub use capture::{
    Capture, CaptureBackend, CaptureBackends, CaptureEvent, CaptureSource, CaptureState,
    LiveCapture, LiveOptions, StopReason,
};
pub use clipboard::{
    DataControl, DataControlProtocol, Offer, SelectionChange, SelectionData, SelectionKind,
};
pub use color::{
    Chromaticities, ImageDescription, Luminances, NamedPrimaries, NamedTransfer, OutputColor,
    OutputColors, TransferFunction,
};
pub use ctm::{Ctm, CtmControl};
pub use error::Error;
pub use gamma::{GammaControl, GammaManager, GammaRamp, GammaState, whitepoint};
pub use idle::{IdleInhibitor, IdleInhibitors, IdleNotifier, IdleWatch};
pub use input_method::{
    Availability, ChangeCause, ContentHint, ContentPurpose, DoneChanges, InputMethod,
    InputMethodEvent, InputMethodState, InputPopup, SurroundingText, UnavailableReason,
};
pub use screenshot::{Screenshot, ScreenshotOptions};
pub use toplevels::{Toplevel, ToplevelState, Toplevels, ToplevelsChange};
pub use virtual_keyboard::{Modifiers, NamedKey, VirtualKeyboard};
