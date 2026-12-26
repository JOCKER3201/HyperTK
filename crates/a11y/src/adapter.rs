//! HyperTK, no upstream counterpart: one window's accessibility adapter.
//!
//! Lifecycle (each step is a test, `docs/api/hypertk-a11y.md`):
//!
//! 1. [`Adapter::new`] creates an `accesskit_unix::Adapter` with an
//!    activation handler that returns `None` from `request_initial_tree`
//!    (the tree is sent asynchronously), an action handler and a
//!    deactivation handler. All three run on accesskit's thread and only
//!    send an [`AdapterEvent`] through a `hypertk_core` channel of the
//!    given event loop; `on_event` runs on the loop's thread.
//! 2. `AdapterEvent::Activated` (an assistive technology appeared): the
//!    adapter is active and needs a full tree; the owner calls
//!    [`Adapter::update`], whose closure gets `full = true` and must return
//!    every node with `root` set. Later updates get `full = false` and may
//!    hold only the changed nodes.
//! 3. `AdapterEvent::Action(request)`: an action for a node; the owner
//!    performs it on its item.
//! 4. `AdapterEvent::Deactivated`: no assistive technology any more;
//!    `update` does nothing until the next activation (then a full tree
//!    again).
//! 5. Dropping the adapter removes the window from AT-SPI.
//!
//! `update` never blocks on D-Bus: it converts the nodes and hands them to
//! `accesskit_unix::Adapter::update_if_active`, which queues them for its
//! thread.
//!
//! `accesskit` panics on a tree update that does not fit the tree (a child
//! that does not exist, a node with two parents, an orphan). The adapter
//! therefore checks every update against its own copy of the tree's shape
//! and refuses a bad one with an error in the log; a refused partial update
//! makes the adapter ask the owner for a full tree again (an
//! [`AdapterEvent::Activated`]), a refused full update leaves
//! [`Adapter::needs_full_tree`] true.
//!
//! `accesskit_unix` names the application after the executable's file name
//! and has no way to change that; [`AdapterOptions::app_name`] is therefore
//! only logged. The window's name is [`AdapterOptions::window_title`] unless
//! the root node has a name of its own.

use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;

use accesskit as ak;
use hypertk_core::{EventLoop, Registration, Sender};

use crate::convert::TreeState;
use crate::node::{ActionRequest, TreeUpdate};

/// What happened, delivered on the event loop's thread.
#[derive(Clone, PartialEq, Debug)]
pub enum AdapterEvent {
    /// An assistive technology wants the tree: send a full one.
    Activated,
    /// No assistive technology listens any more.
    Deactivated,
    /// An action request.
    Action(ActionRequest),
}

/// How to create an [`Adapter`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AdapterOptions {
    /// The application's name (AT-SPI's application name, the toolkit's
    /// app id).
    pub app_name: String,
    /// The window's title (the root node's name when the toolkit gives none).
    pub window_title: String,
}

/// What accesskit's thread tells the loop's thread.
enum Raw {
    /// The activation handler was called.
    Activated,
    /// The deactivation handler was called.
    Deactivated,
    /// An assistive technology asked for an action.
    Request(ak::ActionRequest),
    /// The adapter refused an update and wants a full tree.
    Resync,
}

/// Sends the activation to the loop's thread; the tree comes later.
struct ActivationForward(Sender<Raw>);

impl ak::ActivationHandler for ActivationForward {
    fn request_initial_tree(&mut self) -> Option<ak::TreeUpdate> {
        let _ = self.0.send(Raw::Activated);
        None
    }
}

/// Sends action requests to the loop's thread.
struct ActionForward(Sender<Raw>);

impl ak::ActionHandler for ActionForward {
    fn do_action(&mut self, request: ak::ActionRequest) {
        let _ = self.0.send(Raw::Request(request));
    }
}

/// Sends the deactivation to the loop's thread.
struct DeactivationForward(Sender<Raw>);

impl ak::DeactivationHandler for DeactivationForward {
    fn deactivate_accessibility(&mut self) {
        let _ = self.0.send(Raw::Deactivated);
    }
}

/// The adapter's state, shared with the channel's callback on the loop.
struct Inner {
    accesskit: RefCell<accesskit_unix::Adapter>,
    tree: RefCell<TreeState>,
    active: Cell<bool>,
    needs_full: Cell<bool>,
    window_title: String,
    sender: Sender<Raw>,
}

impl Inner {
    fn handle(&self, raw: Raw, on_event: &RefCell<impl FnMut(AdapterEvent)>) {
        let event = match raw {
            Raw::Activated => {
                self.active.set(true);
                self.needs_full.set(true);
                self.tree.borrow_mut().reset();
                AdapterEvent::Activated
            }
            Raw::Resync => {
                if !self.active.get() {
                    return;
                }
                self.needs_full.set(true);
                self.tree.borrow_mut().reset();
                AdapterEvent::Activated
            }
            Raw::Deactivated => {
                self.active.set(false);
                self.tree.borrow_mut().reset();
                AdapterEvent::Deactivated
            }
            Raw::Request(request) => {
                if !self.active.get() {
                    return;
                }
                let converted = self.tree.borrow().convert_request(&request);
                match converted {
                    Some(request) => AdapterEvent::Action(request),
                    None => return,
                }
            }
        };
        // No borrow is held: the callback may call back into the adapter.
        (on_event.borrow_mut())(event);
    }
}

/// The accessibility adapter of one window. `!Send` (main thread).
pub struct Adapter {
    inner: Rc<Inner>,
    /// Closes the channel (and drops the callback) with the adapter.
    _registration: Registration,
}

impl Adapter {
    /// Creates the adapter (see the module documentation). Fails only when
    /// the loop's channel cannot be created.
    pub fn new(
        event_loop: &EventLoop,
        options: AdapterOptions,
        on_event: impl FnMut(AdapterEvent) + 'static,
    ) -> io::Result<Adapter> {
        let slot: Rc<RefCell<Option<Rc<Inner>>>> = Rc::new(RefCell::new(None));
        let on_event = Rc::new(RefCell::new(on_event));
        let (sender, registration) = event_loop.channel({
            let slot = slot.clone();
            move |raw: Raw| {
                // The state is stored right after the channel exists; a
                // value cannot arrive before the loop runs again.
                let inner = slot.borrow().clone();
                if let Some(inner) = inner {
                    inner.handle(raw, &on_event);
                }
            }
        })?;
        log::debug!(
            "accessibility adapter for application '{}', window '{}'",
            options.app_name,
            options.window_title
        );
        let accesskit = accesskit_unix::Adapter::new(
            ActivationForward(sender.clone()),
            ActionForward(sender.clone()),
            DeactivationForward(sender.clone()),
        );
        let inner = Rc::new(Inner {
            accesskit: RefCell::new(accesskit),
            tree: RefCell::new(TreeState::default()),
            active: Cell::new(false),
            needs_full: Cell::new(false),
            window_title: options.window_title,
            sender,
        });
        *slot.borrow_mut() = Some(inner.clone());
        Ok(Adapter {
            inner,
            _registration: registration,
        })
    }

    /// Whether an assistive technology is listening.
    pub fn is_active(&self) -> bool {
        self.inner.active.get()
    }

    /// Whether the next update must be a full tree (true after activation
    /// until a full update was sent).
    pub fn needs_full_tree(&self) -> bool {
        self.inner.needs_full.get()
    }

    /// Sends an update if active: `build(full)` is called only then, with
    /// `full` as [`Adapter::needs_full_tree`]; a full update without `root`
    /// is a caller bug (logged, dropped, and a full tree is asked for again).
    pub fn update(&self, build: impl FnOnce(bool) -> TreeUpdate) {
        let inner = &*self.inner;
        if !inner.active.get() {
            return;
        }
        let full = inner.needs_full.get();
        let update = build(full);
        if full && update.root.is_none() {
            log::error!("the first update after activation needs a root; dropped");
            return;
        }
        let fallback = (!inner.window_title.is_empty()).then_some(inner.window_title.as_str());
        let converted = inner.tree.borrow_mut().apply(&update, full, fallback);
        match converted {
            Ok(converted) => {
                inner.accesskit.borrow_mut().update_if_active(|| converted);
                if full {
                    inner.needs_full.set(false);
                }
            }
            Err(error) => {
                log::error!("accessibility update refused: {error}");
                if !full {
                    // Ask for a full tree to replace the one the assistive
                    // technology still has. A refused full tree is not
                    // asked for again by an event: a toolkit that keeps
                    // building bad trees would loop.
                    inner.needs_full.set(true);
                    let _ = inner.sender.send(Raw::Resync);
                }
            }
        }
    }

    /// Tells AT-SPI whether the window has keyboard focus
    /// (`update_window_focus_state`).
    pub fn set_window_focused(&self, focused: bool) {
        self.inner
            .accesskit
            .borrow_mut()
            .update_window_focus_state(focused);
    }
}
