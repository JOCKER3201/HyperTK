//! HyperTK, the UI toolkit of HyperDE's Rust desktop.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! `docs/api/hypertk.md` (batch 2; batch 1's `App` and `LayerWindow` in
//! `docs/API.md`, section 15); the doc comments of the stubs are part of
//! that contract.
//!
//! QML's model in Rust (ARCHITECTURE.md section 11):
//!
//! - the reactive core ([`reactive`]): [`Prop`] (values and bindings with
//!   dependency tracking), [`Memo`], [`Signal`], [`effect`], [`batch`],
//!   [`settle`], [`Scope`];
//! - animation ([`animation`]): [`Anim`], Behaviors, [`PropertyAnimation`]
//!   and groups on [`FrameClock`]s;
//! - items ([`item`]): [`Item`] (geometry, anchors, z, visibility, opacity,
//!   clip, transforms, children, scene nodes);
//! - elements ([`elements`]): [`Rectangle`], [`Text`], [`Image`], [`Icon`],
//!   [`ShaderEffect`], [`Blur`], [`MultiEffect`], [`Shadow`],
//!   [`ClippingRectangle`]; positioners ([`positioners`]): [`Row`],
//!   [`Column`], [`Grid`], [`Flow`]; models ([`model`]): [`Model`],
//!   [`VecModel`]; [`Repeater`], [`Loader`], [`LazyLoader`],
//!   [`Instantiator`] ([`repeater`]); [`Timer`] ([`timer`]); [`Setting`]
//!   and [`LuaSettings`] ([`settings`]); [`Shape`], the one corner radius
//!   of every rounded element ([`shape`]);
//! - interaction: [`TapHandler`], [`DragHandler`], [`HoverHandler`],
//!   [`WheelHandler`], [`PointHandler`], [`LongPressHandler`]
//!   ([`handlers`]); focus scopes, key handlers, keyboard navigation and
//!   [`Shortcut`] ([`focus`]); [`Flickable`] ([`flickable`]); [`ListView`],
//!   [`GridView`] ([`views`]); accessibility of items ([`semantics`]);
//! - windows: [`App`] ([`app`]); [`Window`] ([`window`]); [`LayerWindow`]
//!   ([`layer_window`]); [`PopupWindow`] ([`popup`]); [`SessionLock`],
//!   [`LockWindow`] ([`lock`]); [`ToplevelWindow`] ([`toplevel`]);
//!   [`Screen`], [`Screens`], [`per_screen`] ([`screens`]); IPC commands
//!   ([`ipc`]); activation tokens ([`activation`]);
//! - text editing: [`TextInput`] ([`text_input`]);
//! - live captures: [`CaptureView`] ([`capture_view`], QML's
//!   `ScreencopyView`; the frames come from `hypertk-svc-wayland`);
//! - tests of crates built on the toolkit: `testing` (feature `testing`),
//!   headless windows.
//!
//! Everything is main-thread only (`!Send`).

#![deny(unsafe_code)]

#[macro_use]
mod macros;

// Group A (tk-items): reactive core, items, elements, positioners, models,
// repeaters and loaders, timers, animations, settings, the frame pass.
pub mod animation;
pub mod elements;
mod frame;
pub mod item;
pub mod model;
pub mod positioners;
pub mod reactive;
pub mod repeater;
pub mod settings;
pub mod shape;
pub mod timer;

// Group B (tk-interaction): handlers, focus and keys, flickable and views,
// dispatch, accessibility.
mod accessibility;
mod dispatch;
pub mod flickable;
pub mod focus;
pub mod handlers;
pub mod semantics;
pub mod views;

// Group C (tk-windows): the app, windows, screens, IPC, activation.
pub mod activation;
pub mod app;
pub mod embedded;
pub mod gpu;
pub mod ipc;
mod layer_surface;
pub mod layer_window;
pub mod lock;
pub mod popup;
pub mod screens;
pub mod toplevel;
pub mod window;

// Group D (tk-text): the text field (and keyboard text and the clipboard
// in hypertk-input).
pub mod text_input;

// Batch 3: the live capture element (svc-wayland-capture) and headless
// windows for the tests of crates built on the toolkit (the fixes agent).
pub mod capture_view;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::fmt;
use std::io;

pub use gpu::vulkan as vk;
pub use hypertk_a11y as a11y;
pub use hypertk_anim as anim;
pub use hypertk_core as core;
#[cfg(feature = "dconf")]
pub use hypertk_dconf as dconf;
pub use hypertk_gvariant as gvariant;
pub use hypertk_image as image;
pub use hypertk_input as input;
pub use hypertk_luaconf as luaconf;
pub use hypertk_luaedit as luaedit;
pub use hypertk_present as present;
pub use hypertk_protocols as protocols;
pub use hypertk_render as render;
pub use hypertk_scene as scene;
pub use hypertk_shaders as shaders;
pub use hypertk_text as text;
pub use hypertk_wayland_client as wayland_client;

pub use activation::ActivationRequest;
pub use animation::{
    Anim, Animation, Behavior, FrameAnimation, FrameClock, FrameTick, Loops, ParallelAnimation,
    PauseAnimation, PropertyAnimation, ScriptAction, SequentialAnimation,
};
pub use app::{App, AppOptions, WaylandSource};
pub use capture_view::{CaptureView, CaptureViewData};
pub use elements::{
    Blur, ClippingRectangle, Gradient, HAlign, Icon, IconSource, Image, ImageStatus, MultiEffect,
    Rectangle, ShaderEffect, Shadow, Text, TextFormat, UniformValue, VAlign,
};
pub use flickable::{BoundsBehavior, Flickable, FlickableDirection};
pub use focus::{FocusScope, KeyChord, KeyNavigation, Shortcut};
pub use handlers::{
    DragHandler, GesturePolicy, Handler, HoverHandler, LongPressHandler, PointHandler, Response,
    TapHandler, WheelHandler,
};
pub use ipc::{IpcHandler, IpcServer, IpcType, IpcValue};
pub use item::{
    AnchorLine, Edge, Item, ItemContent, ItemId, SyncContext, TransformOrigin, WeakItem,
};
pub use layer_window::{
    Anchors, KeyboardInteractivity, Layer, LayerProps, LayerWindow, LayerWindowOptions,
};
pub use lock::{LockWindow, SessionLock};
pub use model::{CountModel, ListModel, Model, ModelChange, ModelKey, VecModel};
pub use popup::{ConstraintAdjustment, PopupEdge, PopupOptions, PopupWindow};
pub use positioners::{Column, Flow, Grid, Row};
pub use reactive::{
    Effect, Memo, Prop, Scope, Signal, Subscription, WeakProp, batch, effect, settle, untracked,
};
pub use repeater::{Component, Delegate, Dispose, Instantiator, LazyLoader, Loader, Repeater};
pub use screens::{Screen, Screens, per_screen};
pub use semantics::{Accessible, Semantics};
pub use settings::{LuaSettings, Setting};
pub use shape::Shape;
pub use text_input::{EchoMode, TextInput};
pub use timer::Timer;
pub use toplevel::{ToplevelOptions, ToplevelWindow};
pub use views::{GridView, ListView, Orientation, PositionMode};
pub use window::{FrameTime, WeakWindow, Window, WindowKind};

/// The toolkit's version.
pub const VERSION: &str = "0.0.1";

/// The most used items in one import: `use hypertk::prelude::*;`.
pub mod prelude {
    pub use crate::{
        Anim, App, AppOptions, Column, Component, Delegate, DragHandler, Flickable, HoverHandler,
        Icon, Image, Item, LayerWindow, LayerWindowOptions, ListView, Loader, Memo, Model, Prop,
        Rectangle, Repeater, Row, Scope, Signal, TapHandler, Text, TextInput, Timer, VecModel,
        WheelHandler, Window, batch, effect,
    };
    pub use hypertk_anim::Easing;
    pub use hypertk_core::geom::{Color, Insets, Point, Rect, Size};
}

/// An error of the toolkit.
#[derive(Debug)]
pub enum Error {
    /// The connection or a system call failed.
    Io(io::Error),
    /// A required global is missing.
    Bind(hypertk_protocols::BindError),
    /// Vulkan.
    Vulkan(gpu::Error),
    /// Presentation.
    Present(hypertk_present::Error),
    /// Rendering.
    Render(hypertk_render::Error),
    /// Settings (the Lua settings files, dconf, schemas).
    Settings(settings::SettingError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Bind(e) => write!(f, "{e}"),
            Error::Vulkan(e) => write!(f, "{e}"),
            Error::Present(e) => write!(f, "{e}"),
            Error::Render(e) => write!(f, "{e}"),
            Error::Settings(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<hypertk_protocols::BindError> for Error {
    fn from(e: hypertk_protocols::BindError) -> Error {
        Error::Bind(e)
    }
}

impl From<gpu::Error> for Error {
    fn from(e: gpu::Error) -> Error {
        Error::Vulkan(e)
    }
}

impl From<hypertk_present::Error> for Error {
    fn from(e: hypertk_present::Error) -> Error {
        Error::Present(e)
    }
}

impl From<hypertk_render::Error> for Error {
    fn from(e: hypertk_render::Error) -> Error {
        Error::Render(e)
    }
}

impl From<settings::SettingError> for Error {
    fn from(e: settings::SettingError) -> Error {
        Error::Settings(e)
    }
}

#[cfg(feature = "dconf")]
impl From<hypertk_dconf::SettingsError> for Error {
    fn from(e: hypertk_dconf::SettingsError) -> Error {
        Error::Settings(settings::SettingError::Dconf(e))
    }
}

#[cfg(test)]
mod tests;
