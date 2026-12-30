//! HyperTK, no upstream counterpart: the per-frame pass of a window's item
//! tree. Group A (tk-items); crate-private, called by group C's windows.
//!
//! A window (group C) owns one [`ItemTreeHost`] for its content item. Its
//! draw does, in this order:
//!
//! 1. `on_frame` handlers of the window (batch-1 API), inside a batch;
//! 2. [`ItemTreeHost::frame`] with the frame's target time, which
//!    a. ticks the app clock and the window's clock to the target time
//!    (`FrameClock::tick`, each tick one batch),
//!    b. settles (`crate::reactive::settle`; nothing is pending after a
//!    batch, so this only covers changes made outside batches),
//!    c. syncs: removes the nodes of items that left the tree or were
//!    destroyed (calling `ItemContent::detach_nodes`), creates the
//!    nodes of items that entered it, and for every dirty item in tree
//!    order updates its group nodes (transform, opacity or layer, clip,
//!    visibility, child order by z) and calls its content's `sync`
//!    (`crate::item` documents the node layout);
//!    d. returns whether a clock still has tickers (animating);
//! 3. the accessibility sync (group B), when the window has a bridge;
//! 4. the scene's damage, acquire, render, present (C, batch-1 logic);
//!    another frame is requested when animating or damage remains.
//!
//! Changes made by `sync` itself are a bug (sync must not write props);
//! changes made while the host is between steps 2a and 2c are drawn by
//! this frame, and `Window::tree_changed` called meanwhile does not
//! schedule another one (C checks [`ItemTreeHost::in_frame`]).
//!
//! The sync visits only flagged items: an item is flagged (`dirty`) when
//! one of its trackers (what its group nodes and its content read, see
//! `crate::reactive::SyncSink`) may have changed or it entered the tree,
//! and its ancestors carry `subtree_dirty`. Scene nodes are only written
//! when their value changes, so the scene's damage covers exactly what
//! changed. Items that are not visible keep their flags: their content and
//! new children are built when they show.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use hypertk_core::geom::{CornerRadii, Rect, Size};
use hypertk_image::ImageLoader;
use hypertk_render::Renderer;
use hypertk_scene::{ClipNode, LayerNode, NodeId, NodeKind, OpacityNode, Scene, TransformNode};
use hypertk_text::{FontDb, Shaper};

use crate::animation::FrameClock;
use crate::item::{Item, ItemNodes, SyncContext};
use crate::reactive::{settle, untracked};

/// What one frame pass needs from the window.
pub(crate) struct FrameInput<'a> {
    /// The window's scene.
    pub(crate) scene: &'a mut Scene,
    /// The renderer (`None` in headless tests).
    pub(crate) renderer: Option<&'a mut Renderer>,
    /// The fonts.
    pub(crate) fonts: &'a FontDb,
    /// The image loader (`None` in headless tests).
    pub(crate) images: Option<&'a ImageLoader>,
    /// Device pixels per logical pixel.
    pub(crate) scale: f32,
    /// The frame's target time (`FrameTime::target`).
    pub(crate) time: Duration,
}

/// What a frame pass reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct FrameOutput {
    /// A clock still has tickers: request the next frame.
    pub(crate) animating: bool,
    /// The number of items whose nodes were updated (tests, logs).
    pub(crate) synced: usize,
}

thread_local! {
    static NEXT_HOST: Cell<u64> = const { Cell::new(0) };
    /// Transform nodes of items that left a host's tree, per host.
    static REMOVALS: RefCell<HashMap<u64, Vec<NodeId>>> = RefCell::new(HashMap::new());
}

/// Queues the removal of an item's subtree root from the scene of `host`
/// (done at the host's next frame).
pub(crate) fn queue_removal(host: u64, node: NodeId) {
    // Items may drop while the thread shuts down.
    let _ = REMOVALS.try_with(|removals| {
        removals.borrow_mut().entry(host).or_default().push(node);
    });
}

/// Forgets the queued removals of every host on this thread (an embedded
/// app dropped with its windows: docs/EMBEDDED.md section 7.4).
pub(crate) fn clear_removals() {
    let _ = REMOVALS.try_with(|removals| removals.borrow_mut().clear());
}

fn take_removals(host: u64) -> Vec<NodeId> {
    REMOVALS
        .try_with(|removals| removals.borrow_mut().remove(&host).unwrap_or_default())
        .unwrap_or_default()
}

#[allow(dead_code)]
fn has_removals(host: u64) -> bool {
    REMOVALS
        .try_with(|removals| {
            removals
                .borrow()
                .get(&host)
                .is_some_and(|list| !list.is_empty())
        })
        .unwrap_or(false)
}

/// The item tree of one window (crate-private). Its methods are the
/// contract with group C's windows (`docs/api/hypertk.md` section 7); not
/// every window type needs all of them.
pub(crate) struct ItemTreeHost {
    root: Item,
    clock: FrameClock,
    id: u64,
    top: Option<NodeId>,
    shaper: Shaper,
    in_frame: Cell<bool>,
}

impl ItemTreeHost {
    /// A host for `root` (the window's content item) ticking `clock` (the
    /// window's clock) and the app clock.
    pub(crate) fn new(root: Item, clock: FrameClock) -> ItemTreeHost {
        let id = NEXT_HOST.with(|next| {
            let id = next.get() + 1;
            next.set(id);
            id
        });
        ItemTreeHost {
            root,
            clock,
            id,
            top: None,
            shaper: Shaper::new(),
            in_frame: Cell::new(false),
        }
    }

    /// The content item.
    #[allow(dead_code)]
    pub(crate) fn root(&self) -> &Item {
        &self.root
    }

    /// The window's clock.
    #[allow(dead_code)]
    pub(crate) fn clock(&self) -> &FrameClock {
        &self.clock
    }

    /// The window was configured to `size`: the content item's width and
    /// height are set to it (assignments, so a user binding on them is
    /// replaced, as Quickshell's content item does).
    pub(crate) fn set_size(&self, size: Size) {
        crate::reactive::batch(|| {
            self.root.width.set_immediate(size.width);
            self.root.height.set_immediate(size.height);
        });
    }

    /// One frame pass (see the module documentation).
    pub(crate) fn frame(&mut self, input: FrameInput<'_>) -> FrameOutput {
        struct InFrame<'a>(&'a Cell<bool>);
        impl Drop for InFrame<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }

        self.in_frame.set(true);
        let in_frame = InFrame(&self.in_frame);
        FrameClock::app().tick(input.time);
        self.clock.tick(input.time);
        settle();

        let scene = input.scene;
        for node in take_removals(self.id) {
            if scene.contains(node) {
                scene.remove(node);
            }
        }
        let top = match self.top {
            Some(top) if scene.contains(top) => top,
            _ => {
                // A new scene (or the first frame): build everything.
                self.root.reset_subtree();
                let root = scene.root();
                let first = scene.children(root).first().copied();
                let top = match first {
                    Some(first) => scene.insert_before(first, NodeKind::Group),
                    None => scene.append(root, NodeKind::Group),
                };
                self.top = Some(top);
                top
            }
        };

        let mut pass = Pass {
            scene,
            renderer: input.renderer,
            fonts: input.fonts,
            shaper: &mut self.shaper,
            images: input.images,
            scale: input.scale,
            host: self.id,
            synced: 0,
        };
        let root = self.root.clone();
        if root.core.dirty.get() || root.core.subtree_dirty.get() || !pass.has_nodes(&root) {
            pass.visit(&root, top);
        }
        let synced = pass.synced;
        drop(in_frame);
        FrameOutput {
            animating: self.clock.is_active() || FrameClock::app().is_active(),
            synced,
        }
    }

    /// Whether the host is inside `frame` before its sync step finished.
    #[allow(dead_code)]
    pub(crate) fn in_frame(&self) -> bool {
        self.in_frame.get()
    }

    /// Whether items are dirty (a frame is needed).
    #[allow(dead_code)]
    pub(crate) fn needs_sync(&self) -> bool {
        let core = &self.root.core;
        core.dirty.get() || core.subtree_dirty.get() || has_removals(self.id)
    }

    /// The window closes: removes every item node from `scene`, tells the
    /// contents (`detach_nodes`), and leaves the tree intact (items may be
    /// shown in another window).
    pub(crate) fn detach(&mut self, scene: &mut Scene) {
        if let Some(top) = self.top.take()
            && scene.contains(top)
        {
            scene.remove(top);
        }
        for node in take_removals(self.id) {
            if scene.contains(node) {
                scene.remove(node);
            }
        }
        if self
            .root
            .core
            .nodes
            .get()
            .is_some_and(|n| n.host == self.id)
        {
            self.root.reset_subtree();
        }
    }
}

impl Drop for ItemTreeHost {
    fn drop(&mut self) {
        let _ = take_removals(self.id);
    }
}

/// The state of one sync.
struct Pass<'a> {
    scene: &'a mut Scene,
    renderer: Option<&'a mut Renderer>,
    fonts: &'a FontDb,
    shaper: &'a mut Shaper,
    images: Option<&'a ImageLoader>,
    scale: f32,
    host: u64,
    synced: usize,
}

/// What the group nodes of an item show (read by its group tracker).
struct GroupState {
    transform: hypertk_core::geom::Transform,
    visible: bool,
    group: NodeKind,
    clip: Option<ClipNode>,
}

fn read_group(item: &Item) -> GroupState {
    let opacity = item.opacity.get().clamp(0.0, 1.0);
    let visible = item.visible.get() && opacity > 0.0;
    let content = item.content();
    let effects = content
        .as_ref()
        .and_then(|content| content.group_effects(item));
    let group = match effects {
        Some((effects, bounds)) => NodeKind::Layer(LayerNode {
            opacity,
            effects,
            bounds,
        }),
        None if item.layer_enabled.get() => NodeKind::Layer(LayerNode {
            opacity,
            effects: Vec::new(),
            bounds: None,
        }),
        None => NodeKind::Opacity(OpacityNode { opacity }),
    };
    let clip = match content
        .as_ref()
        .and_then(|content| content.children_clip(item))
    {
        Some(clip) => Some(clip),
        None if item.clip.get() => Some(ClipNode {
            rect: Rect::new(0.0, 0.0, item.width.get(), item.height.get()),
            radii: CornerRadii::ZERO,
        }),
        None => None,
    };
    // The paint order is part of what the group shows: reading it here
    // makes child insertions, removals and z changes dirty this item.
    let _ = item.paint_order();
    GroupState {
        transform: item.local_transform(),
        visible,
        group,
        clip,
    }
}

impl Pass<'_> {
    fn has_nodes(&self, item: &Item) -> bool {
        item.core
            .nodes
            .get()
            .is_some_and(|nodes| nodes.host == self.host && self.scene.contains(nodes.transform))
    }

    fn set_kind(&mut self, id: NodeId, kind: NodeKind) {
        if *self.scene.kind(id) != kind {
            self.scene.set_kind(id, kind);
        }
    }

    /// Syncs `item` (and the flagged part of its subtree) under
    /// `container`; returns whether its nodes were created (the parent
    /// must order its children).
    fn visit(&mut self, item: &Item, container: NodeId) -> bool {
        let core = &item.core;
        let mut created = false;
        let mut nodes = match core.nodes.get() {
            Some(nodes) if nodes.host == self.host && self.scene.contains(nodes.transform) => nodes,
            _ => {
                created = true;
                let transform = self.scene.append(
                    container,
                    NodeKind::Transform(TransformNode {
                        transform: hypertk_core::geom::Transform::IDENTITY,
                    }),
                );
                let group = self
                    .scene
                    .append(transform, NodeKind::Opacity(OpacityNode { opacity: 1.0 }));
                let content = self.scene.append(group, NodeKind::Group);
                core.group_sink.invalidate_quiet();
                core.content_sink.invalidate_quiet();
                ItemNodes {
                    host: self.host,
                    transform,
                    group,
                    content,
                    clip: None,
                    overlay: None,
                }
            }
        };
        core.dirty.set(false);
        let mut synced = created;
        let mut order = created;
        let mut stale_clip = None;

        if core.group_sink.needs_run() {
            let state = core.group_sink.run(|| read_group(item));
            self.set_kind(
                nodes.transform,
                NodeKind::Transform(TransformNode {
                    transform: state.transform,
                }),
            );
            if self.scene.is_visible(nodes.transform) != state.visible {
                self.scene.set_visible(nodes.transform, state.visible);
            }
            self.set_kind(nodes.group, state.group);
            match (state.clip, nodes.clip) {
                (Some(clip), Some(id)) => self.set_kind(id, NodeKind::Clip(clip)),
                (Some(clip), None) => {
                    let id = match nodes.overlay {
                        Some(overlay) => self.scene.insert_before(overlay, NodeKind::Clip(clip)),
                        None => self.scene.append(nodes.group, NodeKind::Clip(clip)),
                    };
                    nodes.clip = Some(id);
                }
                (None, Some(id)) => {
                    nodes.clip = None;
                    stale_clip = Some(id);
                }
                (None, None) => {}
            }
            synced = true;
            order = true;
        }

        let visible = self.scene.is_visible(nodes.transform);
        let content = item.content();
        if visible
            && let Some(content) = content
            && core.content_sink.needs_run()
        {
            if content.has_overlay() && nodes.overlay.is_none() {
                nodes.overlay = Some(self.scene.append(nodes.group, NodeKind::Group));
            }
            let overlay = nodes.overlay;
            core.content_sink.run(|| {
                let mut cx = SyncContext {
                    scene: &mut *self.scene,
                    renderer: self.renderer.as_deref_mut(),
                    fonts: self.fonts,
                    shaper: &mut *self.shaper,
                    images: self.images,
                    scale: self.scale,
                    content: nodes.content,
                };
                content.sync(item, &mut cx);
                if let Some(overlay) = overlay {
                    cx.content = overlay;
                    content.sync_overlay(item, &mut cx);
                }
            });
            synced = true;
        }
        core.nodes.set(Some(nodes));
        if synced {
            self.synced += 1;
        }

        let child_container = nodes.clip.unwrap_or(nodes.group);
        if visible && core.subtree_dirty.replace(false) {
            let children = untracked(|| item.children());
            for child in &children {
                let child_core = &child.core;
                if (child_core.dirty.get()
                    || child_core.subtree_dirty.get()
                    || !self.has_nodes(child))
                    && self.visit(child, child_container)
                {
                    order = true;
                }
            }
        }
        if order {
            self.order_children(item, child_container, nodes);
        }
        if let Some(id) = stale_clip
            && self.scene.contains(id)
        {
            self.scene.remove(id);
        }
        created
    }

    /// Puts the transform nodes of the children that have nodes into
    /// `container` in paint order (before the overlay).
    fn order_children(&mut self, item: &Item, container: NodeId, nodes: ItemNodes) {
        let desired: Vec<NodeId> = untracked(|| item.paint_order())
            .iter()
            .filter_map(|child| child.core.nodes.get())
            .filter(|child| child.host == self.host && self.scene.contains(child.transform))
            .map(|child| child.transform)
            .collect();
        let anchor = if container == nodes.group {
            nodes.overlay
        } else {
            None
        };
        let set: HashSet<NodeId> = desired.iter().copied().collect();
        let current: Vec<NodeId> = self
            .scene
            .children(container)
            .iter()
            .copied()
            .filter(|id| set.contains(id))
            .collect();
        if current == desired {
            let siblings = self.scene.children(container);
            let placed = match (anchor, desired.last()) {
                (Some(anchor), Some(last)) => {
                    let last_index = siblings.iter().position(|id| id == last);
                    let anchor_index = siblings.iter().position(|id| *id == anchor);
                    last_index < anchor_index
                }
                _ => true,
            };
            if placed {
                return;
            }
        }
        let mut before = anchor;
        for &id in desired.iter().rev() {
            let in_place = self.scene.parent(id) == Some(container) && {
                let siblings = self.scene.children(container);
                let index = siblings.iter().position(|s| *s == id);
                let next = index.and_then(|i| siblings.get(i + 1)).copied();
                next == before
            };
            if !in_place {
                self.scene.reparent(id, container, before);
            }
            before = Some(id);
        }
    }
}

#[cfg(test)]
mod tests;
