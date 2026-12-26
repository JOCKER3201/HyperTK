//! HyperTK, no upstream counterpart: the tree, bounds, damage and walk.
//!
//! Coordinates: a node's *local* coordinates are those of its parent's
//! children, the space the node is positioned in. A node's own `Transform`,
//! `Clip`, `Opacity` or `Layer` applies to its children, not to itself: so
//! [`Scene::world_transform`] and [`WalkState::transform`] of a transform
//! node do not include its own transform, its [`Scene::local_bounds`] are
//! its children's bounds mapped through it, and a clip node's
//! [`WalkState::clips`] do not contain its own clip.

use std::cell::Cell;

use hypertk_core::geom::{CornerRadii, Rect, Region, Transform};

use crate::nodes::{Effect, LayerNode, NodeKind};

/// A node of one [`Scene`]: an arena index with a generation, so a stale id
/// never reaches a new node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId {
    index: u32,
    generation: u32,
}

/// A clip in effect during a walk.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WorldClip {
    /// The clip rectangle in the clip node's local coordinates.
    pub rect: Rect,
    /// Its corner radii.
    pub radii: CornerRadii,
    /// The clip node's local-to-root transform.
    pub transform: Transform,
    /// The root-space bounding box of this clip intersected with all outer
    /// clips (a scissor for it).
    pub bounds: Rect,
}

/// The state at a node during [`Scene::walk`].
#[derive(Clone, PartialEq, Debug)]
pub struct WalkState {
    /// Local-to-root transform.
    pub transform: Transform,
    /// Product of the opacities of enclosing opacity nodes (layers start
    /// again at 1 inside: their opacity applies when compositing).
    pub opacity: f32,
    /// Enclosing clips, outermost first (reset inside a layer to the
    /// layer's own bounds).
    pub clips: Vec<WorldClip>,
    /// The node's root-space bounds, clipped.
    pub bounds: Rect,
    /// Depth below the root (the root is 0).
    pub depth: u32,
}

/// What [`Scene::walk`] does after [`Visitor::enter`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WalkControl {
    /// Visit the children.
    Continue,
    /// Skip the children (and their `leave`), go on with the next sibling.
    SkipChildren,
    /// End the walk.
    Stop,
}

/// Visits nodes in paint order (back to front): `enter` before the
/// children, `leave` after them.
pub trait Visitor {
    /// A node is entered. Invisible nodes and nodes whose clipped bounds
    /// are empty are not entered.
    fn enter(&mut self, id: NodeId, kind: &NodeKind, state: &WalkState) -> WalkControl;

    /// A node's children are done (also called after
    /// [`WalkControl::SkipChildren`], so every entered node is left unless
    /// the walk stops).
    fn leave(&mut self, id: NodeId, kind: &NodeKind, state: &WalkState) {
        let _ = (id, kind, state);
    }
}

/// One node in the arena.
struct Node {
    kind: NodeKind,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    visible: bool,
    /// Cached [`Scene::local_bounds`]; `None` when stale.
    bounds: Cell<Option<Rect>>,
}

/// An arena slot: the generation of the node it holds (or held last).
struct Slot {
    generation: u32,
    node: Option<Node>,
}

/// The retained render tree of one window.
///
/// `!Send` and `!Sync`: the bounds cache uses `Cell`, text nodes share
/// glyph runs through `Rc`.
pub struct Scene {
    slots: Vec<Slot>,
    free: Vec<u32>,
    root: NodeId,
    live: usize,
    /// Accumulated damage, merged as it comes in (root coordinates).
    damage: Vec<Rect>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene::new()
    }
}

/// The area of a rectangle (0 when empty).
fn area(r: Rect) -> f32 {
    if r.is_empty() {
        0.0
    } else {
        r.width * r.height
    }
}

fn intersect(a: Rect, b: Rect) -> Rect {
    a.intersection(b).unwrap_or(Rect::ZERO)
}

/// Grows `rect` by the reach of a layer's effects, in order.
fn grow_by_effects(effects: &[Effect], rect: Rect) -> Rect {
    let mut out = rect;
    for effect in effects {
        match *effect {
            Effect::Blur { radius } => {
                if !out.is_empty() {
                    let r = radius.max(0.0);
                    out = out.inflate(r, r);
                }
            }
            Effect::DropShadow {
                offset,
                blur,
                spread,
                ..
            } => {
                if !out.is_empty() {
                    let reach = (blur + spread).max(0.0);
                    out = out.union(out.translate(offset.x, offset.y).inflate(reach, reach));
                }
            }
            Effect::RectangularShadow {
                rect,
                offset,
                blur,
                spread,
                ..
            } => {
                if !rect.is_empty() {
                    let reach = (blur + spread).max(0.0);
                    out = out.union(rect.translate(offset.x, offset.y).inflate(reach, reach));
                }
            }
            Effect::Colorize { .. } | Effect::Mask { .. } => {}
        }
    }
    out
}

/// The offscreen area of a layer whose children cover `children`, in the
/// layer's local coordinates (LayerNode::bounds, or the children's bounds
/// grown by the effects).
fn layer_area(layer: &LayerNode, children: Rect) -> Rect {
    match layer.bounds {
        Some(b) => b,
        None => grow_by_effects(&layer.effects, children),
    }
}

/// The bounds a node's own content covers, local coordinates.
fn content_bounds(kind: &NodeKind) -> Rect {
    match kind {
        NodeKind::Rect(r) => {
            if r.rect.is_empty() {
                Rect::ZERO
            } else if r.antialiasing {
                r.rect.inflate(0.5, 0.5)
            } else {
                r.rect
            }
        }
        NodeKind::Image(i) => i.rect,
        NodeKind::Shader(s) => s.rect,
        NodeKind::Text(t) => {
            let mut out = Rect::ZERO;
            for run in t.runs.iter() {
                let m = run.metrics;
                let ink = Rect::new(
                    t.origin.x + run.origin.x.min(run.origin.x + run.advance),
                    t.origin.y + run.origin.y - m.ascent,
                    run.advance.abs(),
                    m.ascent + m.descent,
                );
                out = out.union(ink);
            }
            for d in &t.decorations {
                out = out.union(d.translate(t.origin.x, t.origin.y));
            }
            out
        }
        NodeKind::Group
        | NodeKind::Clip(_)
        | NodeKind::Layer(_)
        | NodeKind::Transform(_)
        | NodeKind::Opacity(_) => Rect::ZERO,
    }
}

/// Merges `rect` into a damage list: rectangles whose bounding box costs
/// no more area than the two apart (one contains the other, or they
/// overlap or touch along a whole edge) become that bounding box, until no
/// pair merges any more.
fn merge_damage(list: &mut Vec<Rect>, rect: Rect) {
    if rect.is_empty() {
        return;
    }
    let mut current = rect;
    loop {
        let found = list.iter().position(|&other| {
            let union = other.union(current);
            area(union) <= area(other) + area(current)
        });
        match found {
            Some(i) => {
                current = list.swap_remove(i).union(current);
            }
            None => break,
        }
    }
    list.push(current);
}

impl Scene {
    /// A scene with an empty root group.
    pub fn new() -> Scene {
        let mut scene = Scene {
            slots: Vec::new(),
            free: Vec::new(),
            root: NodeId {
                index: 0,
                generation: 0,
            },
            live: 0,
            damage: Vec::new(),
        };
        scene.root = scene.alloc(NodeKind::Group, None);
        scene
    }

    fn alloc(&mut self, kind: NodeKind, parent: Option<NodeId>) -> NodeId {
        let node = Node {
            kind,
            parent,
            children: Vec::new(),
            visible: true,
            bounds: Cell::new(None),
        };
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            NodeId {
                index,
                generation: slot.generation,
            }
        } else {
            let index = u32::try_from(self.slots.len()).expect("scene arena full");
            self.slots.push(Slot {
                generation: 0,
                node: Some(node),
            });
            NodeId {
                index,
                generation: 0,
            }
        }
    }

    fn get(&self, id: NodeId) -> Option<&Node> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation {
            slot.node.as_ref()
        } else {
            None
        }
    }

    fn node(&self, id: NodeId) -> &Node {
        self.get(id)
            .unwrap_or_else(|| panic!("stale or foreign scene node id {id:?}"))
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        let slot = self
            .slots
            .get_mut(id.index as usize)
            .filter(|slot| slot.generation == id.generation);
        slot.and_then(|slot| slot.node.as_mut())
            .unwrap_or_else(|| panic!("stale or foreign scene node id {id:?}"))
    }

    /// Clears the bounds cache of `id` and its ancestors.
    fn invalidate(&self, id: NodeId) {
        let mut current = Some(id);
        while let Some(id) = current {
            let node = self.node(id);
            node.bounds.set(None);
            current = node.parent;
        }
    }

    /// Whether `id` and all its ancestors are visible.
    fn shown(&self, id: NodeId) -> bool {
        let mut current = Some(id);
        while let Some(id) = current {
            let node = self.node(id);
            if !node.visible {
                return false;
            }
            current = node.parent;
        }
        true
    }

    /// Maps `rect` from `id`'s local coordinates to the root through the
    /// ancestors: their transforms, clips and explicit layer bounds; with
    /// `damage`, also grown by the reach of enclosing layers' effects (a
    /// change inside a layer whose bounds follow its children and that has
    /// a mask, which is stretched over those bounds, damages the whole
    /// layer).
    fn map_to_root(&self, id: NodeId, mut rect: Rect, damage: bool) -> Rect {
        let mut current = self.node(id).parent;
        while let Some(parent) = current {
            if rect.is_empty() {
                return Rect::ZERO;
            }
            let node = self.node(parent);
            match &node.kind {
                NodeKind::Transform(t) => rect = t.transform.map_rect(rect),
                NodeKind::Clip(c) => rect = intersect(rect, c.rect),
                NodeKind::Layer(layer) => {
                    if let Some(b) = layer.bounds {
                        rect = intersect(rect, b);
                    }
                    if damage {
                        let mask = layer
                            .effects
                            .iter()
                            .any(|e| matches!(e, Effect::Mask { .. }));
                        rect = if mask && layer.bounds.is_none() {
                            self.local_bounds(parent)
                        } else if rect.is_empty() {
                            Rect::ZERO
                        } else {
                            grow_by_effects(&layer.effects, rect)
                        };
                    }
                }
                _ => {}
            }
            current = node.parent;
        }
        rect
    }

    /// What the subtree at `id` paints, in root coordinates, grown by the
    /// effects that spread it; empty when it is hidden.
    fn painted(&self, id: NodeId) -> Rect {
        if !self.shown(id) {
            return Rect::ZERO;
        }
        self.map_to_root(id, self.local_bounds(id), true)
    }

    fn add_damage(&mut self, rect: Rect) {
        merge_damage(&mut self.damage, rect);
    }

    /// Detaches `id` from its parent's children.
    fn unlink(&mut self, id: NodeId) {
        if let Some(parent) = self.node(id).parent {
            self.invalidate(parent);
            let children = &mut self.node_mut(parent).children;
            if let Some(i) = children.iter().position(|&c| c == id) {
                children.remove(i);
            }
        }
    }

    /// Inserts `id` into `parent`'s children before `before` (last when
    /// `None`).
    fn link(&mut self, id: NodeId, parent: NodeId, before: Option<NodeId>) {
        let index = match before {
            Some(b) => self
                .node(parent)
                .children
                .iter()
                .position(|&c| c == b)
                .unwrap_or_else(|| panic!("{b:?} is not a child of {parent:?}")),
            None => self.node(parent).children.len(),
        };
        self.node_mut(parent).children.insert(index, id);
        self.node_mut(id).parent = Some(parent);
        self.invalidate(id);
    }

    /// Frees `id` and its subtree (already unlinked).
    fn free_subtree(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let slot = &mut self.slots[id.index as usize];
            if let Some(node) = slot.node.take() {
                stack.extend(node.children);
                slot.generation = slot.generation.wrapping_add(1);
                self.free.push(id.index);
                self.live -= 1;
            }
        }
    }

    /// The root (a [`NodeKind::Group`]).
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Adds a node as the last (topmost) child of `parent`.
    pub fn append(&mut self, parent: NodeId, kind: NodeKind) -> NodeId {
        self.node(parent);
        let id = self.alloc(kind, None);
        self.link(id, parent, None);
        let after = self.painted(id);
        self.add_damage(after);
        id
    }

    /// Adds a node right below `sibling` (painted before it).
    pub fn insert_before(&mut self, sibling: NodeId, kind: NodeKind) -> NodeId {
        let parent = self
            .node(sibling)
            .parent
            .expect("insert_before: the root has no siblings");
        let id = self.alloc(kind, None);
        self.link(id, parent, Some(sibling));
        let after = self.painted(id);
        self.add_damage(after);
        id
    }

    /// Moves a node (and its subtree) under `parent`, before `before` or
    /// last. Panics when that would make a cycle.
    pub fn reparent(&mut self, id: NodeId, parent: NodeId, before: Option<NodeId>) {
        self.node(id);
        let mut ancestor = Some(parent);
        while let Some(a) = ancestor {
            assert!(a != id, "reparent: {id:?} would become its own ancestor");
            ancestor = self.node(a).parent;
        }
        if before == Some(id) {
            return;
        }
        let before_damage = self.painted(id);
        self.add_damage(before_damage);
        self.unlink(id);
        self.link(id, parent, before);
        let after = self.painted(id);
        self.add_damage(after);
    }

    /// Removes a node and its subtree. Removing the root clears it. A stale
    /// id is ignored.
    pub fn remove(&mut self, id: NodeId) {
        if !self.contains(id) {
            return;
        }
        let before = self.painted(id);
        self.add_damage(before);
        if id == self.root {
            let children = std::mem::take(&mut self.node_mut(id).children);
            for child in children {
                self.free_subtree(child);
            }
            self.invalidate(id);
        } else {
            self.unlink(id);
            self.free_subtree(id);
        }
    }

    /// Whether the id names a live node.
    pub fn contains(&self, id: NodeId) -> bool {
        self.get(id).is_some()
    }

    /// The node's kind. Panics on a stale id.
    pub fn kind(&self, id: NodeId) -> &NodeKind {
        &self.node(id).kind
    }

    /// Replaces the node's kind (children stay).
    pub fn set_kind(&mut self, id: NodeId, kind: NodeKind) {
        self.update(id, |k| *k = kind);
    }

    /// Changes the node's kind in place.
    pub fn update(&mut self, id: NodeId, f: impl FnOnce(&mut NodeKind)) {
        let before = self.painted(id);
        f(&mut self.node_mut(id).kind);
        self.invalidate(id);
        let after = self.painted(id);
        self.add_damage(before);
        self.add_damage(after);
    }

    /// Shows or hides a node and its subtree.
    pub fn set_visible(&mut self, id: NodeId, visible: bool) {
        if self.node(id).visible == visible {
            return;
        }
        let before = self.painted(id);
        self.node_mut(id).visible = visible;
        self.invalidate(id);
        let after = self.painted(id);
        self.add_damage(before);
        self.add_damage(after);
    }

    /// Whether the node itself is visible (ancestors not considered).
    pub fn is_visible(&self, id: NodeId) -> bool {
        self.node(id).visible
    }

    /// The parent (`None` for the root).
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    /// The children in paint order.
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.node(id).children
    }

    /// The node's own content bounds in local coordinates (containers: the
    /// union of their children mapped through them; layers: grown by their
    /// effects' reach; clips: intersected with the clip).
    ///
    /// Hidden children do not count; the node's own visibility does not
    /// matter. A rectangle with antialiasing is grown by half a pixel; a
    /// layer with explicit bounds covers those (its children are clipped to
    /// them), grown by its effects.
    pub fn local_bounds(&self, id: NodeId) -> Rect {
        let node = self.node(id);
        if let Some(bounds) = node.bounds.get() {
            return bounds;
        }
        let mut children = Rect::ZERO;
        for &child in &node.children {
            if self.node(child).visible {
                children = children.union(self.local_bounds(child));
            }
        }
        let children = match &node.kind {
            NodeKind::Transform(t) if !children.is_empty() => t.transform.map_rect(children),
            NodeKind::Clip(c) => intersect(children, c.rect),
            NodeKind::Layer(layer) => {
                let base = layer.bounds.unwrap_or(children);
                if base.is_empty() && layer.bounds.is_none() {
                    grow_by_effects(&layer.effects, Rect::ZERO)
                } else {
                    grow_by_effects(&layer.effects, base)
                }
            }
            _ => children,
        };
        let bounds = content_bounds(&node.kind).union(children);
        node.bounds.set(Some(bounds));
        bounds
    }

    /// The node's local-to-root transform: the product of its ancestors'
    /// transforms (a transform node's own transform applies to its
    /// children only).
    pub fn world_transform(&self, id: NodeId) -> Transform {
        let mut transform = Transform::IDENTITY;
        let mut current = self.node(id).parent;
        while let Some(parent) = current {
            let node = self.node(parent);
            if let NodeKind::Transform(t) = &node.kind {
                transform = transform.then(t.transform);
            }
            current = node.parent;
        }
        transform
    }

    /// The node's bounds in root coordinates, clipped by enclosing clips
    /// (and the explicit bounds of enclosing layers). Visibility is not
    /// considered.
    pub fn world_bounds(&self, id: NodeId) -> Rect {
        self.map_to_root(id, self.local_bounds(id), false)
    }

    /// Adds damage in root coordinates (an external texture changed).
    pub fn damage(&mut self, rect: Rect) {
        self.add_damage(rect);
    }

    /// Damages a node's current world bounds (nothing when it is hidden).
    pub fn damage_node(&mut self, id: NodeId) {
        let rect = self.painted(id);
        self.add_damage(rect);
    }

    /// Whether anything changed since the last [`Scene::take_damage`].
    pub fn has_damage(&self) -> bool {
        !self.damage.is_empty()
    }

    /// The damage since the last call, in root coordinates; resets it.
    /// Overlapping and adjacent rectangles are merged.
    pub fn take_damage(&mut self) -> Region {
        let mut region = Region::new();
        for rect in self.damage.drain(..) {
            region.add(rect);
        }
        region
    }

    /// Walks the visible tree in paint order. Subtrees whose bounds do not
    /// intersect `area` (root coordinates) are skipped; `None`: everything.
    ///
    /// Inside a layer nothing is skipped by `area` (its effects spread
    /// content, so the renderer draws a layer's whole offscreen area).
    pub fn walk(&self, area: Option<Rect>, visitor: &mut impl Visitor) {
        let mut state = WalkState {
            transform: Transform::IDENTITY,
            opacity: 1.0,
            clips: Vec::new(),
            bounds: Rect::ZERO,
            depth: 0,
        };
        self.walk_node(self.root, area, &mut state, visitor);
    }

    /// Walks one node with `state` holding its surroundings (transform,
    /// opacity, clips, depth); returns false when the walk stops.
    fn walk_node(
        &self,
        id: NodeId,
        area: Option<Rect>,
        state: &mut WalkState,
        visitor: &mut impl Visitor,
    ) -> bool {
        let node = self.node(id);
        if !node.visible {
            return true;
        }
        let local = self.local_bounds(id);
        let mut bounds = if local.is_empty() {
            Rect::ZERO
        } else {
            state.transform.map_rect(local)
        };
        if let Some(clip) = state.clips.last() {
            bounds = intersect(bounds, clip.bounds);
        }
        if bounds.is_empty() || area.is_some_and(|a| !bounds.intersects(a)) {
            return true;
        }
        state.bounds = bounds;
        match visitor.enter(id, &node.kind, state) {
            WalkControl::Stop => return false,
            WalkControl::SkipChildren => {
                visitor.leave(id, &node.kind, state);
                return true;
            }
            WalkControl::Continue => {}
        }

        let saved_transform = state.transform;
        let saved_opacity = state.opacity;
        let mut saved_clips = None;
        let mut child_area = area;
        let mut pushed_clip = false;
        match &node.kind {
            NodeKind::Transform(t) => state.transform = t.transform.then(state.transform),
            NodeKind::Opacity(o) => state.opacity *= o.opacity,
            NodeKind::Clip(c) => {
                let mut clip_bounds = state.transform.map_rect(c.rect);
                if let Some(outer) = state.clips.last() {
                    clip_bounds = intersect(clip_bounds, outer.bounds);
                }
                state.clips.push(WorldClip {
                    rect: c.rect,
                    radii: c.radii,
                    transform: state.transform,
                    bounds: clip_bounds,
                });
                pushed_clip = true;
            }
            NodeKind::Layer(layer) => {
                let mut children = Rect::ZERO;
                for &child in &node.children {
                    if self.node(child).visible {
                        children = children.union(self.local_bounds(child));
                    }
                }
                let rect = layer_area(layer, children);
                let clip = WorldClip {
                    rect,
                    radii: CornerRadii::ZERO,
                    transform: state.transform,
                    bounds: state.transform.map_rect(rect),
                };
                saved_clips = Some(std::mem::replace(&mut state.clips, vec![clip]));
                state.opacity = 1.0;
                child_area = None;
            }
            _ => {}
        }
        state.depth += 1;
        let mut go_on = true;
        for &child in &node.children {
            if !self.walk_node(child, child_area, state, visitor) {
                go_on = false;
                break;
            }
        }
        state.depth -= 1;
        state.transform = saved_transform;
        state.opacity = saved_opacity;
        if pushed_clip {
            state.clips.pop();
        }
        if let Some(clips) = saved_clips {
            state.clips = clips;
        }
        if !go_on {
            return false;
        }
        state.bounds = bounds;
        visitor.leave(id, &node.kind, state);
        true
    }

    /// Number of live nodes (the root included).
    pub fn len(&self) -> usize {
        self.live
    }

    /// Always false: the root exists.
    pub fn is_empty(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, w, h)
    }

    #[test]
    fn damage_merges_contained_overlapping_and_adjacent() {
        let mut list = Vec::new();
        merge_damage(&mut list, r(0.0, 0.0, 10.0, 10.0));
        merge_damage(&mut list, r(2.0, 2.0, 3.0, 3.0));
        assert_eq!(list, vec![r(0.0, 0.0, 10.0, 10.0)]);
        // Adjacent along a whole edge: one rectangle.
        merge_damage(&mut list, r(10.0, 0.0, 5.0, 10.0));
        assert_eq!(list, vec![r(0.0, 0.0, 15.0, 10.0)]);
        // Far away: kept apart.
        merge_damage(&mut list, r(100.0, 100.0, 5.0, 5.0));
        assert_eq!(list.len(), 2);
        // A diagonal neighbour whose bounding box would waste area stays.
        merge_damage(&mut list, r(14.0, 9.0, 10.0, 10.0));
        assert_eq!(list.len(), 3);
        // Empty rectangles are ignored.
        merge_damage(&mut list, Rect::ZERO);
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn effects_grow_in_order() {
        let base = r(0.0, 0.0, 10.0, 10.0);
        assert_eq!(
            grow_by_effects(&[Effect::Blur { radius: 4.0 }], base),
            r(-4.0, -4.0, 18.0, 18.0)
        );
        let shadow = Effect::DropShadow {
            offset: hypertk_core::geom::Point::new(0.0, 5.0),
            blur: 2.0,
            spread: 1.0,
            color: hypertk_core::geom::Color::BLACK,
        };
        // The shadow rect (0, 5, 10, 10) grown by 3: (-3, 2, 16, 16).
        assert_eq!(grow_by_effects(&[shadow], base), r(-3.0, 0.0, 16.0, 18.0));
        assert_eq!(
            grow_by_effects(&[Effect::Blur { radius: 4.0 }], Rect::ZERO),
            Rect::ZERO
        );
    }
}
