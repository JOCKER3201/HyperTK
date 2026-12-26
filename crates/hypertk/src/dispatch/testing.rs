//! HyperTK, no upstream counterpart: synthetic input events for group B's
//! unit tests (motion and key events on a dummy surface: the display proxy
//! of a connection without a server).

use std::os::unix::net::UnixStream;
use std::time::Duration;

use hypertk_core::geom::{Point, Size};
use hypertk_input::{
    Button, Buttons, DeviceClass, InputEvent, KeyEvent, KeyState, Keysym, Modifiers, MotionAction,
    MotionEvent, PointerCoords, Scroll, ScrollSource,
};
use hypertk_wayland_client::{Connection, Proxy};

use crate::item::Item;
use crate::window::Window;

/// The xkb modifier bits of `Modifiers` (Shift 0, Control 2, Mod1 3, Mod4 6).
pub(crate) const SHIFT: u32 = 1 << 0;
/// Control.
pub(crate) const CTRL: u32 = 1 << 2;
/// Alt.
pub(crate) const ALT: u32 = 1 << 3;
/// Logo.
pub(crate) const LOGO: u32 = 1 << 6;

/// A headless window and an event source for it.
pub(crate) struct Harness {
    pub(crate) window: Window,
    _conn: Connection,
    surface: Proxy,
    /// The compositor time of the next event (ms).
    pub(crate) time: u64,
    down_time: Duration,
    buttons: Buttons,
}

impl Harness {
    /// A headless window of `width × height` starting at time 1000 ms.
    pub(crate) fn new(width: f32, height: f32) -> Harness {
        let window = Window::new_headless(Size::new(width, height));
        let (a, _b) = UnixStream::pair().expect("socketpair");
        let conn = Connection::connect_to_fd(a.into()).expect("connection");
        let surface = conn.display();
        let harness = Harness {
            window,
            _conn: conn,
            surface,
            time: 1000,
            down_time: Duration::ZERO,
            buttons: Buttons::default(),
        };
        harness.frame();
        harness
    }

    /// The content item.
    pub(crate) fn root(&self) -> Item {
        self.window.content_item()
    }

    /// Runs a frame at the current time.
    pub(crate) fn frame(&self) {
        self.window.headless_frame(Duration::from_millis(self.time));
    }

    /// Advances the clock by `ms` without events, serving handler
    /// deadlines.
    pub(crate) fn wait(&mut self, ms: u64) {
        self.time += ms;
        self.window
            .input()
            .advance_time(Duration::from_millis(self.time));
    }

    /// Runs frames every 16 ms for `ms` milliseconds.
    pub(crate) fn frames(&mut self, ms: u64) {
        let end = self.time + ms;
        while self.time < end {
            self.time += 16;
            self.frame();
        }
    }

    /// A motion event with one pointer at `at`.
    pub(crate) fn motion(
        &mut self,
        action: MotionAction,
        device: DeviceClass,
        at: Point,
        button: Option<Button>,
    ) -> MotionEvent {
        let time = Duration::from_millis(self.time);
        if action == MotionAction::Down {
            self.down_time = time;
        }
        let pointer_device = matches!(device, DeviceClass::Mouse | DeviceClass::TouchPad);
        match action {
            MotionAction::Down | MotionAction::ButtonPress => {
                self.buttons = self.buttons.with(button.unwrap_or(Button::Primary));
            }
            MotionAction::Up | MotionAction::ButtonRelease => {
                self.buttons = self.buttons.without(button.unwrap_or(Button::Primary));
            }
            _ => {}
        }
        MotionEvent {
            action,
            action_index: 0,
            device,
            time,
            down_time: self.down_time,
            pointers: vec![PointerCoords {
                id: 0,
                position: at,
                pressure: 1.0,
                ..PointerCoords::default()
            }],
            buttons: self.buttons,
            action_button: if pointer_device
                && matches!(
                    action,
                    MotionAction::Down
                        | MotionAction::Up
                        | MotionAction::ButtonPress
                        | MotionAction::ButtonRelease
                ) {
                Some(button.unwrap_or(Button::Primary))
            } else {
                None
            },
            modifiers: Modifiers::default(),
            surface: self.surface.clone(),
            scroll: None,
            serial: 1,
        }
    }

    /// Delivers a motion event at the current time.
    pub(crate) fn send(&mut self, action: MotionAction, device: DeviceClass, x: f32, y: f32) {
        let event = self.motion(action, device, Point::new(x, y), None);
        self.window.headless_input(&InputEvent::Motion(event));
    }

    /// Delivers a mouse button event of `button`.
    pub(crate) fn send_button(&mut self, action: MotionAction, button: Button, x: f32, y: f32) {
        let event = self.motion(action, DeviceClass::Mouse, Point::new(x, y), Some(button));
        self.window.headless_input(&InputEvent::Motion(event));
    }

    /// Advances by `ms` then delivers.
    pub(crate) fn send_after(
        &mut self,
        ms: u64,
        action: MotionAction,
        device: DeviceClass,
        x: f32,
        y: f32,
    ) {
        self.time += ms;
        self.send(action, device, x, y);
    }

    /// A press and release at one place, `ms` apart.
    pub(crate) fn tap(&mut self, device: DeviceClass, x: f32, y: f32, ms: u64) {
        self.send(MotionAction::Down, device, x, y);
        self.send_after(ms, MotionAction::Up, device, x, y);
    }

    /// A scroll event.
    pub(crate) fn scroll(
        &mut self,
        device: DeviceClass,
        at: Point,
        source: ScrollSource,
        delta: Point,
        value120: (i32, i32),
        stop: bool,
    ) {
        let mut event = self.motion(MotionAction::Scroll, device, at, None);
        event.scroll = Some(Scroll {
            source,
            delta,
            value120,
            stop,
            inverted: false,
        });
        self.window.headless_input(&InputEvent::Motion(event));
    }

    /// A key event.
    pub(crate) fn key(&mut self, keysym: Keysym, mods: u32, state: KeyState) {
        let event = KeyEvent {
            time: Duration::from_millis(self.time),
            keycode: 0,
            state,
            modifiers: Modifiers {
                depressed: mods,
                ..Modifiers::default()
            },
            keysym,
            text: None,
            composing: false,
            surface: self.surface.clone(),
            serial: 1,
        };
        self.window.headless_input(&InputEvent::Key(event));
    }

    /// A key press and its release.
    pub(crate) fn press_key(&mut self, keysym: Keysym, mods: u32) {
        self.key(keysym, mods, KeyState::Pressed);
        self.key(keysym, mods, KeyState::Released);
    }

    /// Keyboard focus enters or leaves the window.
    pub(crate) fn keyboard_focus(&mut self, enter: bool) {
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
        self.window.headless_input(&event);
    }
}

/// A child item at `(x, y)` of `width × height` under `parent`.
pub(crate) fn child(parent: &Item, x: f32, y: f32, width: f32, height: f32) -> Item {
    let item = Item::new();
    item.x.set(x);
    item.y.set(y);
    item.width.set(width);
    item.height.set(height);
    parent.add_child(&item);
    item
}

/// A counter of signal emissions.
#[derive(Clone, Default)]
pub(crate) struct Counter(pub(crate) std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl Counter {
    /// Records an entry.
    pub(crate) fn push(&self, entry: impl Into<String>) {
        self.0.borrow_mut().push(entry.into());
    }

    /// Takes the entries recorded so far.
    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}
