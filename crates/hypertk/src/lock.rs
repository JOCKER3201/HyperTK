//! HyperTK, no upstream counterpart: the session lock (`ext-session-lock-v1`).
//! Group C (tk-windows).
//!
//! [`SessionLock::lock`] binds `ext_session_lock_manager_v1` and sends
//! `lock`. The compositor answers `locked` (the session is locked: every
//! output must get a lock surface, and only then may it show them) or
//! `finished` (refused, or the lock ended without unlock: the client must
//! destroy the lock). `locked` sets `is_locked` and emits `locked`;
//! `finished` emits `finished`, closes every lock window and makes the lock
//! inert (the lock object is destroyed with `unlock_and_destroy` when the
//! session was locked, else with `destroy`, as the protocol asks).
//!
//! [`SessionLock::lock_window`] creates a [`LockWindow`] for a screen
//! (`get_lock_surface(surface, output)`); its `configure(serial, width,
//! height)` is acked and sets the window's size; the first frame commits
//! a buffer of exactly that size (protocol requirement). The protocol
//! allows one lock surface per output and requires one for every output:
//! [`SessionLock::per_screen`] keeps a window on every screen, also those
//! that appear while locked, and closes those of removed screens. A lock
//! window also closes when its screen goes away.
//!
//! [`SessionLock::unlock`]: when locked, `unlock_and_destroy` (the
//! compositor unlocks), else `destroy`; then every lock window closes.
//! Dropping the last handle without `unlock` while locked keeps the
//! session locked (the protocol's safety rule: the client dying leaves the
//! session locked) and logs `log::warn!`.
//!
//! `Window::visible` does not unmap lock windows (the protocol needs their
//! surfaces while locked).
//!
//! In embedded mode (docs/EMBEDDED.md section 5.7) there is no protocol:
//! `lock` calls `Host::lock`, `locked` fires on `LockChanged(Locked)` (or on
//! the next loop iteration when the compositor is locked by the shell
//! already, as after a restart), lock windows are `lock_screen` elements of
//! the `Overlay` layer covering their output, `unlock` calls `Host::unlock`,
//! and an unlock by the compositor counts as `finished` (`crate::embedded`).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::io;
use std::ops::Deref;
use std::rc::{Rc, Weak};

use hypertk_core::geom::Size;
use hypertk_protocols::ext_session_lock_v1::{
    CcExtSessionLockManagerV1, CcExtSessionLockSurfaceV1, CcExtSessionLockV1,
};
use hypertk_protocols::wayland::{CcWlOutput, CcWlSurface};
use hypertk_wayland_client::{Connection, Sp};

use crate::Error;
use crate::app::{App, AppInner};
use crate::reactive::{Memo, Prop, Signal, Subscription, batch};
use crate::repeater::Dispose;
use crate::screens::Screen;
use crate::window::{Window, WindowKind, WindowRole};

/// The state of a lock on the protocol level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LockState {
    /// `lock` was sent; neither `locked` nor `finished` came.
    Pending,
    /// `locked` came.
    Locked,
    /// The lock object was destroyed (unlocked, refused or finished).
    Ended,
}

type LockHandler = Rc<dyn Fn()>;

#[derive(Default)]
struct LockHandlers {
    locked: Option<LockHandler>,
    finished: Option<LockHandler>,
}

/// The protocol side of a lock: `ext_session_lock_v1` and its state. No
/// Vulkan here, so the flow is testable against HyperWM's server core.
pub(crate) struct LockProtocol {
    lock: RefCell<Option<Sp<CcExtSessionLockV1>>>,
    state: Rc<Cell<LockState>>,
    handlers: Rc<RefCell<LockHandlers>>,
}

impl LockProtocol {
    /// Sends `lock`.
    pub(crate) fn new(manager: &Sp<CcExtSessionLockManagerV1>) -> Option<LockProtocol> {
        let lock = CcExtSessionLockV1::new(manager.send_lock()?);
        let state = Rc::new(Cell::new(LockState::Pending));
        let handlers: Rc<RefCell<LockHandlers>> = Rc::default();
        {
            let state = state.clone();
            let handlers = handlers.clone();
            lock.set_locked(move |_| {
                if state.get() != LockState::Pending {
                    return;
                }
                state.set(LockState::Locked);
                let handler = handlers.borrow().locked.clone();
                if let Some(handler) = handler {
                    handler();
                }
            });
        }
        {
            let handlers = handlers.clone();
            lock.set_finished(move |_| {
                let handler = handlers.borrow().finished.clone();
                if let Some(handler) = handler {
                    handler();
                }
            });
        }
        Some(LockProtocol {
            lock: RefCell::new(Some(lock)),
            state,
            handlers,
        })
    }

    /// Called on `locked`.
    pub(crate) fn set_locked_handler(&self, handler: impl Fn() + 'static) {
        self.handlers.borrow_mut().locked = Some(Rc::new(handler));
    }

    /// Called on `finished` (the owner then calls [`LockProtocol::end`]).
    pub(crate) fn set_finished_handler(&self, handler: impl Fn() + 'static) {
        self.handlers.borrow_mut().finished = Some(Rc::new(handler));
    }

    pub(crate) fn state(&self) -> LockState {
        self.state.get()
    }

    /// `get_lock_surface` (`None` once the lock ended).
    pub(crate) fn get_lock_surface(
        &self,
        surface: &Sp<CcWlSurface>,
        output: &Sp<CcWlOutput>,
    ) -> Option<Sp<CcExtSessionLockSurfaceV1>> {
        if self.state.get() == LockState::Ended {
            return None;
        }
        let lock = self.lock.borrow();
        lock.as_ref()?
            .send_get_lock_surface(surface, output)
            .map(CcExtSessionLockSurfaceV1::new)
    }

    /// Destroys the lock object: `unlock_and_destroy` when locked, else
    /// `destroy`. Returns whether it unlocked.
    pub(crate) fn end(&self) -> bool {
        let Some(lock) = self.lock.borrow_mut().take() else {
            return false;
        };
        let locked = self.state.replace(LockState::Ended) == LockState::Locked;
        if locked {
            lock.send_unlock_and_destroy();
        } else {
            lock.send_destroy();
        }
        locked
    }
}

/// The protocol side of a lock surface: `configure` acked before the owner
/// sees the size.
pub(crate) struct LockSurfaceProtocol {
    surface: Sp<CcExtSessionLockSurfaceV1>,
}

impl LockSurfaceProtocol {
    /// Wraps a lock surface; `configure` gets the serial and the logical
    /// size after the ack.
    pub(crate) fn new(
        surface: Sp<CcExtSessionLockSurfaceV1>,
        configure: impl Fn(u32, Size) + 'static,
    ) -> LockSurfaceProtocol {
        surface.set_configure(move |surface, serial, width, height| {
            surface.send_ack_configure(serial);
            configure(serial, Size::new(width as f32, height as f32));
        });
        LockSurfaceProtocol { surface }
    }

    pub(crate) fn destroy(&self) {
        self.surface.send_destroy();
    }
}

/// The shared state of a [`SessionLock`].
pub(crate) struct LockInner {
    app: Weak<AppInner>,
    conn: Connection,
    /// The protocol lock; `None` in embedded mode.
    protocol: Option<LockProtocol>,
    /// Embedded mode: the lock's state.
    embedded_state: Cell<LockState>,
    is_locked: Prop<bool>,
    locked: Signal<()>,
    finished: Signal<()>,
    windows: RefCell<Vec<LockWindow>>,
    /// `per_screen`'s fill function and its screen subscriptions.
    per_screen: RefCell<Option<PerScreen>>,
}

struct PerScreen {
    fill: Rc<dyn Fn(&LockWindow)>,
    _added: Subscription,
}

impl LockInner {
    fn state(&self) -> LockState {
        match &self.protocol {
            Some(protocol) => protocol.state(),
            None => self.embedded_state.get(),
        }
    }

    /// Ends the lock object (see [`LockProtocol::end`]); returns whether it
    /// was locked.
    fn end(&self) -> bool {
        match &self.protocol {
            Some(protocol) => protocol.end(),
            None => self.embedded_state.replace(LockState::Ended) == LockState::Locked,
        }
    }

    /// Closes every lock window and drops `per_screen`.
    fn close_windows(&self) {
        self.per_screen.borrow_mut().take();
        let windows = std::mem::take(&mut *self.windows.borrow_mut());
        for window in windows {
            window.window.close();
        }
    }

    fn on_finished(&self) {
        log::info!("the session lock finished");
        let unlocked = self.end();
        if unlocked {
            log::debug!("finished while locked: unlocked and destroyed");
        }
        batch(|| {
            self.is_locked.set(false);
            self.finished.emit(());
        });
        self.close_windows();
        if let Err(e) = self.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            log::warn!("session lock: {e}");
        }
    }
}

impl Drop for LockInner {
    fn drop(&mut self) {
        let Some(protocol) = &self.protocol else {
            // Embedded: the compositor's lock outlives the shell object.
            return;
        };
        if protocol.state() == LockState::Locked {
            // The protocol forbids `destroy` now; without `unlock` the
            // session stays locked.
            log::warn!("the session lock was dropped while locked: the session stays locked");
            if let Some(lock) = protocol.lock.borrow_mut().take() {
                std::mem::forget(lock);
            }
        } else {
            protocol.end();
        }
    }
}

/// A session lock. Cheap to clone.
#[derive(Clone)]
pub struct SessionLock {
    inner: Rc<LockInner>,
}

impl std::fmt::Debug for SessionLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionLock")
            .field("state", &self.inner.state())
            .finish()
    }
}

impl SessionLock {
    /// Asks the compositor to lock the session (`Error::Bind` without
    /// `ext_session_lock_manager_v1`).
    pub fn lock(app: &App) -> Result<SessionLock, Error> {
        if app.is_embedded() {
            return crate::embedded::lock::lock(app);
        }
        let manager = app.inner.lock_manager()?;
        let protocol = LockProtocol::new(&manager)
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::BrokenPipe)))?;
        let inner = Rc::new(LockInner {
            app: Rc::downgrade(&app.inner),
            conn: app.inner.conn.clone(),
            protocol: Some(protocol),
            embedded_state: Cell::new(LockState::Pending),
            is_locked: Prop::new(false),
            locked: Signal::new(),
            finished: Signal::new(),
            windows: RefCell::new(Vec::new()),
            per_screen: RefCell::new(None),
        });
        let protocol = inner.protocol.as_ref().expect("a protocol lock");
        let weak = Rc::downgrade(&inner);
        protocol.set_locked_handler(move || {
            if let Some(inner) = weak.upgrade() {
                log::info!("the session is locked");
                batch(|| {
                    inner.is_locked.set(true);
                    inner.locked.emit(());
                });
            }
        });
        let weak = Rc::downgrade(&inner);
        protocol.set_finished_handler(move || {
            if let Some(inner) = weak.upgrade() {
                inner.on_finished();
            }
        });
        if let Err(e) = app.inner.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            return Err(Error::Io(e));
        }
        Ok(SessionLock { inner })
    }

    /// An embedded lock in `state` (`crate::embedded::lock`).
    pub(crate) fn new_embedded(app: &App, state: LockState) -> SessionLock {
        SessionLock {
            inner: Rc::new(LockInner {
                app: Rc::downgrade(&app.inner),
                conn: app.inner.conn.clone(),
                protocol: None,
                embedded_state: Cell::new(state),
                is_locked: Prop::new(false),
                locked: Signal::new(),
                finished: Signal::new(),
                windows: RefCell::new(Vec::new()),
                per_screen: RefCell::new(None),
            }),
        }
    }

    /// Embedded: the compositor reports the session locked by the shell.
    pub(crate) fn embedded_locked(&self) {
        let state = self.inner.embedded_state.get();
        if state == LockState::Ended || self.inner.is_locked.get_untracked() {
            return;
        }
        self.inner.embedded_state.set(LockState::Locked);
        log::info!("the session is locked");
        batch(|| {
            self.inner.is_locked.set(true);
            self.inner.locked.emit(());
        });
    }

    /// Embedded: the compositor unlocked the session without this lock's
    /// `unlock` (as the protocol's `finished`).
    pub(crate) fn embedded_finished(&self) {
        if self.inner.state() != LockState::Ended {
            self.inner.on_finished();
        }
    }

    /// A weak handle (the embedded backend's registry of locks).
    pub(crate) fn downgrade(&self) -> Weak<LockInner> {
        Rc::downgrade(&self.inner)
    }

    /// The lock of a weak handle.
    pub(crate) fn upgrade(weak: &Weak<LockInner>) -> Option<SessionLock> {
        weak.upgrade().map(|inner| SessionLock { inner })
    }

    /// Whether the session is locked by this lock (read-only).
    pub fn is_locked(&self) -> Memo<bool> {
        self.inner.is_locked.read_only()
    }

    /// Emitted on `locked`.
    pub fn locked(&self) -> Signal<()> {
        self.inner.locked.clone()
    }

    /// Emitted on `finished`.
    pub fn finished(&self) -> Signal<()> {
        self.inner.finished.clone()
    }

    /// Creates the lock window of `screen` (an error if it has one).
    pub fn lock_window(&self, screen: &Screen) -> Result<LockWindow, Error> {
        if self.inner.state() == LockState::Ended {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::NotConnected,
                "the session lock ended",
            )));
        }
        self.inner
            .windows
            .borrow_mut()
            .retain(|w| !w.window.is_closed());
        if self
            .inner
            .windows
            .borrow()
            .iter()
            .any(|w| w.role.screen == *screen)
        {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the screen has a lock window",
            )));
        }
        let Some(app) = self.inner.app.upgrade().map(|inner| App { inner }) else {
            return Err(Error::Io(io::Error::from(io::ErrorKind::NotConnected)));
        };
        let output_known = if app.is_embedded() {
            screen.output_id().is_some()
        } else {
            screen.wl_output().is_some()
        };
        if !screen.connected() || !output_known {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "the screen is gone",
            )));
        }
        let title = format!("lock {}", screen.name());
        let window = Window::new_window(&app, WindowKind::Lock, &title);
        let role = Rc::new(LockRole {
            lock: Rc::downgrade(&self.inner),
            screen: screen.clone(),
            surface: RefCell::new(None),
        });
        window.set_role(role.clone());
        window.screen_prop().set(Some(screen.clone()));
        {
            let weak = window.downgrade();
            let ours = screen.clone();
            window.own(app.screens().removed.connect(move |gone| {
                if *gone == ours
                    && let Some(window) = weak.upgrade()
                {
                    window.close();
                }
            }));
        }
        let lock_window = LockWindow { window, role };
        if let Err(e) = lock_window.window.map() {
            lock_window.window.close();
            return Err(e);
        }
        self.inner.windows.borrow_mut().push(lock_window.clone());
        Ok(lock_window)
    }

    /// Keeps a lock window on every screen; `fill` builds each one's
    /// content when it is created.
    pub fn per_screen(&self, fill: impl Fn(&LockWindow) + 'static) {
        if self.inner.state() == LockState::Ended {
            return;
        }
        let Some(app) = self.inner.app.upgrade().map(|inner| App { inner }) else {
            return;
        };
        let screens = app.screens();
        let weak = Rc::downgrade(&self.inner);
        let added = screens.added.connect(move |screen| {
            if let Some(inner) = weak.upgrade() {
                SessionLock { inner }.fill_screen(screen);
            }
        });
        *self.inner.per_screen.borrow_mut() = Some(PerScreen {
            fill: Rc::new(fill),
            _added: added,
        });
        for screen in crate::reactive::untracked(|| screens.list()) {
            self.fill_screen(&screen);
        }
    }

    /// Creates the lock window of `screen` for `per_screen` unless it has
    /// one.
    fn fill_screen(&self, screen: &Screen) {
        let Some(fill) = self
            .inner
            .per_screen
            .borrow()
            .as_ref()
            .map(|p| p.fill.clone())
        else {
            return;
        };
        let has_one = self
            .inner
            .windows
            .borrow()
            .iter()
            .any(|w| w.role.screen == *screen && !w.window.is_closed());
        if has_one {
            return;
        }
        match self.lock_window(screen) {
            Ok(window) => fill(&window),
            Err(e) => log::warn!("no lock window on {}: {e}", screen.name()),
        }
    }

    /// The lock windows.
    pub fn windows(&self) -> Vec<LockWindow> {
        self.inner
            .windows
            .borrow()
            .iter()
            .filter(|w| !w.window.is_closed())
            .cloned()
            .collect()
    }

    /// Unlocks (see the module documentation).
    pub fn unlock(&self) {
        let embedded_app = self
            .inner
            .app
            .upgrade()
            .map(|inner| App { inner })
            .filter(App::is_embedded);
        if let Some(app) = &embedded_app
            && self.inner.state() != LockState::Ended
        {
            crate::embedded::lock::unlock(app);
        }
        let unlocked = self.inner.end();
        if unlocked {
            log::info!("the session is unlocked");
        }
        self.inner.is_locked.set(false);
        self.inner.close_windows();
        if let Err(e) = self.inner.conn.flush()
            && e.kind() != io::ErrorKind::WouldBlock
        {
            log::warn!("unlock: {e}");
        }
    }
}

/// The lock-surface role of a window.
pub(crate) struct LockRole {
    lock: Weak<LockInner>,
    screen: Screen,
    surface: RefCell<Option<LockSurfaceProtocol>>,
}

impl LockRole {
    /// The screen the lock window covers.
    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }
}

impl WindowRole for LockRole {
    fn attach(&self, window: &Window, surface: &Sp<CcWlSurface>) -> Result<(), Error> {
        let lock = self.lock.upgrade().ok_or_else(|| {
            Error::Io(io::Error::new(
                io::ErrorKind::NotConnected,
                "the session lock is gone",
            ))
        })?;
        let protocol = lock
            .protocol
            .as_ref()
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::Unsupported)))?;
        let output = self
            .screen
            .wl_output()
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::NotFound)))?;
        let lock_surface = protocol
            .get_lock_surface(surface, &output)
            .ok_or_else(|| Error::Io(io::Error::from(io::ErrorKind::BrokenPipe)))?;
        let weak = window.downgrade();
        let protocol = LockSurfaceProtocol::new(lock_surface, move |_serial, size| {
            if let Some(window) = weak.upgrade() {
                window.configured(size);
            }
        });
        *self.surface.borrow_mut() = Some(protocol);
        // No commit: nothing may be committed before the first configure.
        Ok(())
    }

    fn detach(&self, _window: &Window) {
        if let Some(surface) = self.surface.borrow_mut().take() {
            surface.destroy();
        }
    }

    fn can_unmap(&self) -> bool {
        false
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

/// A lock surface on one screen. Cheap to clone; derefs to its [`Window`].
#[derive(Clone)]
pub struct LockWindow {
    window: Window,
    role: Rc<LockRole>,
}

impl LockWindow {
    /// The screen.
    pub fn lock_screen(&self) -> Screen {
        self.role.screen.clone()
    }

    /// The window.
    pub fn window(&self) -> &Window {
        &self.window
    }
}

impl std::fmt::Debug for LockWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LockWindow")
            .field(&self.role.screen)
            .finish()
    }
}

impl Deref for LockWindow {
    type Target = Window;
    fn deref(&self) -> &Window {
        &self.window
    }
}

impl PartialEq for LockWindow {
    fn eq(&self, other: &Self) -> bool {
        self.window == other.window
    }
}

impl Dispose for LockWindow {
    fn dispose(&self) {
        self.window.close();
    }
}
