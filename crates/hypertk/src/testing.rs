//! HyperTK, no upstream counterpart: headless windows for the tests of
//! crates that build on the toolkit (feature `testing`).
//!
//! A [`HeadlessWindow`] is a [`Window`] without a surface, a compositor or a
//! renderer (the window group C wrote for the toolkit's own unit tests): a
//! content item of the given size at scale 1, mapped and active (it has the
//! keyboard focus), its own scene, a window clock and the toolkit's input
//! dispatch, but no accessibility bridge. A test builds an item tree under
//! [`HeadlessWindow::content_item`], runs frames at times it chooses with
//! [`HeadlessWindow::frame`] (`on_frame` handlers, bindings, animations and
//! the scene sync run as in a real frame; nothing is presented), delivers
//! synthetic input with [`HeadlessWindow::input`] or the event helpers, and
//! inspects the result through the items or `window().scene()`.
//!
//! Synthetic events need a `wl_surface` proxy: the window owns the display
//! proxy of a connection over one end of a socket pair with no server
//! ([`HeadlessWindow::surface`]); nothing is ever sent on it.
//!
//! The helpers keep the state a seat would (pressed buttons, the time of
//! the gesture's `Down`) so that a sequence of [`HeadlessWindow::motion`]
//! calls makes a consistent gesture. Times are on the compositor's
//! millisecond clock, as `Duration`s; a test advances them itself.
//!
//! ```ignore
//! use std::time::Duration;
//! use hypertk::testing::HeadlessWindow;
//! use hypertk::input::{DeviceClass, MotionAction};
//! use hypertk::prelude::*;
//!
//! let window = HeadlessWindow::new(Size::new(200.0, 100.0));
//! let tap = TapHandler::new(&window.content_item());
//! window.frame(Duration::from_millis(1000));
//! let at = Point::new(50.0, 50.0);
//! window.motion(MotionAction::Down, DeviceClass::TouchScreen, at, Duration::from_millis(1000));
//! window.motion(MotionAction::Up, DeviceClass::TouchScreen, at, Duration::from_millis(1050));
//! ```

use std::cell::Cell;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use hypertk_core::geom::{Point, Size};
use hypertk_input::{
    Button, Buttons, DeviceClass, InputEvent, KeyEvent, KeyState, Keysym, Modifiers, MotionAction,
    MotionEvent, PointerCoords, Scroll,
};
use hypertk_wayland_client::{Connection, Proxy};

use crate::item::Item;
use crate::window::Window;

/// What a headless frame reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[non_exhaustive]
pub struct HeadlessFrame {
    /// A clock still has tickers (an animation runs): a real window would
    /// request the next frame.
    pub animating: bool,
    /// The number of items whose scene nodes were updated.
    pub synced: usize,
}

/// A window without Wayland for tests (see the module documentation).
/// `!Send`; dropping it closes the window.
pub struct HeadlessWindow {
    window: Window,
    surface: Proxy,
    // Keeps the socket of `surface` open.
    _conn: Connection,
    down_time: Cell<Duration>,
    buttons: Cell<Buttons>,
}

impl HeadlessWindow {
    /// A headless window whose content item is `size` (logical pixels,
    /// scale 1). Uses the thread's event loop (`hypertk_core::EventLoop::
    /// current`) or creates one, and the fonts of the thread's toolkit
    /// (none when no `App` ran: text then shapes to nothing).
    ///
    /// # Panics
    ///
    /// When no event loop can be created or the socket pair fails.
    pub fn new(size: Size) -> HeadlessWindow {
        let window = Window::new_headless(size);
        let (end, _peer) = UnixStream::pair().expect("a socket pair for the dummy surface");
        let conn = Connection::connect_to_fd(end.into()).expect("a connection without a server");
        let surface = conn.display();
        HeadlessWindow {
            window,
            surface,
            _conn: conn,
            down_time: Cell::new(Duration::ZERO),
            buttons: Cell::new(Buttons::default()),
        }
    }

    /// The window (props such as `dp`, `active`, `scale`, `color`; its
    /// scene; handlers).
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// The content item: the root of the tree the test builds.
    pub fn content_item(&self) -> Item {
        self.window.content_item()
    }

    /// The dummy `wl_surface` proxy for synthetic events.
    pub fn surface(&self) -> &Proxy {
        &self.surface
    }

    /// Runs one frame at `time`: the window's `on_frame` handlers, then the
    /// item tree's frame pass (clock ticks, bindings, layout, scene sync)
    /// on the window's scene, without presenting.
    pub fn frame(&self, time: Duration) -> HeadlessFrame {
        let output = self.window.headless_frame(time);
        HeadlessFrame {
            animating: output.animating,
            synced: output.synced,
        }
    }

    /// Runs frames every `step` from `from` up to and including `to`
    /// (an animation's frames); returns the last frame's report.
    pub fn frames(&self, from: Duration, to: Duration, step: Duration) -> HeadlessFrame {
        assert!(!step.is_zero(), "a zero step never ends");
        let mut time = from;
        let mut last = HeadlessFrame::default();
        while time <= to {
            last = self.frame(time);
            time += step;
        }
        last
    }

    /// Whether something asked for a frame since the last [`frame`]
    /// (`Window::request_frame`, a tree change, a running animation).
    ///
    /// [`frame`]: HeadlessWindow::frame
    pub fn frame_requested(&self) -> bool {
        self.window.headless_frame_requested()
    }

    /// Delivers a seat event as the app does: the window's state, the item
    /// tree's dispatch (handlers, focus, keys) inside a batch, then the
    /// window's `on_input` handlers. The event's `surface` is not checked.
    pub fn input(&self, event: &InputEvent) {
        self.window.headless_input(event);
    }

    /// A motion event with one pointer at `at` (pointer id 0, pressure 1).
    /// For `Down`/`Up` (and `ButtonPress`/`ButtonRelease`) of a mouse or
    /// touchpad the action button is `button` (default primary); the held
    /// buttons and the gesture's down time follow the earlier events made
    /// here. Not delivered: see [`HeadlessWindow::motion`].
    pub fn motion_event(
        &self,
        action: MotionAction,
        device: DeviceClass,
        at: Point,
        button: Option<Button>,
        time: Duration,
    ) -> MotionEvent {
        if action == MotionAction::Down {
            self.down_time.set(time);
        }
        let button_action = matches!(
            action,
            MotionAction::Down
                | MotionAction::Up
                | MotionAction::ButtonPress
                | MotionAction::ButtonRelease
        );
        let held = self.buttons.get();
        match action {
            MotionAction::Down | MotionAction::ButtonPress => {
                self.buttons
                    .set(held.with(button.unwrap_or(Button::Primary)));
            }
            MotionAction::Up | MotionAction::ButtonRelease => {
                self.buttons
                    .set(held.without(button.unwrap_or(Button::Primary)));
            }
            _ => {}
        }
        let pointer_device = matches!(device, DeviceClass::Mouse | DeviceClass::TouchPad);
        MotionEvent {
            action,
            action_index: 0,
            device,
            time,
            down_time: self.down_time.get(),
            pointers: vec![PointerCoords {
                id: 0,
                position: at,
                pressure: 1.0,
                ..PointerCoords::default()
            }],
            buttons: self.buttons.get(),
            action_button: (pointer_device && button_action)
                .then(|| button.unwrap_or(Button::Primary)),
            modifiers: Modifiers::default(),
            surface: self.surface.clone(),
            scroll: None,
            serial: 1,
        }
    }

    /// Makes and delivers a motion event of the primary button (see
    /// [`HeadlessWindow::motion_event`]).
    pub fn motion(&self, action: MotionAction, device: DeviceClass, at: Point, time: Duration) {
        let event = self.motion_event(action, device, at, None, time);
        self.input(&InputEvent::Motion(event));
    }

    /// Makes and delivers a mouse event of `button`.
    pub fn mouse(&self, action: MotionAction, button: Button, at: Point, time: Duration) {
        let event = self.motion_event(action, DeviceClass::Mouse, at, Some(button), time);
        self.input(&InputEvent::Motion(event));
    }

    /// Makes and delivers a scroll event at `at` (`scroll` as `wl_pointer`
    /// sends it: `delta` in logical pixels and `value120` in 120ths of a
    /// wheel notch, positive down/right; `stop` for a touchpad's
    /// `axis_stop`).
    pub fn scroll(&self, device: DeviceClass, at: Point, scroll: Scroll, time: Duration) {
        let mut event = self.motion_event(MotionAction::Scroll, device, at, None, time);
        event.scroll = Some(scroll);
        self.input(&InputEvent::Motion(event));
    }

    /// A key event of `keysym` with the depressed modifier mask `mods`
    /// (xkb bits: Shift 1 << 0, Control 1 << 2, Mod1 1 << 3, Mod4 1 << 6)
    /// and `text` (what the key types, `None` for keys without text).
    pub fn key_event(
        &self,
        keysym: Keysym,
        mods: u32,
        state: KeyState,
        text: Option<&str>,
        time: Duration,
    ) -> KeyEvent {
        KeyEvent {
            time,
            keycode: 0,
            state,
            modifiers: Modifiers {
                depressed: mods,
                ..Modifiers::default()
            },
            keysym,
            text: match state {
                KeyState::Released => None,
                _ => text.map(str::to_owned),
            },
            composing: false,
            surface: self.surface.clone(),
            serial: 1,
        }
    }

    /// Delivers a press and a release of `keysym` (see
    /// [`HeadlessWindow::key_event`]).
    pub fn press_key(&self, keysym: Keysym, mods: u32, text: Option<&str>, time: Duration) {
        for state in [KeyState::Pressed, KeyState::Released] {
            let event = self.key_event(keysym, mods, state, text, time);
            self.input(&InputEvent::Key(event));
        }
    }

    /// Keyboard focus enters (`true`) or leaves the window. A new headless
    /// window starts active.
    pub fn keyboard_focus(&self, enter: bool) {
        let event = if enter {
            InputEvent::KeyboardEnter {
                surface: self.surface.clone(),
                keys: Vec::new(),
                serial: 1,
            }
        } else {
            InputEvent::KeyboardLeave {
                surface: self.surface.clone(),
            }
        };
        self.input(&event);
    }
}

impl Drop for HeadlessWindow {
    fn drop(&mut self) {
        if !self.window.is_closed() {
            self.window.close();
        }
    }
}

impl std::fmt::Debug for HeadlessWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeadlessWindow")
            .field("size", &self.window.size())
            .finish_non_exhaustive()
    }
}
