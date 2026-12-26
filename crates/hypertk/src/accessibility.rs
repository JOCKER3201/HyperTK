//! HyperTK, no upstream counterpart: items to `hypertk-a11y`. Group B
//! (tk-interaction); crate-private.
//!
//! One [`WindowAccessibility`] per window (group C creates it unless
//! `AppOptions::disable_accessibility`), holding a `hypertk_a11y::Adapter`.
//! - The window's frame pass calls [`WindowAccessibility::sync`] after the
//!   scene sync. When the adapter is active it sends a full tree after
//!   activation, else the nodes whose description (semantics, bounds,
//!   exported children) changed since the last update, and the focus.
//!   While active, one effect follows everything the exported tree reads
//!   (props of every visible item); when it changes, the window is asked
//!   for a frame and the next sync sends the difference. The node id of an
//!   item is its `ItemId`; the window node's id is the content item's id.
//! - A semantics change of an item in a window that is not drawing asks
//!   for a frame (`Window::tree_changed`), so updates are not held back by
//!   an idle window.
//! - `AdapterEvent::Action` requests are performed as `crate::semantics`
//!   documents, inside a batch; `Activated` marks the next sync full.
//! - `Window::active` changes call `set_window_focused`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::rc::{Rc, Weak};

use hypertk_a11y::{
    Action, ActionRequest, Actions, Adapter, AdapterEvent, AdapterOptions, NodeDesc, NodeId, Role,
    States, TreeUpdate,
};
use hypertk_core::EventLoop;
use hypertk_core::geom::{Point, Rect};
use hypertk_input::{Button, DeviceClass, Modifiers};

use crate::handlers::TapEvent;
use crate::item::Item;
use crate::reactive::{Effect, untracked};
use crate::window::{WeakWindow, Window};

#[cfg(test)]
mod tests;

/// What was last sent to the adapter: every exported node and the focus.
#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    pub(crate) nodes: HashMap<NodeId, NodeDesc>,
    pub(crate) focus: Option<NodeId>,
}

/// The node id of an item.
fn node_id(item: &Item) -> NodeId {
    NodeId(item.id().0)
}

/// The children of `item` in paint order, tracked (the tree's export
/// follows z changes too).
fn paint_order_tracked(item: &Item) -> Vec<Item> {
    let mut children = item.children();
    let z: Vec<f32> = children.iter().map(|c| c.z.get()).collect();
    let mut order: Vec<usize> = (0..children.len()).collect();
    order.sort_by(|&a, &b| z[a].partial_cmp(&z[b]).unwrap_or(std::cmp::Ordering::Equal));
    let sorted: Vec<Item> = order.iter().map(|&i| children[i].clone()).collect();
    children.clear();
    sorted
}

/// Whether the item has an enabled tap handler.
fn has_tap(item: &Item) -> bool {
    item.interaction
        .taps
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .any(|tap| tap.enabled.get())
}

/// Exports the subtree under `item` into `nodes`; returns the exported
/// children of `item` (its nearest exported descendants, paint order).
fn export_children(
    item: &Item,
    enabled: bool,
    nodes: &mut HashMap<NodeId, NodeDesc>,
) -> Vec<NodeId> {
    let mut out = Vec::new();
    for child in paint_order_tracked(item) {
        if child.is_destroyed() || !child.visible.get() {
            continue;
        }
        if child
            .accessible
            .props
            .get()
            .is_some_and(|props| props.ignored.get())
        {
            continue;
        }
        // Bounds depend on the geometry of the item and its ancestors.
        let _ = child.geometry();
        let child_enabled = enabled && child.enabled.get();
        let semantics = crate::semantics::merged(&child);
        let grandchildren = export_children(&child, child_enabled, nodes);
        if semantics.role == Role::Unknown && semantics.name.is_empty() {
            out.extend(grandchildren);
            continue;
        }
        let mut states = semantics.states;
        if !child_enabled {
            states = states | States::DISABLED;
        }
        if child
            .interaction
            .focus
            .get()
            .is_some_and(|f| f.on_tab.get())
        {
            states = states | States::FOCUSABLE;
        }
        let mut actions = semantics.actions;
        let activatable = child
            .accessible
            .props
            .get()
            .is_some_and(|props| props.activated.handler_count() > 0);
        if activatable || has_tap(&child) {
            actions = actions | Actions::CLICK;
        }
        if states.contains(States::FOCUSABLE) {
            actions = actions | Actions::FOCUS;
        }
        let position_in_set = child
            .accessible
            .set_position
            .get()
            .and_then(|p| p.get())
            .map(|(_, index, count)| (index + 1, count));
        let id = node_id(&child);
        nodes.insert(
            id,
            NodeDesc {
                role: semantics.role,
                name: semantics.name,
                description: semantics.description,
                value: semantics.value,
                placeholder: semantics.placeholder,
                numeric: semantics.numeric,
                text: semantics.text,
                states,
                actions,
                bounds: untracked(|| child.window_bounds()),
                children: grandchildren,
                orientation: None,
                level: None,
                position_in_set,
            },
        );
        out.push(id);
    }
    out
}

/// The exported tree of a window as it is now (tracked).
pub(crate) fn snapshot(window: &Window) -> State {
    let root = window.content_item();
    let root_id = node_id(&root);
    let mut nodes = HashMap::new();
    let children = export_children(&root, root.enabled.get(), &mut nodes);
    let size = window.size();
    nodes.insert(
        root_id,
        NodeDesc {
            role: Role::Window,
            name: window.title(),
            bounds: Rect::new(0.0, 0.0, size.width, size.height),
            children,
            ..NodeDesc::default()
        },
    );
    // The focus: the active focus item's node, else its nearest exported
    // ancestor's, else the window's.
    let mut focus = root_id;
    let mut current = window.active_focus_item();
    while let Some(item) = current {
        let id = node_id(&item);
        if nodes.contains_key(&id) {
            focus = id;
            break;
        }
        current = item.parent();
    }
    State {
        nodes,
        focus: Some(focus),
    }
}

/// The update from `since` to `now`: every node when `full`, else the
/// nodes that differ.
fn diff(now: &State, full: bool, since: &State, root: NodeId) -> TreeUpdate {
    let mut nodes: Vec<(NodeId, NodeDesc)> = now
        .nodes
        .iter()
        .filter(|(id, desc)| full || since.nodes.get(id) != Some(desc))
        .map(|(id, desc)| (*id, desc.clone()))
        .collect();
    nodes.sort_by_key(|(id, _)| *id);
    TreeUpdate {
        nodes,
        root: Some(root),
        focus: now.focus.unwrap_or(root),
    }
}

/// The update of `window`'s tree since `since` (every node when `full`;
/// the pure form of what `sync` sends).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn build_tree(window: &Window, full: bool, since: &State) -> TreeUpdate {
    let now = untracked(|| snapshot(window));
    let root = untracked(|| node_id(&window.content_item()));
    diff(&now, full, since, root)
}

/// The item with node id `id` in `root`'s tree.
fn find_item(root: &Item, id: NodeId) -> Option<Item> {
    if node_id(root) == id {
        return Some(root.clone());
    }
    root.children()
        .iter()
        .find_map(|child| find_item(child, id))
}

/// The nearest flickable at or above `item`.
fn flickable_of(item: &Item) -> Option<Rc<crate::flickable::FlickableData>> {
    let mut current = Some(item.clone());
    while let Some(node) = current {
        let flickable = node
            .interaction
            .flickable
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if flickable.is_some() {
            return flickable;
        }
        current = node.parent();
    }
    None
}

/// Performs an action request on the item it names (see
/// `crate::semantics`).
pub(crate) fn perform_action(window: &Window, request: &ActionRequest) {
    let Some(item) = untracked(|| find_item(&window.content_item(), request.target)) else {
        log::debug!("accessibility action for unknown node {:?}", request.target);
        return;
    };
    crate::reactive::batch(|| untracked(|| perform_on(&item, &request.action)));
}

fn perform_on(item: &Item, action: &Action) {
    match action {
        Action::Click => {
            let props = item.accessible.props.get().cloned();
            if let Some(props) = props
                && props.activated.handler_count() > 0
            {
                props.activated.emit(());
                return;
            }
            let tap = item
                .interaction
                .taps
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .find(|tap| tap.enabled.get_untracked());
            if let Some(tap) = tap {
                tap.tapped.emit(TapEvent {
                    position: Point::new(
                        item.width.get_untracked() / 2.0,
                        item.height.get_untracked() / 2.0,
                    ),
                    button: Button::Primary,
                    device: DeviceClass::Mouse,
                    count: 1,
                    modifiers: Modifiers::default(),
                });
            }
        }
        Action::Focus => item.force_active_focus(),
        Action::Blur => item.focus().set(false),
        Action::ScrollUp | Action::ScrollDown | Action::ScrollLeft | Action::ScrollRight => {
            if let Some(flickable) = flickable_of(item) {
                let (dx, dy) = match action {
                    Action::ScrollUp => (0.0, -1.0),
                    Action::ScrollDown => (0.0, 1.0),
                    Action::ScrollLeft => (-1.0, 0.0),
                    _ => (1.0, 0.0),
                };
                flickable.scroll_page(dx, dy);
            }
        }
        Action::ScrollIntoView => {
            let mut current = item.parent();
            while let Some(node) = current {
                let flickable = node
                    .interaction
                    .flickable
                    .borrow()
                    .as_ref()
                    .and_then(Weak::upgrade);
                if let Some(flickable) = flickable {
                    let content = &flickable.content_item;
                    let top_left = item.map_to_item(Point::ZERO, Some(content));
                    let bottom_right = item.map_to_item(
                        Point::new(item.width.get_untracked(), item.height.get_untracked()),
                        Some(content),
                    );
                    flickable.ensure_visible(Rect::new(
                        top_left.x.min(bottom_right.x),
                        top_left.y.min(bottom_right.y),
                        (bottom_right.x - top_left.x).abs(),
                        (bottom_right.y - top_left.y).abs(),
                    ));
                }
                current = node.parent();
            }
        }
        other => {
            item.accessible().action.emit(other.clone());
        }
    }
}

/// Group B's per-window accessibility bridge.
pub(crate) struct WindowAccessibility {
    inner: Rc<A11yInner>,
}

struct A11yInner {
    window: WeakWindow,
    adapter: RefCell<Option<Adapter>>,
    /// What the adapter has.
    sent: RefCell<State>,
    /// The next update must be full.
    full: Cell<bool>,
    /// Something the tree reads changed since the last sync.
    dirty: Cell<bool>,
    /// The effect that follows the tree while active.
    tracking: RefCell<Option<Effect>>,
}

impl A11yInner {
    fn on_event(self: &Rc<Self>, event: AdapterEvent) {
        match event {
            AdapterEvent::Activated => {
                self.full.set(true);
                self.dirty.set(true);
                self.start_tracking();
                if let Some(window) = self.window.upgrade() {
                    window.request_frame();
                }
            }
            AdapterEvent::Deactivated => {
                self.tracking.borrow_mut().take();
                *self.sent.borrow_mut() = State::default();
            }
            AdapterEvent::Action(request) => {
                if let Some(window) = self.window.upgrade() {
                    perform_action(&window, &request);
                }
            }
        }
    }

    fn start_tracking(self: &Rc<Self>) {
        if self.tracking.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let mut first = true;
        let effect = untracked(|| {
            crate::reactive::effect(move || {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let Some(window) = inner.window.upgrade() else {
                    return;
                };
                // Read everything the export reads.
                let _ = snapshot(&window);
                if std::mem::replace(&mut first, false) {
                    return;
                }
                inner.dirty.set(true);
                untracked(|| window.tree_changed());
            })
        });
        *self.tracking.borrow_mut() = Some(effect);
    }
}

impl WindowAccessibility {
    /// Creates the adapter for `window` (named `app_name` in AT-SPI).
    pub(crate) fn new(
        event_loop: &EventLoop,
        window: &Window,
        app_name: &str,
    ) -> io::Result<WindowAccessibility> {
        let inner = Rc::new(A11yInner {
            window: window.downgrade(),
            adapter: RefCell::new(None),
            sent: RefCell::new(State::default()),
            full: Cell::new(true),
            dirty: Cell::new(true),
            tracking: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let adapter = Adapter::new(
            event_loop,
            AdapterOptions {
                app_name: app_name.to_owned(),
                window_title: untracked(|| window.title()),
            },
            move |event| {
                if let Some(inner) = weak.upgrade() {
                    inner.on_event(event);
                }
            },
        )?;
        *inner.adapter.borrow_mut() = Some(adapter);
        Ok(WindowAccessibility { inner })
    }

    /// Sends the changes since the last sync (see the module documentation).
    pub(crate) fn sync(&self, window: &Window) {
        let inner = &self.inner;
        {
            let guard = inner.adapter.borrow();
            let Some(adapter) = guard.as_ref() else {
                return;
            };
            if !adapter.is_active() {
                return;
            }
            let full = inner.full.get() || adapter.needs_full_tree();
            if !full && !inner.dirty.get() {
                return;
            }
            let now = untracked(|| snapshot(window));
            let root = untracked(|| node_id(&window.content_item()));
            adapter.update(|full_requested| {
                let since = inner.sent.borrow();
                diff(&now, full_requested || full, &since, root)
            });
            inner.full.set(false);
            inner.dirty.set(false);
            *inner.sent.borrow_mut() = now;
        }
        if inner.tracking.borrow().is_none() {
            inner.start_tracking();
        }
    }

    /// The window gained or lost keyboard focus.
    pub(crate) fn set_window_focused(&self, focused: bool) {
        if let Some(adapter) = self.inner.adapter.borrow().as_ref() {
            adapter.set_window_focused(focused);
        }
    }
}
