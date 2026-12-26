//! HyperTK, no upstream counterpart: `ListView` and `GridView`. Group B
//! (tk-interaction).
//!
//! Both are flickables (`Deref` to their `Flickable` data's item; the
//! flickable props through [`ListViewData::flickable`]) over a
//! `crate::Model` with a delegate function, as QML's views with
//! `reuseItems: true`:
//!
//! - **Realised rows**: the delegates of the rows that intersect the
//!   viewport extended by `cache_buffer` px on both ends (default 0) exist;
//!   others are released. A released delegate goes to a pool (at most
//!   `pool_size`, default 10; beyond that it is destroyed) after its
//!   `Delegate::pooled` signal, and is hidden while pooled; a row that
//!   needs a delegate takes one from the pool, gets its `index`, `data`
//!   and `key` set and `Delegate::reused` emitted, else the delegate
//!   function creates one.
//! - **Layout**: `ListView` stacks delegates along `orientation` with
//!   `spacing`, each delegate's size along the axis from its
//!   width/height (others: a delegate whose cross size still follows its
//!   implicit size gets it bound to the view's cross size). Positions of
//!   rows not realised are estimated from the average size of the
//!   realised ones (QML's estimate), and `content_height`/`content_width`
//!   follow;
//!   when a realised row's size changes, rows after it move and the
//!   content size updates without moving the first visible row.
//!   `GridView` places `cell_width × cell_height` cells in rows
//!   (`LeftToRight`) or columns (`TopToBottom`), delegates at the cells'
//!   top-left.
//! - **Model changes** (keyed): inserted rows above the first visible row
//!   shift the content position so the visible rows stay in place (Android
//!   `RecyclerView`'s behaviour: the first visible row is the anchor, kept
//!   by key); removed rows release
//!   their delegates; moves move delegates; `Changed` updates their data;
//!   `Reset` keeps delegates whose key is still present. A new model
//!   releases every delegate and scrolls to the beginning.
//! - **Scrolling**: `Flickable`'s (Android's spline fling, bounds,
//!   wheel/touchpad).
//! - **Current item and keys**: `current_index` (default −1 for no row);
//!   with `key_navigation_enabled` and active focus, arrow keys move it
//!   (ListView along its orientation; GridView in two dimensions) and the
//!   view scrolls it into view with `position_view_at_index(Contain)`.
//! - **Accessibility**: role `List`/`Grid`; delegates whose semantics have
//!   no role get `ListItem`/`GridCell` with `position_in_set`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use hypertk_a11y::Role;
use hypertk_core::geom::Point;
use hypertk_input::{KeyEvent, Keysym};

use crate::flickable::{Flickable, FlickableDirection};
use crate::item::Item;
use crate::model::{Model, ModelKey};
use crate::positioners::FlowOrder;
use crate::reactive::{Memo, Prop, untracked};
use crate::repeater::{Delegate, DelegateFn};

#[cfg(test)]
mod tests;

/// The layouts more passes than this give up (a delegate whose size keeps
/// changing while it is measured).
const MAX_LAYOUT_PASSES: usize = 8;

/// The direction of a list (QML `orientation`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Orientation {
    /// Top to bottom.
    #[default]
    Vertical,
    /// Left to right.
    Horizontal,
}

/// How [`ListView::position_view_at_index`] places a row (QML
/// `PositionMode`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PositionMode {
    /// At the start of the viewport.
    #[default]
    Beginning,
    /// Centred.
    Center,
    /// At the end.
    End,
    /// Scroll only as much as needed to make it fully visible.
    Contain,
    /// Only make it visible, as little as possible (= `Contain` here).
    Visible,
}

/// A realised delegate.
struct Realised<T: 'static> {
    item: Item,
    context: Delegate<T>,
}

/// How a view lays out its rows (read, tracked, at each layout).
#[derive(Clone, Copy, Debug)]
struct Params {
    /// The main (scrolling) axis is vertical.
    vertical: bool,
    /// The viewport's length along the main axis.
    view_main: f32,
    /// The viewport's length across.
    view_cross: f32,
    /// The scroll position along the main axis.
    position: f32,
    cache: f32,
    spacing: f32,
    pool_size: usize,
    /// Grid cells (main-axis length, cross-axis length) and the cells per
    /// line across; `None` for a list.
    grid: Option<(f32, f32, usize)>,
    /// The role of the delegates.
    role: Role,
}

/// The geometry of a layout along the main axis.
#[derive(Clone, Debug, Default)]
struct Geometry {
    /// The start of each row (lists) or each cell's line (grids).
    starts: Vec<f32>,
    /// The length of each row (lists) or the cell length (grids).
    sizes: Vec<f32>,
    /// The content's length along the main axis.
    total: f32,
}

/// The engine shared by `ListView` and `GridView`.
struct ViewCore<T: 'static> {
    delegate: DelegateFn<T>,
    flickable: Flickable,
    state: RefCell<ViewState<T>>,
}

struct ViewState<T: 'static> {
    model: Option<Model<T>>,
    realised: HashMap<ModelKey, Realised<T>>,
    pool: Vec<Realised<T>>,
    /// Measured main-axis sizes by key (lists).
    known: HashMap<ModelKey, f32>,
    /// The first visible row's key and start at the last layout.
    anchor: Option<(ModelKey, f32)>,
    /// The geometry of the last layout.
    geometry: Geometry,
    keys: Vec<ModelKey>,
    params: Option<Params>,
}

impl<T: Clone + PartialEq + 'static> ViewCore<T> {
    fn new(delegate: DelegateFn<T>, flickable: Flickable) -> ViewCore<T> {
        ViewCore {
            delegate,
            flickable,
            state: RefCell::new(ViewState {
                model: None,
                realised: HashMap::new(),
                pool: Vec::new(),
                known: HashMap::new(),
                anchor: None,
                geometry: Geometry::default(),
                keys: Vec::new(),
                params: None,
            }),
        }
    }

    /// The geometry for `keys` with the known sizes.
    fn geometry(&self, params: &Params, keys: &[ModelKey]) -> Geometry {
        let n = keys.len();
        if let Some((cell_main, _, per_line)) = params.grid {
            let per_line = per_line.max(1);
            let lines = n.div_ceil(per_line);
            let starts = (0..n).map(|i| (i / per_line) as f32 * cell_main).collect();
            return Geometry {
                starts,
                sizes: vec![cell_main; n],
                total: lines as f32 * cell_main,
            };
        }
        let state = self.state.borrow();
        let measured: Vec<f32> = keys
            .iter()
            .filter_map(|k| state.known.get(k).copied())
            .collect();
        let average = if measured.is_empty() {
            0.0
        } else {
            measured.iter().sum::<f32>() / measured.len() as f32
        };
        let mut starts = Vec::with_capacity(n);
        let mut sizes = Vec::with_capacity(n);
        let mut cursor = 0.0f32;
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                cursor += params.spacing;
            }
            let size = state.known.get(key).copied().unwrap_or(average);
            starts.push(cursor);
            sizes.push(size);
            cursor += size;
        }
        Geometry {
            starts,
            sizes,
            total: cursor.max(0.0),
        }
    }

    /// The rows to realise for the range `[from, to)`.
    fn wanted(&self, params: &Params, geometry: &Geometry, keys: &[ModelKey]) -> Vec<usize> {
        let from = params.position - params.cache;
        let to = params.position + params.view_main + params.cache;
        let n = keys.len();
        let mut wanted: Vec<usize> = (0..n)
            .filter(|&i| {
                let start = geometry.starts[i];
                start < to && start + geometry.sizes[i] > from
            })
            .collect();
        if params.grid.is_none() && wanted.is_empty() && n > 0 && params.view_main > 0.0 {
            // Nothing measured yet: measure the first unmeasured row at or
            // after the range's start.
            let state = self.state.borrow();
            let first = (0..n).find(|&i| {
                geometry.starts[i] + geometry.sizes[i] >= from
                    && !state.known.contains_key(&keys[i])
            });
            if let Some(i) = first {
                wanted.push(i);
            }
        }
        wanted
    }

    /// Hides a delegate and pools or destroys it.
    fn release(&self, realised: Realised<T>, pool_size: usize) {
        untracked(|| {
            realised.context.pooled.emit(());
            realised.item.visible.set(false);
            let keep = self.state.borrow().pool.len() < pool_size;
            if keep {
                self.state.borrow_mut().pool.push(realised);
            } else {
                realised.item.destroy();
            }
        });
    }

    /// Releases every delegate.
    fn release_all(&self, pool_size: usize) {
        let all: Vec<Realised<T>> = {
            let mut state = self.state.borrow_mut();
            state.realised.drain().map(|(_, r)| r).collect()
        };
        for realised in all {
            self.release(realised, pool_size);
        }
    }

    /// Gives row `index` a delegate (pool first). Returns false when it
    /// already had one.
    fn realise(&self, params: &Params, model: &Model<T>, index: usize, key: ModelKey) -> bool {
        if self.state.borrow().realised.contains_key(&key) {
            return false;
        }
        let Some(data) = untracked(|| model.get(index)) else {
            return false;
        };
        let pooled = self.state.borrow_mut().pool.pop();
        let realised = untracked(|| match pooled {
            Some(realised) => {
                realised.context.index.set(index);
                realised.context.data.set(data);
                realised.context.key.set(key);
                realised.item.visible.set(true);
                realised.context.reused.emit(());
                realised
            }
            None => {
                let context = Delegate::new(index, data, key);
                let item = (self.delegate)(&context);
                self.flickable.content_item.add_child(&item);
                // Rows fill the view's cross size unless they chose one.
                let cross = if params.vertical {
                    &item.width
                } else {
                    &item.height
                };
                let implicit = if params.vertical {
                    &item.implicit_width
                } else {
                    &item.implicit_height
                };
                if params.grid.is_none()
                    && cross.is_bound()
                    && cross.get_untracked() == implicit.get_untracked()
                {
                    let view = self.flickable.item.downgrade();
                    let vertical = params.vertical;
                    cross.bind(move || {
                        view.upgrade().map_or(0.0, |v| {
                            if vertical {
                                v.width.get()
                            } else {
                                v.height.get()
                            }
                        })
                    });
                }
                Realised { item, context }
            }
        });
        self.state.borrow_mut().realised.insert(key, realised);
        true
    }

    /// Measures the realised rows (tracked reads of their sizes).
    fn measure(&self, params: &Params) {
        if params.grid.is_some() {
            return;
        }
        let items: Vec<(ModelKey, Item)> = self
            .state
            .borrow()
            .realised
            .iter()
            .map(|(k, r)| (*k, r.item.clone()))
            .collect();
        let sizes: Vec<(ModelKey, f32)> = items
            .iter()
            .map(|(k, item)| {
                let size = if params.vertical {
                    item.height.get()
                } else {
                    item.width.get()
                };
                (*k, size.max(0.0))
            })
            .collect();
        let mut state = self.state.borrow_mut();
        state.known = sizes.into_iter().collect();
    }

    /// The layout (run by the view's effect; see the module documentation).
    fn layout(&self, mut params: Params, model: Option<Model<T>>) {
        // A new model starts over.
        let model_changed = {
            let state = self.state.borrow();
            state.model != model
        };
        if model_changed {
            self.release_all(params.pool_size);
            {
                let mut state = self.state.borrow_mut();
                state.model = model.clone();
                state.known.clear();
                state.anchor = None;
            }
            if params.position != 0.0 {
                untracked(|| self.set_main_position(&params, 0.0));
                params.position = 0.0;
            }
        }
        let Some(model) = model else {
            let mut state = self.state.borrow_mut();
            state.geometry = Geometry::default();
            state.keys.clear();
            state.params = Some(params);
            drop(state);
            untracked(|| self.set_content_size(&params, 0.0));
            return;
        };
        let n = model.len();
        let keys: Vec<ModelKey> = untracked(|| {
            (0..n)
                .map(|i| model.key(i).unwrap_or(i as ModelKey))
                .collect()
        });
        let index_of: HashMap<ModelKey, usize> =
            keys.iter().enumerate().map(|(i, k)| (*k, i)).collect();

        // Rows that are gone release their delegates.
        let gone: Vec<Realised<T>> = {
            let mut state = self.state.borrow_mut();
            let gone_keys: Vec<ModelKey> = state
                .realised
                .keys()
                .filter(|k| !index_of.contains_key(k))
                .copied()
                .collect();
            state.known.retain(|k, _| index_of.contains_key(k));
            gone_keys
                .into_iter()
                .filter_map(|k| state.realised.remove(&k))
                .collect()
        };
        for realised in gone {
            self.release(realised, params.pool_size);
        }

        // The anchor row stays where it was on screen while estimates
        // change: every new geometry shifts the position by the anchor's
        // move.
        let mut anchor = {
            let state = self.state.borrow();
            let scrolled = state.params.is_some_and(|p| p.position != params.position);
            if scrolled {
                // A scroll: the anchor is the row now at the top, as the
                // last geometry places it.
                let geometry = &state.geometry;
                (0..geometry.starts.len().min(state.keys.len()))
                    .find(|&i| geometry.starts[i] + geometry.sizes[i] > params.position)
                    .map(|i| (state.keys[i], geometry.starts[i]))
            } else {
                state.anchor
            }
        };
        let keep_anchor =
            |geometry: &Geometry, params: &mut Params, anchor: &mut Option<(ModelKey, f32)>| {
                if let Some((key, start)) = anchor
                    && let Some(&index) = index_of.get(key)
                {
                    let shift = geometry.starts[index] - *start;
                    if shift != 0.0 {
                        params.position = (params.position + shift).max(0.0);
                        *start = geometry.starts[index];
                    }
                }
            };
        self.measure(&params);
        let mut geometry = self.geometry(&params, &keys);
        keep_anchor(&geometry, &mut params, &mut anchor);

        for _ in 0..MAX_LAYOUT_PASSES {
            let wanted = self.wanted(&params, &geometry, &keys);
            let wanted_keys: HashSet<ModelKey> = wanted.iter().map(|&i| keys[i]).collect();
            let unwanted: Vec<Realised<T>> = {
                let mut state = self.state.borrow_mut();
                let drop_keys: Vec<ModelKey> = state
                    .realised
                    .keys()
                    .filter(|k| !wanted_keys.contains(k))
                    .copied()
                    .collect();
                drop_keys
                    .into_iter()
                    .filter_map(|k| state.realised.remove(&k))
                    .collect()
            };
            let mut changed = !unwanted.is_empty();
            for realised in unwanted {
                self.release(realised, params.pool_size);
            }
            for &index in &wanted {
                changed |= self.realise(&params, &model, index, keys[index]);
            }
            self.measure(&params);
            geometry = self.geometry(&params, &keys);
            keep_anchor(&geometry, &mut params, &mut anchor);
            if !changed {
                break;
            }
        }

        // Place the delegates and update their rows.
        let realised: Vec<(usize, Item, Delegate<T>)> = {
            let state = self.state.borrow();
            state
                .realised
                .iter()
                .filter_map(|(k, r)| {
                    index_of
                        .get(k)
                        .map(|&i| (i, r.item.clone(), r.context.clone()))
                })
                .collect()
        };
        for (index, item, context) in &realised {
            let data = model.get(*index);
            untracked(|| {
                context.index.set(*index);
                if let Some(data) = data {
                    context.data.set(data);
                }
                let (main, cross) = match params.grid {
                    Some((_, cell_cross, per_line)) => (
                        geometry.starts[*index],
                        (*index % per_line.max(1)) as f32 * cell_cross,
                    ),
                    None => (geometry.starts[*index], 0.0),
                };
                if params.vertical {
                    item.x.set(cross);
                    item.y.set(main);
                } else {
                    item.x.set(main);
                    item.y.set(cross);
                }
                item.accessible
                    .set_position()
                    .set(Some((params.role, *index, n)));
            });
        }

        // The first visible row becomes the anchor.
        let first_visible =
            (0..n).find(|&i| geometry.starts[i] + geometry.sizes[i] > params.position);
        {
            let mut state = self.state.borrow_mut();
            state.anchor = first_visible.map(|i| (keys[i], geometry.starts[i]));
            state.geometry = geometry.clone();
            state.keys = keys;
            state.params = Some(params);
        }
        untracked(|| {
            self.set_content_size(&params, geometry.total);
            self.set_main_position(&params, params.position);
        });
    }

    fn set_content_size(&self, params: &Params, total: f32) {
        let flickable = &self.flickable;
        if params.vertical {
            flickable.content_height.set(total);
            flickable.content_width.set(params.view_cross);
        } else {
            flickable.content_width.set(total);
            flickable.content_height.set(params.view_cross);
        }
    }

    fn set_main_position(&self, params: &Params, position: f32) {
        let flickable = &self.flickable;
        if params.vertical {
            flickable.content_y.set(position);
        } else {
            flickable.content_x.set(position);
        }
    }

    /// The scroll position that places row `index` by `mode`.
    fn position_for(&self, index: usize, mode: PositionMode) -> Option<(Params, f32)> {
        let state = self.state.borrow();
        let params = state.params?;
        let start = *state.geometry.starts.get(index)?;
        let size = state.geometry.sizes[index];
        let view = params.view_main;
        let position = params.position;
        let target = match mode {
            PositionMode::Beginning => start,
            PositionMode::Center => start + size / 2.0 - view / 2.0,
            PositionMode::End => start + size - view,
            PositionMode::Contain | PositionMode::Visible => {
                if start < position {
                    start
                } else if start + size > position + view {
                    (start + size - view).min(start)
                } else {
                    position
                }
            }
        };
        let max = (state.geometry.total - view).max(0.0);
        Some((params, target.clamp(0.0, max)))
    }

    fn position_view_at_index(&self, index: usize, mode: PositionMode) {
        crate::reactive::settle();
        let Some((params, target)) = self.position_for(index, mode) else {
            return;
        };
        let point = if params.vertical {
            Point::new(self.flickable.content_x.get_untracked(), target)
        } else {
            Point::new(target, self.flickable.content_y.get_untracked())
        };
        // The anchor becomes the row at the new position.
        {
            let mut state = self.state.borrow_mut();
            let geometry = &state.geometry;
            let first = (0..geometry.starts.len())
                .find(|&i| geometry.starts[i] + geometry.sizes[i] > target);
            state.anchor = first.map(|i| (state.keys[i], state.geometry.starts[i]));
        }
        self.flickable.jump_to(point);
        crate::reactive::settle();
    }

    fn index_at(&self, point: Point) -> Option<usize> {
        let state = self.state.borrow();
        let params = state.params?;
        let (main, cross) = if params.vertical {
            (point.y, point.x)
        } else {
            (point.x, point.y)
        };
        if cross < 0.0 {
            return None;
        }
        match params.grid {
            Some((cell_main, cell_cross, per_line)) => {
                if main < 0.0 || cell_main <= 0.0 || cell_cross <= 0.0 {
                    return None;
                }
                let line = (main / cell_main) as usize;
                let column = (cross / cell_cross) as usize;
                if column >= per_line.max(1) {
                    return None;
                }
                let index = line * per_line.max(1) + column;
                (index < state.keys.len()).then_some(index)
            }
            None => {
                if cross >= params.view_cross {
                    return None;
                }
                let geometry = &state.geometry;
                (0..geometry.starts.len()).find(|&i| {
                    main >= geometry.starts[i] && main < geometry.starts[i] + geometry.sizes[i]
                })
            }
        }
    }

    fn item_at_index(&self, index: usize) -> Option<Item> {
        let state = self.state.borrow();
        let key = state.keys.get(index)?;
        state.realised.get(key).map(|r| r.item.clone())
    }

    /// Every delegate the view holds (realised and pooled; tests).
    #[cfg(test)]
    fn delegate_count(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.realised.len(), state.pool.len())
    }
}

/// The props of a [`ListView`].
pub struct ListViewData<T: 'static> {
    /// The item (the flickable's item).
    pub item: Item,
    /// The flickable it is (scroll position, bounds, signals).
    pub flickable: Flickable,
    /// The model.
    pub model: Prop<Option<Model<T>>>,
    /// Direction.
    pub orientation: Prop<Orientation>,
    /// Space between delegates.
    pub spacing: Prop<f32>,
    /// Extra realised length before and after the viewport (px).
    pub cache_buffer: Prop<f32>,
    /// Pooled delegates kept at most.
    pub pool_size: Prop<usize>,
    /// The current row (−1: none).
    pub current_index: Prop<i64>,
    /// Arrow keys move `current_index` (default true, QML's).
    pub key_navigation_enabled: Prop<bool>,
    /// The number of rows (read-only).
    pub count: Memo<usize>,
    core: ViewCore<T>,
}

generic_element_handle! {
    /// A scrolling list of delegates (QML `ListView`).
    ListView => ListViewData
}

/// `count` of a model prop.
fn count_memo<T: Clone + PartialEq + 'static>(model: &Prop<Option<Model<T>>>) -> Memo<usize> {
    let model = model.clone();
    Memo::new(move || model.get().map_or(0, |m| m.len()))
}

/// Moves `current` by `step` within `0..count` (−1 starts at the first).
fn step_index(current: i64, step: i64, count: usize) -> Option<i64> {
    if count == 0 {
        return None;
    }
    let last = count as i64 - 1;
    let next = if current < 0 {
        0
    } else {
        (current + step).clamp(0, last)
    };
    (next != current).then_some(next)
}

impl<T: Clone + PartialEq + 'static> ListView<T> {
    /// A vertical list creating delegates with `delegate`.
    pub fn new(delegate: impl Fn(&Delegate<T>) -> Item + 'static) -> ListView<T> {
        let flickable = Flickable::new();
        flickable.set_role(Role::List);
        let item: Item = flickable.item.clone();
        let model: Prop<Option<Model<T>>> = Prop::new(None);
        let orientation = Prop::new(Orientation::Vertical);
        {
            let orientation = orientation.clone();
            flickable
                .flickable_direction
                .bind(move || match orientation.get() {
                    Orientation::Vertical => FlickableDirection::Vertical,
                    Orientation::Horizontal => FlickableDirection::Horizontal,
                });
        }
        let data = Rc::new(ListViewData {
            item: item.clone(),
            count: count_memo(&model),
            model,
            orientation,
            spacing: Prop::new(0.0),
            cache_buffer: Prop::new(0.0),
            pool_size: Prop::new(10),
            current_index: Prop::new(-1),
            key_navigation_enabled: Prop::new(true),
            core: ViewCore::new(Rc::new(delegate), flickable.clone()),
            flickable,
        });
        // The layout follows everything it reads.
        {
            let data = data.clone();
            item.scope().effect(move || {
                let vertical = data.orientation.get() == Orientation::Vertical;
                let view = &data.item;
                let (view_main, view_cross, position) = if vertical {
                    (
                        view.height.get(),
                        view.width.get(),
                        data.flickable.content_y.get(),
                    )
                } else {
                    (
                        view.width.get(),
                        view.height.get(),
                        data.flickable.content_x.get(),
                    )
                };
                let params = Params {
                    vertical,
                    view_main,
                    view_cross,
                    position,
                    cache: data.cache_buffer.get().max(0.0),
                    spacing: data.spacing.get(),
                    pool_size: data.pool_size.get(),
                    grid: None,
                    role: Role::ListItem,
                };
                data.core.layout(params, data.model.get());
            });
        }
        // Arrow keys move the current row.
        {
            let weak = Rc::downgrade(&data);
            let subscription = item.on_key(move |event: &KeyEvent| {
                let Some(data) = weak.upgrade() else {
                    return false;
                };
                if !crate::focus::is_press(event) || !data.key_navigation_enabled.get_untracked() {
                    return false;
                }
                let vertical = data.orientation.get_untracked() == Orientation::Vertical;
                let step = match (event.keysym, vertical) {
                    (Keysym::DOWN, true) | (Keysym::RIGHT, false) => 1,
                    (Keysym::UP, true) | (Keysym::LEFT, false) => -1,
                    _ => return false,
                };
                let count = data.count.get_untracked();
                match step_index(data.current_index.get_untracked(), step, count) {
                    Some(next) => {
                        data.current_index.set(next);
                        data.core
                            .position_view_at_index(next as usize, PositionMode::Contain);
                        true
                    }
                    None => false,
                }
            });
            item.scope().add(subscription);
        }
        ListView(data)
    }

    /// Scrolls so that row `index` is placed by `mode` (no animation).
    pub fn position_view_at_index(&self, index: usize, mode: PositionMode) {
        self.core.position_view_at_index(index, mode);
    }

    /// The row at `point` (content coordinates; QML `indexAt`).
    pub fn index_at(&self, point: Point) -> Option<usize> {
        self.core.index_at(point)
    }

    /// The realised delegate of row `index` (QML `itemAtIndex`).
    pub fn item_at_index(&self, index: usize) -> Option<Item> {
        self.core.item_at_index(index)
    }
}

/// The props of a [`GridView`].
pub struct GridViewData<T: 'static> {
    /// The item (the flickable's item).
    pub item: Item,
    /// The flickable it is.
    pub flickable: Flickable,
    /// The model.
    pub model: Prop<Option<Model<T>>>,
    /// Cell width (default 100, QML's).
    pub cell_width: Prop<f32>,
    /// Cell height (default 100).
    pub cell_height: Prop<f32>,
    /// Fill order: rows (vertical scrolling) or columns (horizontal).
    pub flow: Prop<crate::positioners::FlowOrder>,
    /// Extra realised length before and after the viewport (px).
    pub cache_buffer: Prop<f32>,
    /// Pooled delegates kept at most.
    pub pool_size: Prop<usize>,
    /// The current cell (−1: none).
    pub current_index: Prop<i64>,
    /// Arrow keys move `current_index` (default true).
    pub key_navigation_enabled: Prop<bool>,
    /// The number of cells (read-only).
    pub count: Memo<usize>,
    core: ViewCore<T>,
}

generic_element_handle! {
    /// A scrolling grid of delegates (QML `GridView`).
    GridView => GridViewData
}

impl<T: Clone + PartialEq + 'static> GridView<T> {
    /// A grid creating delegates with `delegate`.
    pub fn new(delegate: impl Fn(&Delegate<T>) -> Item + 'static) -> GridView<T> {
        let flickable = Flickable::new();
        flickable.set_role(Role::Grid);
        let item: Item = flickable.item.clone();
        let model: Prop<Option<Model<T>>> = Prop::new(None);
        let flow = Prop::new(FlowOrder::LeftToRight);
        {
            let flow = flow.clone();
            flickable
                .flickable_direction
                .bind(move || match flow.get() {
                    FlowOrder::LeftToRight => FlickableDirection::Vertical,
                    FlowOrder::TopToBottom => FlickableDirection::Horizontal,
                });
        }
        let data = Rc::new(GridViewData {
            item: item.clone(),
            count: count_memo(&model),
            model,
            cell_width: Prop::new(100.0),
            cell_height: Prop::new(100.0),
            flow,
            cache_buffer: Prop::new(0.0),
            pool_size: Prop::new(10),
            current_index: Prop::new(-1),
            key_navigation_enabled: Prop::new(true),
            core: ViewCore::new(Rc::new(delegate), flickable.clone()),
            flickable,
        });
        {
            let data = data.clone();
            item.scope().effect(move || {
                let params = data.params();
                data.core.layout(params, data.model.get());
            });
        }
        {
            let weak = Rc::downgrade(&data);
            let subscription = item.on_key(move |event: &KeyEvent| {
                let Some(data) = weak.upgrade() else {
                    return false;
                };
                if !crate::focus::is_press(event) || !data.key_navigation_enabled.get_untracked() {
                    return false;
                }
                let params = untracked(|| data.params());
                let per_line = params.grid.map_or(1, |(_, _, n)| n.max(1)) as i64;
                let rows_first = data.flow.get_untracked() == FlowOrder::LeftToRight;
                let step = match (event.keysym, rows_first) {
                    (Keysym::RIGHT, true) | (Keysym::DOWN, false) => 1,
                    (Keysym::LEFT, true) | (Keysym::UP, false) => -1,
                    (Keysym::DOWN, true) | (Keysym::RIGHT, false) => per_line,
                    (Keysym::UP, true) | (Keysym::LEFT, false) => -per_line,
                    _ => return false,
                };
                let count = data.count.get_untracked();
                match step_index(data.current_index.get_untracked(), step, count) {
                    Some(next) => {
                        data.current_index.set(next);
                        data.core
                            .position_view_at_index(next as usize, PositionMode::Contain);
                        true
                    }
                    None => false,
                }
            });
            item.scope().add(subscription);
        }
        GridView(data)
    }

    /// Scrolls so that cell `index` is placed by `mode`.
    pub fn position_view_at_index(&self, index: usize, mode: PositionMode) {
        self.core.position_view_at_index(index, mode);
    }

    /// The cell at `point` (content coordinates).
    pub fn index_at(&self, point: Point) -> Option<usize> {
        self.core.index_at(point)
    }

    /// The realised delegate of cell `index`.
    pub fn item_at_index(&self, index: usize) -> Option<Item> {
        self.core.item_at_index(index)
    }
}

impl<T: Clone + PartialEq + 'static> GridViewData<T> {
    /// The layout parameters (tracked).
    fn params(&self) -> Params {
        let view = &self.item;
        let cell_width = self.cell_width.get().max(0.0);
        let cell_height = self.cell_height.get().max(0.0);
        let rows_first = self.flow.get() == FlowOrder::LeftToRight;
        let (view_main, view_cross, position, cell_main, cell_cross) = if rows_first {
            (
                view.height.get(),
                view.width.get(),
                self.flickable.content_y.get(),
                cell_height,
                cell_width,
            )
        } else {
            (
                view.width.get(),
                view.height.get(),
                self.flickable.content_x.get(),
                cell_width,
                cell_height,
            )
        };
        let per_line = if cell_cross > 0.0 {
            ((view_cross / cell_cross).floor() as usize).max(1)
        } else {
            1
        };
        Params {
            vertical: rows_first,
            view_main,
            view_cross,
            position,
            cache: self.cache_buffer.get().max(0.0),
            spacing: 0.0,
            pool_size: self.pool_size.get(),
            grid: Some((cell_main, cell_cross, per_line)),
            role: Role::GridCell,
        }
    }
}
