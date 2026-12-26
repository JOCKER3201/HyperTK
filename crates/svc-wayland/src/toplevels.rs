//! HyperTK, no upstream counterpart: the compositor's windows, written from
//! wlr-foreign-toplevel-management-unstable-v1 (version 3) and
//! ext-foreign-toplevel-list-v1 (version 1). Owner: svc-wayland-capture.
//!
//! **Behaviour** (QML's `ToplevelManager` as Quickshell documents and does
//! it; observed, never translated):
//!
//! - A [`Toplevel`] appears with `zwlr_foreign_toplevel_manager_v1.toplevel`
//!   and is announced ([`ToplevelsChange::Added`]) at its first `done`, with
//!   the app id, title, states, outputs and parent of that `done`; later
//!   `done`s announce [`ToplevelsChange::Changed`] when anything differs.
//!   `closed` removes it ([`ToplevelsChange::Removed`]; the handle is
//!   destroyed, [`Toplevel::is_closed`] turns true, its requests do
//!   nothing). The manager's `finished` ends everything
//!   ([`ToplevelsChange::Finished`] after removing every toplevel).
//! - The active toplevel is the one whose state has `activated`; when it
//!   changes, [`ToplevelsChange::ActiveChanged`] follows the toplevels'
//!   changes of the same `done`. No toplevel activated (a layer surface took
//!   the keyboard): `None`.
//! - `output_enter`/`output_leave` carry `wl_output` proxies of the caller's
//!   connection (the ones `hypertk::Screens` bound); `parent` (version 3)
//!   names another handle or none.
//! - With ext-foreign-toplevel-list, each ext handle is paired with the wlr
//!   handle of the same window to give [`Toplevel::identifier`] (Hyprland
//!   0.57.2: the window's `stableId` in hex, as `j/clients` reports it) and
//!   the ext handle for ext-image-capture-source. Pairing rule: when an ext
//!   handle's first `done` arrives, it pairs with the unpaired wlr toplevel
//!   with the same app id and title (the oldest of several); an ext handle
//!   without a match waits and is tried again at each wlr `done`. An ext
//!   handle whose window closed (wlr `closed` came first) pairs with no
//!   other window while it waits for its own `closed`.
//! - Requests: `activate(seat)`, `close`, `set_maximized`/`unset_maximized`,
//!   `set_minimized`/`unset_minimized`, `set_fullscreen(output)` /
//!   `unset_fullscreen` (version 2), `set_rectangle(surface, x, y, w, h)`
//!   (the minimise animation's target in the surface's coordinates).
//!
//! Bound on the caller's connection (crate docs): manager versions `1..=3`,
//! list version `1`. The manager is stopped (`stop`) when the last
//! [`Toplevels`] handle is dropped.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use hypertk_core::Subscription;
use hypertk_core::geom::IRect;
use hypertk_protocols::{
    GlobalList, ext_foreign_toplevel_list_v1 as ext, wayland,
    wlr_foreign_toplevel_management_unstable_v1 as wlr,
};
use hypertk_wayland_client::{Connection, Proxy, Sp};

use crate::error::Error;

/// The states of a toplevel (`zwlr_foreign_toplevel_handle_v1.state`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ToplevelState {
    /// It has the keyboard focus (`activated`).
    pub activated: bool,
    /// Maximised.
    pub maximized: bool,
    /// Minimised.
    pub minimized: bool,
    /// Fullscreen.
    pub fullscreen: bool,
}

impl ToplevelState {
    /// From the `state` event's array of native-endian `u32`s.
    fn from_array(array: &[u8]) -> ToplevelState {
        let mut state = ToplevelState::default();
        for chunk in array.as_chunks::<4>().0 {
            let value = u32::from_ne_bytes(*chunk);
            match wlr::ZwlrForeignToplevelHandleV1State(value) {
                wlr::ZwlrForeignToplevelHandleV1State::MAXIMIZED => state.maximized = true,
                wlr::ZwlrForeignToplevelHandleV1State::MINIMIZED => state.minimized = true,
                wlr::ZwlrForeignToplevelHandleV1State::ACTIVATED => state.activated = true,
                wlr::ZwlrForeignToplevelHandleV1State::FULLSCREEN => state.fullscreen = true,
                _ => {}
            }
        }
        state
    }
}

/// What changed in [`Toplevels`].
#[derive(Clone, Debug, PartialEq)]
pub enum ToplevelsChange {
    /// A toplevel appeared (at its first `done`).
    Added(Toplevel),
    /// Its app id, title, states, outputs, parent or identifier changed.
    Changed(Toplevel),
    /// It closed.
    Removed(Toplevel),
    /// The activated toplevel changed (after the changes of the same
    /// `done`).
    ActiveChanged(Option<Toplevel>),
    /// The compositor finished the manager; the list is empty.
    Finished,
}

/// A shared callback.
type Callback<E> = Rc<RefCell<dyn FnMut(&E)>>;

/// A list of callbacks with subscription ids (callbacks run outside every
/// borrow; one that is running is skipped by a nested emission).
struct Callbacks<E: ?Sized> {
    next: Cell<u64>,
    list: RefCell<Vec<(u64, Callback<E>)>>,
}

impl<E: ?Sized + 'static> Callbacks<E> {
    fn new() -> Rc<Callbacks<E>> {
        Rc::new(Callbacks {
            next: Cell::new(1),
            list: RefCell::new(Vec::new()),
        })
    }

    fn subscribe(self: &Rc<Self>, callback: impl FnMut(&E) + 'static) -> Subscription {
        let id = self.next.get();
        self.next.set(id + 1);
        self.list
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        let weak = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(callbacks) = weak.upgrade() {
                let removed = {
                    let mut list = callbacks.list.borrow_mut();
                    list.iter()
                        .position(|(other, _)| *other == id)
                        .map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    fn emit(&self, event: &E) {
        let snapshot: Vec<(u64, Callback<E>)> = self.list.borrow().clone();
        for (id, callback) in snapshot {
            let present = self.list.borrow().iter().any(|(other, _)| *other == id);
            if !present {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(event);
            }
        }
    }
}

/// The values of one `done`.
#[derive(Clone, Default)]
struct Values {
    app_id: String,
    title: String,
    state: ToplevelState,
    outputs: Vec<Proxy>,
    /// The parent's id (resolved through the manager's toplevels).
    parent: Option<u64>,
}

impl PartialEq for Values {
    fn eq(&self, other: &Self) -> bool {
        self.app_id == other.app_id
            && self.title == other.title
            && self.state == other.state
            && self.parent == other.parent
            && self.outputs.len() == other.outputs.len()
            && self.outputs.iter().zip(&other.outputs).all(|(a, b)| a == b)
    }
}

static NEXT_TOPLEVEL_ID: AtomicU64 = AtomicU64::new(1);

struct ToplevelInner {
    id: u64,
    /// The manager's toplevels, to resolve the parent.
    manager: Weak<ManagerInner>,
    wlr: RefCell<Option<Sp<wlr::CcZwlrForeignToplevelHandleV1>>>,
    ext: RefCell<Option<Sp<ext::CcExtForeignToplevelHandleV1>>>,
    identifier: RefCell<Option<String>>,
    /// The values of the last `done`.
    current: RefCell<Values>,
    /// The values being collected for the next `done`.
    pending: RefCell<Values>,
    announced: Cell<bool>,
    closed: Cell<bool>,
}

/// One window. A handle: clones are the same toplevel, equality is
/// identity; it stays valid (with its last values) after it closed.
/// `!Send`.
#[derive(Clone)]
pub struct Toplevel {
    inner: Rc<ToplevelInner>,
}

impl PartialEq for Toplevel {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for Toplevel {}

impl fmt::Debug for Toplevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let current = self.inner.current.borrow();
        f.debug_struct("Toplevel")
            .field("id", &self.inner.id)
            .field("app_id", &current.app_id)
            .field("title", &current.title)
            .field("state", &current.state)
            .field("closed", &self.inner.closed.get())
            .finish_non_exhaustive()
    }
}

/// An ext handle and what it announced.
struct ExtEntry {
    handle: Sp<ext::CcExtForeignToplevelHandleV1>,
    app_id: String,
    title: String,
    identifier: String,
    /// Its first `done` arrived.
    done: bool,
    /// The wlr toplevel it is paired with.
    paired: Option<Weak<ToplevelInner>>,
    /// Its window closed (wlr `closed`) before the ext handle's own
    /// `closed`: it names that window and pairs with no other.
    orphaned: bool,
}

#[derive(Default)]
struct ManagerState {
    /// Every live wlr handle, in creation order (announced or not).
    all: Vec<Toplevel>,
    /// The announced toplevels, in announcement order.
    announced: Vec<Toplevel>,
    active: Option<Toplevel>,
    ext: Vec<ExtEntry>,
    finished: bool,
}

struct ManagerInner {
    manager: Sp<wlr::CcZwlrForeignToplevelManagerV1>,
    list: Option<Sp<ext::CcExtForeignToplevelListV1>>,
    state: RefCell<ManagerState>,
    callbacks: Rc<Callbacks<ToplevelsChange>>,
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        let state = std::mem::take(&mut *self.state.borrow_mut());
        if !state.finished {
            self.manager.send_stop();
        }
        for toplevel in state.all {
            toplevel.inner.closed.set(true);
            if let Some(handle) = toplevel.inner.wlr.borrow_mut().take() {
                handle.send_destroy();
            }
            drop(toplevel.inner.ext.borrow_mut().take());
        }
        for entry in state.ext {
            entry.handle.send_destroy();
        }
        if let Some(list) = &self.list {
            list.send_stop();
            list.send_destroy();
        }
    }
}

/// The compositor's windows. Cheap to clone (an `Rc`); `!Send`.
#[derive(Clone)]
pub struct Toplevels {
    inner: Rc<ManagerInner>,
}

impl fmt::Debug for Toplevels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Toplevels")
            .field("version", &self.version())
            .field("toplevels", &self.inner.state.borrow().announced.len())
            .finish_non_exhaustive()
    }
}

impl Toplevels {
    /// Binds `zwlr_foreign_toplevel_manager_v1` (`1..=3`; without it
    /// [`Error::Bind`]) and, when present, `ext_foreign_toplevel_list_v1`
    /// (`1`) on `conn`. The toplevels arrive while the connection is
    /// dispatched.
    pub fn new(conn: &Connection, globals: &GlobalList) -> Result<Toplevels, Error> {
        let _ = conn;
        let manager = wlr::CcZwlrForeignToplevelManagerV1::new(
            globals.bind(&wlr::ZWLR_FOREIGN_TOPLEVEL_MANAGER_V1_INTERFACE, 1..=3)?,
        );
        let list = globals
            .bind(&ext::EXT_FOREIGN_TOPLEVEL_LIST_V1_INTERFACE, 1..=1)
            .ok()
            .map(ext::CcExtForeignToplevelListV1::new);
        let inner = Rc::new(ManagerInner {
            manager,
            list,
            state: RefCell::new(ManagerState::default()),
            callbacks: Callbacks::new(),
        });
        let weak = Rc::downgrade(&inner);
        inner.manager.set_toplevel(move |_, proxy| {
            if let Some(inner) = weak.upgrade() {
                new_wlr_handle(&inner, proxy.clone());
            }
        });
        let weak = Rc::downgrade(&inner);
        inner.manager.set_finished(move |_| {
            if let Some(inner) = weak.upgrade() {
                finished(&inner);
            }
        });
        if let Some(list) = &inner.list {
            let weak = Rc::downgrade(&inner);
            list.set_toplevel(move |_, proxy| {
                if let Some(inner) = weak.upgrade() {
                    new_ext_handle(&inner, proxy.clone());
                }
            });
            list.set_finished(|list| list.send_destroy());
        }
        Ok(Toplevels { inner })
    }

    /// The bound manager version.
    pub fn version(&self) -> u32 {
        self.inner.manager.version()
    }

    /// Whether ext-foreign-toplevel-list is bound (identifiers, ext capture
    /// sources).
    pub fn has_ext_list(&self) -> bool {
        self.inner.list.is_some()
    }

    /// The announced toplevels, in the order they appeared.
    pub fn list(&self) -> Vec<Toplevel> {
        self.inner.state.borrow().announced.clone()
    }

    /// The activated toplevel (QML's `activeToplevel`).
    pub fn active(&self) -> Option<Toplevel> {
        self.inner.state.borrow().active.clone()
    }

    /// The toplevel with this [`Toplevel::id`].
    pub fn find_by_id(&self, id: u64) -> Option<Toplevel> {
        self.inner
            .state
            .borrow()
            .announced
            .iter()
            .find(|t| t.inner.id == id)
            .cloned()
    }

    /// The toplevel with this ext-foreign-toplevel-list identifier
    /// (Hyprland: a client's `stableId`).
    pub fn find_by_identifier(&self, identifier: &str) -> Option<Toplevel> {
        self.inner
            .state
            .borrow()
            .announced
            .iter()
            .find(|t| t.inner.identifier.borrow().as_deref() == Some(identifier))
            .cloned()
    }

    /// Whether the compositor finished the manager.
    pub fn is_finished(&self) -> bool {
        self.inner.state.borrow().finished
    }

    /// Calls `callback` after each change, in subscription order.
    pub fn subscribe(&self, callback: impl FnMut(&ToplevelsChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

/// Runs the callbacks for `changes` (no borrow is held).
fn emit(inner: &Rc<ManagerInner>, changes: Vec<ToplevelsChange>) {
    let callbacks = inner.callbacks.clone();
    for change in changes {
        callbacks.emit(&change);
    }
}

fn find_toplevel(
    inner: &ManagerInner,
    handle: &wlr::CcZwlrForeignToplevelHandleV1,
) -> Option<Toplevel> {
    let id = handle.proxy()?.id();
    inner
        .state
        .borrow()
        .all
        .iter()
        .find(|t| {
            t.inner
                .wlr
                .borrow()
                .as_ref()
                .and_then(|h| h.proxy())
                .is_some_and(|p| p.id() == id)
        })
        .cloned()
}

fn new_wlr_handle(inner: &Rc<ManagerInner>, proxy: Proxy) {
    let handle = wlr::CcZwlrForeignToplevelHandleV1::new(proxy);
    let toplevel = Toplevel {
        inner: Rc::new(ToplevelInner {
            id: NEXT_TOPLEVEL_ID.fetch_add(1, Ordering::Relaxed),
            manager: Rc::downgrade(inner),
            wlr: RefCell::new(Some(handle.clone())),
            ext: RefCell::new(None),
            identifier: RefCell::new(None),
            current: RefCell::new(Values::default()),
            pending: RefCell::new(Values::default()),
            announced: Cell::new(false),
            closed: Cell::new(false),
        }),
    };
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_title(move |_, title| {
        if let Some(t) = weak.upgrade() {
            t.pending.borrow_mut().title = title.to_owned();
        }
    });
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_app_id(move |_, app_id| {
        if let Some(t) = weak.upgrade() {
            t.pending.borrow_mut().app_id = app_id.to_owned();
        }
    });
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_state(move |_, array| {
        if let Some(t) = weak.upgrade() {
            t.pending.borrow_mut().state = ToplevelState::from_array(array);
        }
    });
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_output_enter(move |_, output| {
        if let (Some(t), Some(output)) = (weak.upgrade(), output) {
            let mut pending = t.pending.borrow_mut();
            if !pending.outputs.contains(output) {
                pending.outputs.push(output.clone());
            }
        }
    });
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_output_leave(move |_, output| {
        if let (Some(t), Some(output)) = (weak.upgrade(), output) {
            t.pending.borrow_mut().outputs.retain(|o| o != output);
        }
    });
    let weak = Rc::downgrade(&toplevel.inner);
    handle.set_parent(move |_, parent| {
        let Some(t) = weak.upgrade() else {
            return;
        };
        let parent_id = parent.and_then(|proxy| {
            let manager = t.manager.upgrade()?;
            let state = manager.state.borrow();
            state
                .all
                .iter()
                .find(|other| {
                    other
                        .inner
                        .wlr
                        .borrow()
                        .as_ref()
                        .and_then(|h| h.proxy())
                        .is_some_and(|p| p.id() == proxy.id())
                })
                .map(|other| other.inner.id)
        });
        t.pending.borrow_mut().parent = parent_id;
    });
    let weak = Rc::downgrade(inner);
    handle.set_done(move |handle| {
        if let Some(inner) = weak.upgrade()
            && let Some(toplevel) = find_toplevel(&inner, handle)
        {
            wlr_done(&inner, &toplevel);
        }
    });
    let weak = Rc::downgrade(inner);
    handle.set_closed(move |handle| {
        if let Some(inner) = weak.upgrade()
            && let Some(toplevel) = find_toplevel(&inner, handle)
        {
            wlr_closed(&inner, &toplevel);
        }
    });
    inner.state.borrow_mut().all.push(toplevel);
}

fn wlr_done(inner: &Rc<ManagerInner>, toplevel: &Toplevel) {
    let t = &toplevel.inner;
    let values = t.pending.borrow().clone();
    let mut changes = Vec::new();
    let changed = *t.current.borrow() != values;
    *t.current.borrow_mut() = values.clone();
    if !t.announced.get() {
        t.announced.set(true);
        inner.state.borrow_mut().announced.push(toplevel.clone());
        // An ext handle may already wait for this window.
        let paired = try_pair(inner);
        changes.push(ToplevelsChange::Added(toplevel.clone()));
        changes.extend(
            paired
                .into_iter()
                .filter(|p| p != toplevel)
                .map(ToplevelsChange::Changed),
        );
    } else {
        let paired = try_pair(inner);
        if changed || paired.contains(toplevel) {
            changes.push(ToplevelsChange::Changed(toplevel.clone()));
        }
        changes.extend(
            paired
                .into_iter()
                .filter(|p| p != toplevel)
                .map(ToplevelsChange::Changed),
        );
    }
    {
        let mut state = inner.state.borrow_mut();
        let was = state.active.clone();
        if values.state.activated {
            state.active = Some(toplevel.clone());
        } else if state.active.as_ref() == Some(toplevel) {
            state.active = None;
        }
        if state.active != was {
            changes.push(ToplevelsChange::ActiveChanged(state.active.clone()));
        }
    }
    emit(inner, changes);
}

fn wlr_closed(inner: &Rc<ManagerInner>, toplevel: &Toplevel) {
    let mut changes = Vec::new();
    remove_toplevel(inner, toplevel, &mut changes);
    emit(inner, changes);
}

/// Removes a closed toplevel and destroys its handle.
fn remove_toplevel(
    inner: &Rc<ManagerInner>,
    toplevel: &Toplevel,
    changes: &mut Vec<ToplevelsChange>,
) {
    let t = &toplevel.inner;
    t.closed.set(true);
    if let Some(handle) = t.wlr.borrow_mut().take() {
        handle.send_destroy();
    }
    drop(t.ext.borrow_mut().take());
    let mut state = inner.state.borrow_mut();
    state.all.retain(|other| other != toplevel);
    for entry in &mut state.ext {
        if entry
            .paired
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|p| Rc::ptr_eq(&p, t))
        {
            entry.paired = None;
            entry.orphaned = true;
        }
    }
    let was_announced = state.announced.contains(toplevel);
    state.announced.retain(|other| other != toplevel);
    if was_announced {
        changes.push(ToplevelsChange::Removed(toplevel.clone()));
    }
    if state.active.as_ref() == Some(toplevel) {
        state.active = None;
        changes.push(ToplevelsChange::ActiveChanged(None));
    }
}

fn finished(inner: &Rc<ManagerInner>) {
    let all = {
        let mut state = inner.state.borrow_mut();
        state.finished = true;
        state.all.clone()
    };
    let mut changes = Vec::new();
    for toplevel in all {
        remove_toplevel(inner, &toplevel, &mut changes);
    }
    changes.push(ToplevelsChange::Finished);
    emit(inner, changes);
}

fn new_ext_handle(inner: &Rc<ManagerInner>, proxy: Proxy) {
    let handle = ext::CcExtForeignToplevelHandleV1::new(proxy);
    let id = handle.proxy().map_or(0, |p| p.id());
    let weak = Rc::downgrade(inner);
    let with_entry = move |f: &dyn Fn(&mut ExtEntry)| {
        if let Some(inner) = weak.upgrade() {
            let mut state = inner.state.borrow_mut();
            if let Some(entry) = state
                .ext
                .iter_mut()
                .find(|e| e.handle.proxy().is_some_and(|p| p.id() == id))
            {
                f(entry);
            }
        }
    };
    let set = with_entry.clone();
    handle.set_title(move |_, title| set(&|e| e.title = title.to_owned()));
    let set = with_entry.clone();
    handle.set_app_id(move |_, app_id| set(&|e| e.app_id = app_id.to_owned()));
    let set = with_entry.clone();
    handle.set_identifier(move |_, identifier| set(&|e| e.identifier = identifier.to_owned()));
    let weak = Rc::downgrade(inner);
    handle.set_done(move |_| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        {
            let mut state = inner.state.borrow_mut();
            if let Some(entry) = state
                .ext
                .iter_mut()
                .find(|e| e.handle.proxy().is_some_and(|p| p.id() == id))
            {
                entry.done = true;
            }
        }
        let paired = try_pair(&inner);
        emit(
            &inner,
            paired.into_iter().map(ToplevelsChange::Changed).collect(),
        );
    });
    let weak = Rc::downgrade(inner);
    handle.set_closed(move |handle| {
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let entry = {
            let mut state = inner.state.borrow_mut();
            state
                .ext
                .iter()
                .position(|e| e.handle.proxy().is_some_and(|p| p.id() == id))
                .map(|index| state.ext.remove(index))
        };
        if let Some(entry) = entry
            && let Some(toplevel) = entry.paired.as_ref().and_then(Weak::upgrade)
        {
            drop(toplevel.ext.borrow_mut().take());
        }
        handle.send_destroy();
    });
    inner.state.borrow_mut().ext.push(ExtEntry {
        handle,
        app_id: String::new(),
        title: String::new(),
        identifier: String::new(),
        done: false,
        paired: None,
        orphaned: false,
    });
}

/// Pairs waiting ext handles with unpaired announced wlr toplevels (same
/// app id and title, the oldest first); returns the announced toplevels
/// that got an identifier.
fn try_pair(inner: &Rc<ManagerInner>) -> Vec<Toplevel> {
    let mut paired = Vec::new();
    let mut state = inner.state.borrow_mut();
    let ManagerState { all, ext, .. } = &mut *state;
    for entry in ext
        .iter_mut()
        .filter(|e| e.done && e.paired.is_none() && !e.orphaned)
    {
        let candidate = all.iter().find(|t| {
            let i = &t.inner;
            if !i.announced.get() || i.ext.borrow().is_some() {
                return false;
            }
            let current = i.current.borrow();
            current.app_id == entry.app_id && current.title == entry.title
        });
        if let Some(toplevel) = candidate {
            *toplevel.inner.ext.borrow_mut() = Some(entry.handle.clone());
            *toplevel.inner.identifier.borrow_mut() = Some(entry.identifier.clone());
            entry.paired = Some(Rc::downgrade(&toplevel.inner));
            paired.push(toplevel.clone());
        }
    }
    paired
}

impl Toplevel {
    /// A process-wide id (from 1, never reused).
    pub fn id(&self) -> u64 {
        self.inner.id
    }

    /// The app id (`""` when the client set none).
    pub fn app_id(&self) -> String {
        self.inner.current.borrow().app_id.clone()
    }

    /// The title.
    pub fn title(&self) -> String {
        self.inner.current.borrow().title.clone()
    }

    /// The states.
    pub fn state(&self) -> ToplevelState {
        self.inner.current.borrow().state
    }

    /// The `wl_output` proxies it is on, in the order it entered them.
    pub fn outputs(&self) -> Vec<Proxy> {
        self.inner.current.borrow().outputs.clone()
    }

    /// Its parent toplevel (version 3), if any and still open.
    pub fn parent(&self) -> Option<Toplevel> {
        let parent = self.inner.current.borrow().parent?;
        let manager = self.inner.manager.upgrade()?;
        let state = manager.state.borrow();
        state.all.iter().find(|t| t.inner.id == parent).cloned()
    }

    /// The ext-foreign-toplevel-list identifier of the paired ext handle.
    pub fn identifier(&self) -> Option<String> {
        self.inner.identifier.borrow().clone()
    }

    /// The wlr handle (capture by handle); `None` once closed.
    pub fn wlr_handle(&self) -> Option<Proxy> {
        self.inner.wlr.borrow().as_ref().and_then(|h| h.proxy())
    }

    /// The paired ext handle (ext-image-capture-source); `None` without one
    /// or once closed.
    pub fn ext_handle(&self) -> Option<Proxy> {
        self.inner.ext.borrow().as_ref().and_then(|h| h.proxy())
    }

    /// Whether it closed.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }

    fn handle(&self) -> Option<Sp<wlr::CcZwlrForeignToplevelHandleV1>> {
        self.inner.wlr.borrow().clone()
    }

    /// Asks the compositor to activate it for `seat` (the `App`'s seat).
    pub fn activate(&self, seat: &Sp<wayland::CcWlSeat>) {
        if let Some(handle) = self.handle() {
            handle.send_activate(seat);
        }
    }

    /// Asks the client to close it.
    pub fn close(&self) {
        if let Some(handle) = self.handle() {
            handle.send_close();
        }
    }

    /// Maximises or restores it.
    pub fn set_maximized(&self, maximized: bool) {
        if let Some(handle) = self.handle() {
            if maximized {
                handle.send_set_maximized();
            } else {
                handle.send_unset_maximized();
            }
        }
    }

    /// Minimises or restores it.
    pub fn set_minimized(&self, minimized: bool) {
        if let Some(handle) = self.handle() {
            if minimized {
                handle.send_set_minimized();
            } else {
                handle.send_unset_minimized();
            }
        }
    }

    /// Makes it fullscreen (on `output`, a `wl_output` proxy, when given)
    /// or leaves fullscreen; nothing below manager version 2.
    pub fn set_fullscreen(&self, fullscreen: bool, output: Option<&Proxy>) {
        let Some(handle) = self.handle() else {
            return;
        };
        if handle.version() < 2 {
            return;
        }
        if fullscreen {
            // A wrapper names the caller's wl_output without taking over its
            // events.
            let output = output.map(|o| wayland::CcWlOutput::new(o.create_wrapper()));
            handle.send_set_fullscreen(output.as_deref());
            // The wrapper only names the output: dropping it sends nothing.
            if let Some(proxy) = output.and_then(|o| o.proxy()) {
                proxy.destroy();
            }
        } else {
            handle.send_unset_fullscreen();
        }
    }

    /// Where it minimises to: `rect` in `surface`'s coordinates (a dock
    /// icon).
    pub fn set_rectangle(&self, surface: &Sp<wayland::CcWlSurface>, rect: IRect) {
        if let Some(handle) = self.handle() {
            handle.send_set_rectangle(surface, rect.x, rect.y, rect.width, rect.height);
        }
    }
}
