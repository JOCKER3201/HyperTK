//! HyperTK, no upstream counterpart: `Repeater`, `Loader`, `LazyLoader`,
//! `Instantiator` and `Component`. Group A (tk-items).
//!
//! - **Repeater** creates one delegate item per model row with the
//!   delegate function and inserts them into the repeater's parent right
//!   after the repeater (QML: so positioners lay them out), in row order.
//!   Rows are matched by key ("keyed by model identity"): `Inserted`,
//!   `Removed`, `Moved` create, destroy and move exactly those delegates;
//!   `Changed` updates their `Delegate::data`; `Reset` keeps the delegate
//!   of every row whose key is still present (updating `index` and
//!   `data`), destroys the others and creates the new ones. Changing the
//!   model or the delegate function rebuilds everything. Delegates are
//!   destroyed with the repeater.
//! - **Loader** creates its component's item while `active` and a
//!   component is set, as its child at (0, 0); deactivating or changing the
//!   component destroys the item. Sizes (QML): while the loader's width
//!   (height) is not assigned, its implicit width (height) follows the
//!   item's width (height); once assigned, the item's width (height) is
//!   bound to the loader's.
//! - **LazyLoader** is Quickshell's `LazyLoader` for any object (windows,
//!   modules): it creates the object while `active` and disposes it
//!   ([`Dispose`]) when deactivated or dropped.
//! - **Instantiator** is Quickshell's `Variants`: one object per model row,
//!   keyed like the repeater's delegates, disposed when its row goes or
//!   the instantiator drops.
//!
//! Delegates are created untracked (a delegate function's reads never make
//! the repeater depend on them) inside a batch. A repeater's delegates stay
//! together right after it among its parent's children; without a parent
//! they exist but are nobody's children until it gets one.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::item::Item;
use crate::model::{Model, ModelChange, ModelKey};
use crate::reactive::{Memo, Prop, Signal, Subscription, batch, untracked, watch};

/// One object per model row, matched by key: the engine of `Repeater` and
/// `Instantiator`.
struct KeyedRows<M: 'static, T> {
    rows: Vec<(ModelKey, Delegate<M>, T)>,
}

/// What applying a change did.
struct Applied<T> {
    added: Vec<(usize, T)>,
    removed: Vec<(usize, T)>,
}

impl<T> Default for Applied<T> {
    fn default() -> Self {
        Applied {
            added: Vec::new(),
            removed: Vec::new(),
        }
    }
}

/// The data and key of row `index` (untracked).
fn row_of<M: Clone + 'static>(model: &Model<M>, index: usize) -> Option<(ModelKey, M)> {
    let data = untracked(|| model.get(index))?;
    let key = model.key(index)?;
    Some((key, data))
}

impl<M: Clone + PartialEq + 'static, T: Clone> KeyedRows<M, T> {
    fn new() -> KeyedRows<M, T> {
        KeyedRows { rows: Vec::new() }
    }

    fn objects(&self) -> Vec<T> {
        self.rows
            .iter()
            .map(|(_, _, object)| object.clone())
            .collect()
    }

    fn renumber(&self) {
        for (index, (_, delegate, _)) in self.rows.iter().enumerate() {
            if delegate.index.get_untracked() != index {
                delegate.index.set(index);
            }
        }
    }
}

/// Applies `change` of `model` to the rows in `cell`; `create` makes the
/// object of a new row (called without any borrow held).
fn apply_change<M: Clone + PartialEq + 'static, T: Clone>(
    cell: &RefCell<KeyedRows<M, T>>,
    model: &Model<M>,
    change: &ModelChange,
    create: &dyn Fn(&Delegate<M>) -> T,
) -> Applied<T> {
    let mut applied = Applied::default();
    match *change {
        ModelChange::Inserted { index, count } => {
            let mut new_rows = Vec::with_capacity(count);
            for i in index..index + count {
                let Some((key, data)) = row_of(model, i) else {
                    break;
                };
                let delegate = Delegate::new(i, data, key);
                let object = untracked(|| create(&delegate));
                new_rows.push((key, delegate, object));
            }
            let mut rows = cell.borrow_mut();
            let at = index.min(rows.rows.len());
            for (offset, row) in new_rows.into_iter().enumerate() {
                applied.added.push((at + offset, row.2.clone()));
                rows.rows.insert(at + offset, row);
            }
        }
        ModelChange::Removed { index, count } => {
            let mut rows = cell.borrow_mut();
            let end = (index + count).min(rows.rows.len());
            let start = index.min(end);
            for (offset, (_, _, object)) in rows.rows.drain(start..end).enumerate() {
                applied.removed.push((start + offset, object));
            }
        }
        ModelChange::Moved { from, to, count } => {
            let mut rows = cell.borrow_mut();
            let len = rows.rows.len();
            if from + count <= len && to + count <= len {
                let moved: Vec<_> = rows.rows.drain(from..from + count).collect();
                for (offset, row) in moved.into_iter().enumerate() {
                    rows.rows.insert(to + offset, row);
                }
            }
        }
        ModelChange::Changed { index, count } => {
            let delegates: Vec<Delegate<M>> = {
                let rows = cell.borrow();
                rows.rows
                    .iter()
                    .skip(index)
                    .take(count)
                    .map(|(_, delegate, _)| delegate.clone())
                    .collect()
            };
            for (offset, delegate) in delegates.into_iter().enumerate() {
                if let Some(data) = untracked(|| model.get(index + offset)) {
                    delegate.data.set(data);
                }
            }
        }
        ModelChange::Reset => {
            let len = untracked(|| model.len());
            let wanted: Vec<(ModelKey, M)> = (0..len).filter_map(|i| row_of(model, i)).collect();
            let mut old: HashMap<ModelKey, (Delegate<M>, T)> = {
                let mut rows = cell.borrow_mut();
                rows.rows
                    .drain(..)
                    .map(|(key, delegate, object)| (key, (delegate, object)))
                    .collect()
            };
            let mut new_rows = Vec::with_capacity(wanted.len());
            for (index, (key, data)) in wanted.into_iter().enumerate() {
                match old.remove(&key) {
                    Some((delegate, object)) => {
                        delegate.data.set(data);
                        new_rows.push((key, delegate, object));
                    }
                    None => {
                        let delegate = Delegate::new(index, data, key);
                        let object = untracked(|| create(&delegate));
                        applied.added.push((index, object.clone()));
                        new_rows.push((key, delegate, object));
                    }
                }
            }
            for (_, (delegate, object)) in old {
                applied
                    .removed
                    .push((delegate.index.get_untracked(), object));
            }
            applied
                .removed
                .sort_by_key(|(index, _)| std::cmp::Reverse(*index));
            cell.borrow_mut().rows = new_rows;
        }
    }
    cell.borrow().renumber();
    applied
}

/// Rebuilds the rows from scratch (all objects new).
fn rebuild_rows<M: Clone + PartialEq + 'static, T: Clone>(
    cell: &RefCell<KeyedRows<M, T>>,
    model: Option<&Model<M>>,
    create: &dyn Fn(&Delegate<M>) -> T,
) -> Applied<T> {
    let mut applied = Applied::default();
    let old = std::mem::take(&mut cell.borrow_mut().rows);
    for (index, (_, _, object)) in old.into_iter().enumerate().rev() {
        applied.removed.push((index, object));
    }
    if let Some(model) = model {
        let len = untracked(|| model.len());
        let mut rows = Vec::with_capacity(len);
        for index in 0..len {
            let Some((key, data)) = row_of(model, index) else {
                continue;
            };
            let delegate = Delegate::new(rows.len(), data, key);
            let object = untracked(|| create(&delegate));
            applied.added.push((rows.len(), object.clone()));
            rows.push((key, delegate, object));
        }
        cell.borrow_mut().rows = rows;
    }
    applied
}

/// What a delegate function gets: the row's index, data and key as props
/// (updated in place when the row moves or its data changes, and when a
/// view recycles the delegate for another row).
pub struct Delegate<T: 'static> {
    /// The row's index.
    pub index: Prop<usize>,
    /// The row's data.
    pub data: Prop<T>,
    /// The row's key.
    pub key: Prop<ModelKey>,
    /// Emitted when a view reuses this delegate for another row (QML
    /// `ListView.onReused`).
    pub reused: Signal<()>,
    /// Emitted when a view puts this delegate into its pool (QML
    /// `ListView.onPooled`).
    pub pooled: Signal<()>,
}

impl<T: 'static> Clone for Delegate<T> {
    fn clone(&self) -> Self {
        Delegate {
            index: self.index.clone(),
            data: self.data.clone(),
            key: self.key.clone(),
            reused: self.reused.clone(),
            pooled: self.pooled.clone(),
        }
    }
}

impl<T: Clone + PartialEq + 'static> Delegate<T> {
    /// A delegate context for row `index` (views and repeaters create
    /// them).
    pub fn new(index: usize, data: T, key: ModelKey) -> Delegate<T> {
        Delegate {
            index: Prop::new(index),
            data: Prop::new(data),
            key: Prop::new(key),
            reused: Signal::new(),
            pooled: Signal::new(),
        }
    }
}

/// A delegate function.
pub type DelegateFn<T> = Rc<dyn Fn(&Delegate<T>) -> Item>;

/// An item factory (QML `Component`). Equality is identity.
#[derive(Clone)]
pub struct Component {
    create: Rc<dyn Fn() -> Item>,
}

impl Component {
    /// A component creating items with `create`.
    pub fn new(create: impl Fn() -> Item + 'static) -> Component {
        Component {
            create: Rc::new(create),
        }
    }

    /// Creates an item.
    pub fn create(&self) -> Item {
        (self.create)()
    }
}

impl PartialEq for Component {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.create, &other.create)
    }
}

impl std::fmt::Debug for Component {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Component")
    }
}

/// Objects a loader or instantiator can get rid of.
pub trait Dispose {
    /// Destroys the object (items: `destroy`; windows: `close`).
    fn dispose(&self);
}

impl Dispose for Item {
    fn dispose(&self) {
        self.destroy();
    }
}

/// The props of a [`Repeater`].
pub struct RepeaterData<T: 'static> {
    /// The item (invisible, no size; QML's Repeater is an item too).
    pub item: Item,
    /// The model.
    pub model: Prop<Option<Model<T>>>,
    /// A delegate was created (row index, item).
    pub item_added: Signal<(usize, Item)>,
    /// A delegate is about to be destroyed (row index, item).
    pub item_removed: Signal<(usize, Item)>,
    state: Rc<RepeaterState<T>>,
}

/// A repeater's delegates (owned by its item's scope).
struct RepeaterState<T: 'static> {
    repeater: crate::item::WeakItem,
    delegate: RefCell<DelegateFn<T>>,
    rows: RefCell<KeyedRows<T, Item>>,
    /// The delegates in row order (tracked by `count` and `item_at`).
    items: Prop<Vec<Item>>,
    /// Bumped by `set_delegate` (rebuilds).
    revision: Prop<u64>,
    observer: RefCell<Option<Subscription>>,
    item_added: Signal<(usize, Item)>,
    item_removed: Signal<(usize, Item)>,
}

impl<T: Clone + PartialEq + 'static> RepeaterState<T> {
    fn create(&self) -> impl Fn(&Delegate<T>) -> Item + use<T> {
        let delegate = self.delegate.borrow().clone();
        move |context| delegate(context)
    }

    /// Emits, destroys and places after a change.
    fn finish(&self, applied: Applied<Item>) {
        for (index, item) in &applied.removed {
            self.item_removed.emit((*index, item.clone()));
        }
        for (_, item) in applied.removed {
            item.destroy();
        }
        let items = self.rows.borrow().objects();
        self.place(&items);
        self.items.set(items);
        for (index, item) in applied.added {
            self.item_added.emit((index, item));
        }
    }

    /// Puts the delegates right after the repeater in its parent.
    fn place(&self, items: &[Item]) {
        let Some(repeater) = self.repeater.upgrade() else {
            return;
        };
        if let Some(parent) = repeater.parent_untracked() {
            parent.place_after(&repeater, items);
        }
    }

    fn rebuild(&self, model: Option<Model<T>>) {
        batch(|| {
            *self.observer.borrow_mut() = None;
            let create = self.create();
            let applied = rebuild_rows(&self.rows, model.as_ref(), &create);
            self.finish(applied);
        });
    }

    fn apply(&self, model: &Model<T>, change: &ModelChange) {
        batch(|| {
            let create = self.create();
            let applied = apply_change(&self.rows, model, change, &create);
            self.finish(applied);
        });
    }
}

generic_element_handle! {
    /// One item per model row (QML `Repeater`).
    Repeater => RepeaterData
}

impl<T: Clone + PartialEq + 'static> Repeater<T> {
    /// A repeater creating delegates with `delegate`.
    pub fn new(delegate: impl Fn(&Delegate<T>) -> Item + 'static) -> Repeater<T> {
        batch(|| {
            let item = Item::new();
            item.visible.set(false);
            let model: Prop<Option<Model<T>>> = Prop::new(None);
            item.own(&model);
            let item_added = Signal::new();
            let item_removed = Signal::new();
            let state = Rc::new(RepeaterState {
                repeater: item.downgrade(),
                delegate: RefCell::new(Rc::new(delegate)),
                rows: RefCell::new(KeyedRows::new()),
                items: Prop::new(Vec::new()),
                revision: Prop::new(0),
                observer: RefCell::new(None),
                item_added: item_added.clone(),
                item_removed: item_removed.clone(),
            });

            // The model or the delegate function: rebuild and observe.
            let weak: Weak<RepeaterState<T>> = Rc::downgrade(&state);
            let key = {
                let (model, revision) = (model.clone(), state.revision.clone());
                move || (model.get(), revision.get())
            };
            item.scope().add(
                watch(key, move |(model, _)| {
                    let Some(state) = weak.upgrade() else {
                        return;
                    };
                    state.rebuild(model.clone());
                    if let Some(model) = model {
                        let weak = Rc::downgrade(&state);
                        let observed = model.clone();
                        let observer = model.observe(move |change| {
                            if let Some(state) = weak.upgrade() {
                                state.apply(&observed, change);
                            }
                        });
                        *state.observer.borrow_mut() = Some(observer);
                    }
                })
                .into_subscription(),
            );
            // A new parent: the delegates move with the repeater.
            let weak = Rc::downgrade(&state);
            let parent_key = {
                let item = item.downgrade();
                move || item.upgrade().and_then(|item| item.parent())
            };
            item.scope().add(
                watch(parent_key, move |_parent| {
                    if let Some(state) = weak.upgrade() {
                        let items = state.items.get_untracked();
                        state.place(&items);
                    }
                })
                .into_subscription(),
            );
            // The delegates go with the repeater (the scope owns the state).
            let owned = state.clone();
            item.scope().on_drop(move || {
                *owned.observer.borrow_mut() = None;
                let rows = std::mem::take(&mut owned.rows.borrow_mut().rows);
                for (index, (_, _, delegate)) in rows.into_iter().enumerate().rev() {
                    owned.item_removed.emit((index, delegate.clone()));
                    delegate.destroy();
                }
                owned.items.set(Vec::new());
            });
            Repeater(Rc::new(RepeaterData {
                item,
                model,
                item_added,
                item_removed,
                state,
            }))
        })
    }

    /// Replaces the delegate function (rebuilds).
    pub fn set_delegate(&self, delegate: impl Fn(&Delegate<T>) -> Item + 'static) {
        *self.state.delegate.borrow_mut() = Rc::new(delegate);
        self.state.revision.update(|r| *r += 1);
    }

    /// The number of delegates (tracked).
    pub fn count(&self) -> usize {
        self.state.items.with(Vec::len)
    }

    /// The delegate of row `index` (tracked).
    pub fn item_at(&self, index: usize) -> Option<Item> {
        self.state.items.with(|items| items.get(index).cloned())
    }
}

/// A loader's state (QML `Loader.status`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum LoaderStatus {
    /// Inactive or no component.
    #[default]
    Null,
    /// The item exists.
    Ready,
}

/// The props of a [`Loader`].
pub struct LoaderData {
    /// The item.
    pub item: Item,
    /// Whether the component's item should exist (default true).
    pub active: Prop<bool>,
    /// The component.
    pub source_component: Prop<Option<Component>>,
    /// The loaded item (read-only).
    pub loaded_item: Memo<Option<Item>>,
    /// The state (read-only).
    pub status: Memo<LoaderStatus>,
    /// Emitted after an item was created.
    pub loaded: Signal<()>,
}

element_handle! {
    /// Creates an item lazily (QML `Loader`).
    Loader => LoaderData
}

impl Loader {
    /// An active loader without component.
    pub fn new() -> Loader {
        batch(|| {
            let item = Item::new();
            let active = Prop::new(true);
            let source_component: Prop<Option<Component>> = Prop::new(None);
            let current: Prop<Option<Item>> = Prop::new(None);
            let loaded: Signal<()> = Signal::new();
            item.own(&active);
            item.own(&source_component);
            let status = {
                let current = current.clone();
                Memo::new(move || {
                    if current.with(Option::is_some) {
                        LoaderStatus::Ready
                    } else {
                        LoaderStatus::Null
                    }
                })
            };
            item.own(status.prop());
            // The loaded item's size bindings to the loader (QML's rules).
            let bound = Rc::new(Cell::new((false, false)));

            let key = {
                let (active, component) = (active.clone(), source_component.clone());
                move || (active.get(), component.get())
            };
            let action = {
                let (weak, current, loaded, bound) = (
                    item.downgrade(),
                    current.clone(),
                    loaded.clone(),
                    bound.clone(),
                );
                move |(active, component): (bool, Option<Component>)| {
                    let Some(loader) = weak.upgrade() else {
                        return;
                    };
                    if let Some(old) = current.get_untracked() {
                        loader.implicit_width.unbind();
                        loader.implicit_height.unbind();
                        current.set(None);
                        old.destroy();
                    }
                    bound.set((false, false));
                    let Some(component) = component.filter(|_| active) else {
                        return;
                    };
                    let child = component.create();
                    loader.add_child(&child);
                    child.x.set(0.0);
                    child.y.set(0.0);
                    let width = child.width.clone();
                    loader.implicit_width.bind(move || width.get());
                    let height = child.height.clone();
                    loader.implicit_height.bind(move || height.get());
                    current.set(Some(child));
                    loaded.emit(());
                }
            };
            item.scope().add(watch(key, action).into_subscription());

            let size_key = {
                let (weak, current) = (item.downgrade(), current.clone());
                move || {
                    if let Some(loader) = weak.upgrade() {
                        let _ = (loader.width.get(), loader.height.get());
                    }
                    current.get()
                }
            };
            let size_action = {
                let (weak, bound) = (item.downgrade(), bound.clone());
                move |child: Option<Item>| {
                    let (Some(loader), Some(child)) = (weak.upgrade(), child) else {
                        return;
                    };
                    let (mut width_bound, mut height_bound) = bound.get();
                    if !width_bound && !loader.width.has_default_binding() {
                        let width = loader.width.clone();
                        child.width.bind(move || width.get());
                        width_bound = true;
                    }
                    if !height_bound && !loader.height.has_default_binding() {
                        let height = loader.height.clone();
                        child.height.bind(move || height.get());
                        height_bound = true;
                    }
                    bound.set((width_bound, height_bound));
                }
            };
            item.scope()
                .add(watch(size_key, size_action).into_subscription());

            Loader(Rc::new(LoaderData {
                item,
                active,
                source_component,
                loaded_item: current.read_only(),
                status,
                loaded,
            }))
        })
    }

    /// An active loader of `component`.
    pub fn with_component(component: Component) -> Loader {
        let loader = Loader::new();
        loader.source_component.set(Some(component));
        loader
    }
}

/// Creates an object while active (Quickshell `LazyLoader`). Cheap to clone.
pub struct LazyLoader<T: Dispose + Clone + PartialEq + 'static> {
    /// Whether the object should exist (default false).
    pub active: Prop<bool>,
    object: Prop<Option<T>>,
    _guard: Rc<DisposeGuard>,
}

/// Runs its closure when the last handle drops (and cancels what it
/// holds).
struct DisposeGuard {
    _subscriptions: Vec<Subscription>,
    on_drop: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Drop for DisposeGuard {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.borrow_mut().take() {
            on_drop();
        }
    }
}

impl<T: Dispose + Clone + PartialEq + 'static> Clone for LazyLoader<T> {
    fn clone(&self) -> Self {
        LazyLoader {
            active: self.active.clone(),
            object: self.object.clone(),
            _guard: self._guard.clone(),
        }
    }
}

impl<T: Dispose + Clone + PartialEq + 'static> LazyLoader<T> {
    /// An inactive loader creating objects with `create`.
    pub fn new(create: impl Fn() -> T + 'static) -> LazyLoader<T> {
        let active = Prop::new(false);
        let object: Prop<Option<T>> = Prop::new(None);
        let subscription = {
            let object = object.clone();
            active.on_change(move |&active| {
                let current = object.get_untracked();
                match (active, current) {
                    (true, None) => {
                        let created = untracked(&create);
                        object.set(Some(created));
                    }
                    (false, Some(current)) => {
                        object.set(None);
                        current.dispose();
                    }
                    _ => {}
                }
            })
        };
        let on_drop = {
            let object = object.clone();
            move || {
                if let Some(current) = object.get_untracked() {
                    object.set(None);
                    current.dispose();
                }
            }
        };
        LazyLoader {
            active,
            object,
            _guard: Rc::new(DisposeGuard {
                _subscriptions: vec![subscription],
                on_drop: RefCell::new(Some(Box::new(on_drop))),
            }),
        }
    }

    /// The object (tracked).
    pub fn get(&self) -> Option<T> {
        self.object.get()
    }
}

/// One object per model row (Quickshell `Variants`). Dropping it disposes
/// every object.
pub struct Instantiator<T: Dispose + Clone + PartialEq + 'static, M: Clone + PartialEq + 'static> {
    /// The model.
    pub model: Prop<Option<Model<M>>>,
    /// An object was created (row index, object).
    pub object_added: Signal<(usize, T)>,
    /// An object is about to be disposed (row index, object).
    pub object_removed: Signal<(usize, T)>,
    objects: Prop<Vec<T>>,
    _guard: Rc<DisposeGuard>,
}

/// An instantiator's object factory.
type CreateFn<M, T> = Rc<dyn Fn(&Delegate<M>) -> T>;

/// An instantiator's objects.
struct InstantiatorState<T: 'static, M: 'static> {
    create: CreateFn<M, T>,
    rows: RefCell<KeyedRows<M, T>>,
    objects: Prop<Vec<T>>,
    observer: RefCell<Option<Subscription>>,
    object_added: Signal<(usize, T)>,
    object_removed: Signal<(usize, T)>,
}

impl<T: Dispose + Clone + PartialEq + 'static, M: Clone + PartialEq + 'static>
    InstantiatorState<T, M>
{
    fn finish(&self, applied: Applied<T>) {
        for (index, object) in &applied.removed {
            self.object_removed.emit((*index, object.clone()));
        }
        for (_, object) in applied.removed {
            object.dispose();
        }
        self.objects.set(self.rows.borrow().objects());
        for (index, object) in applied.added {
            self.object_added.emit((index, object));
        }
    }

    fn rebuild(&self, model: Option<&Model<M>>) {
        batch(|| {
            *self.observer.borrow_mut() = None;
            let create = self.create.clone();
            let applied = rebuild_rows(&self.rows, model, &*create);
            self.finish(applied);
        });
    }

    fn apply(&self, model: &Model<M>, change: &ModelChange) {
        batch(|| {
            let create = self.create.clone();
            let applied = apply_change(&self.rows, model, change, &*create);
            self.finish(applied);
        });
    }

    fn dispose_all(&self) {
        *self.observer.borrow_mut() = None;
        let rows = std::mem::take(&mut self.rows.borrow_mut().rows);
        for (index, (_, _, object)) in rows.into_iter().enumerate().rev() {
            self.object_removed.emit((index, object.clone()));
            object.dispose();
        }
        self.objects.set(Vec::new());
    }
}

impl<T: Dispose + Clone + PartialEq + 'static, M: Clone + PartialEq + 'static> Clone
    for Instantiator<T, M>
{
    fn clone(&self) -> Self {
        Instantiator {
            model: self.model.clone(),
            object_added: self.object_added.clone(),
            object_removed: self.object_removed.clone(),
            objects: self.objects.clone(),
            _guard: self._guard.clone(),
        }
    }
}

impl<T: Dispose + Clone + PartialEq + 'static, M: Clone + PartialEq + 'static> Instantiator<T, M> {
    /// An instantiator over `model` creating objects with `create`.
    pub fn new(
        model: Option<Model<M>>,
        create: impl Fn(&Delegate<M>) -> T + 'static,
    ) -> Instantiator<T, M> {
        batch(|| {
            let model_prop = Prop::new(model);
            let object_added = Signal::new();
            let object_removed = Signal::new();
            let objects = Prop::new(Vec::new());
            let state = Rc::new(InstantiatorState {
                create: Rc::new(create),
                rows: RefCell::new(KeyedRows::new()),
                objects: objects.clone(),
                observer: RefCell::new(None),
                object_added: object_added.clone(),
                object_removed: object_removed.clone(),
            });
            let weak = Rc::downgrade(&state);
            let key = {
                let model = model_prop.clone();
                move || model.get()
            };
            let follow = watch(key, move |model: Option<Model<M>>| {
                let Some(state) = weak.upgrade() else {
                    return;
                };
                state.rebuild(model.as_ref());
                if let Some(model) = model {
                    let weak = Rc::downgrade(&state);
                    let observed = model.clone();
                    let observer = model.observe(move |change| {
                        if let Some(state) = weak.upgrade() {
                            state.apply(&observed, change);
                        }
                    });
                    *state.observer.borrow_mut() = Some(observer);
                }
            });
            let owned = state.clone();
            Instantiator {
                model: model_prop,
                object_added,
                object_removed,
                objects,
                _guard: Rc::new(DisposeGuard {
                    _subscriptions: vec![follow.into_subscription()],
                    on_drop: RefCell::new(Some(Box::new(move || owned.dispose_all()))),
                }),
            }
        })
    }

    /// The objects in row order (tracked).
    pub fn objects(&self) -> Vec<T> {
        self.objects.get()
    }

    /// The number of objects (tracked).
    pub fn count(&self) -> usize {
        self.objects.with(|objects| objects.len())
    }
}

impl Default for Loader {
    fn default() -> Self {
        Loader::new()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::model::{ListModel, VecModel};

    fn named(name: &str) -> Item {
        let item = Item::new();
        item.set_debug_name(name);
        item
    }

    fn labels(items: &[Item]) -> Vec<String> {
        items.iter().map(Item::debug_name).collect()
    }

    /// A repeater whose delegates are named after their row data.
    fn repeater(model: &VecModel<&'static str>) -> Repeater<&'static str> {
        let repeater = Repeater::new(|delegate: &Delegate<&'static str>| {
            let item = named(delegate.data.get_untracked());
            let (item_weak, data) = (item.downgrade(), delegate.data.clone());
            data.on_change(move |name| {
                if let Some(item) = item_weak.upgrade() {
                    item.set_debug_name(name);
                }
            })
            .detach();
            item
        });
        repeater.model.set(Some(model.model()));
        repeater
    }

    #[test]
    fn delegates_follow_the_repeater_in_row_order() {
        let column = named("column");
        let header = named("header");
        let footer = named("footer");
        column.add_child(&header);
        let model = VecModel::from_vec(vec!["a", "b", "c"]);
        let rep = repeater(&model);
        rep.item.set_debug_name("repeater");
        column.add_child(&rep);
        column.add_child(&footer);
        assert_eq!(
            labels(&column.children()),
            ["header", "repeater", "a", "b", "c", "footer"]
        );
        assert_eq!(rep.count(), 3);
        assert!(!rep.item.visible.get());
    }

    #[test]
    fn granular_changes_touch_exactly_their_delegates() {
        let parent = named("parent");
        let model = VecModel::from_vec(vec!["a", "b", "c"]);
        let rep = repeater(&model);
        parent.add_child(&rep);
        let added = Rc::new(RefCell::new(Vec::new()));
        let removed = Rc::new(RefCell::new(Vec::new()));
        let _a = {
            let added = added.clone();
            rep.item_added
                .connect(move |(i, item)| added.borrow_mut().push((*i, item.debug_name())))
        };
        let _r = {
            let removed = removed.clone();
            rep.item_removed
                .connect(move |(i, item)| removed.borrow_mut().push((*i, item.debug_name())))
        };
        let a = rep.item_at(0).unwrap();
        let c = rep.item_at(2).unwrap();
        model.insert(1, "x");
        assert_eq!(*added.borrow(), vec![(1, "x".to_owned())]);
        assert_eq!(rep.item_at(0).as_ref(), Some(&a));
        let b = rep.item_at(2).unwrap();
        model.remove(2);
        assert_eq!(*removed.borrow(), vec![(2, "b".to_owned())]);
        assert!(b.is_destroyed());
        model.move_rows(2, 0, 1);
        assert_eq!(rep.item_at(0).as_ref(), Some(&c));
        assert_eq!(labels(&parent.children()[1..]), ["c", "a", "x"]);
        model.set(1, "A");
        assert_eq!(
            rep.item_at(1).as_ref(),
            Some(&a),
            "Changed keeps the delegate"
        );
        assert_eq!(a.debug_name(), "A");
        assert_eq!(added.borrow().len(), 1);
    }

    type Observer = Rc<dyn Fn(&ModelChange)>;

    /// A model whose rows keep their keys across `Reset`.
    struct ResetModel {
        rows: RefCell<Vec<(ModelKey, &'static str)>>,
        observers: RefCell<Vec<Observer>>,
    }

    impl ListModel<&'static str> for Rc<ResetModel> {
        fn row_count(&self) -> usize {
            self.rows.borrow().len()
        }
        fn row(&self, index: usize) -> Option<&'static str> {
            self.rows.borrow().get(index).map(|r| r.1)
        }
        fn row_key(&self, index: usize) -> Option<ModelKey> {
            self.rows.borrow().get(index).map(|r| r.0)
        }
        fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
            self.observers.borrow_mut().push(observer);
            Subscription::empty()
        }
    }

    #[test]
    fn reset_keeps_the_delegates_of_surviving_keys() {
        let source = Rc::new(ResetModel {
            rows: RefCell::new(vec![(1, "a"), (2, "b"), (3, "c")]),
            observers: RefCell::new(Vec::new()),
        });
        let model = Model::new(source.clone());
        let rep =
            Repeater::new(|delegate: &Delegate<&'static str>| named(delegate.data.get_untracked()));
        rep.model.set(Some(model));
        let parent = named("parent");
        parent.add_child(&rep);
        let a = rep.item_at(0).unwrap();
        let b = rep.item_at(1).unwrap();
        let c = rep.item_at(2).unwrap();
        *source.rows.borrow_mut() = vec![(3, "c"), (4, "d"), (1, "a")];
        let observers = source.observers.borrow().clone();
        for observer in observers {
            observer(&ModelChange::Reset);
        }
        assert_eq!(rep.item_at(0).as_ref(), Some(&c));
        assert_eq!(rep.item_at(2).as_ref(), Some(&a));
        assert!(b.is_destroyed());
        assert!(!a.is_destroyed() && !c.is_destroyed());
        assert_eq!(labels(&parent.children()[1..]), ["c", "d", "a"]);
    }

    #[test]
    fn a_new_model_rebuilds_and_destroying_the_repeater_destroys_delegates() {
        let parent = named("parent");
        let model = VecModel::from_vec(vec!["a"]);
        let rep = repeater(&model);
        parent.add_child(&rep);
        let a = rep.item_at(0).unwrap();
        rep.model
            .set(Some(VecModel::from_vec(vec!["p", "q"]).model()));
        assert!(a.is_destroyed());
        assert_eq!(rep.count(), 2);
        let p = rep.item_at(0).unwrap();
        rep.item.destroy();
        assert!(p.is_destroyed());
        assert_eq!(parent.child_count(), 0);
    }

    #[test]
    fn loader_size_rules() {
        let component = Component::new(|| {
            let item = Item::new();
            item.width.set(40.0);
            item.height.set(30.0);
            item
        });
        let loader = Loader::new();
        let loads = Rc::new(Cell::new(0));
        let _sub = {
            let loads = loads.clone();
            loader.loaded.connect(move |_| loads.set(loads.get() + 1))
        };
        assert_eq!(loader.status.get(), LoaderStatus::Null);
        loader.source_component.set(Some(component.clone()));
        assert_eq!(loader.status.get(), LoaderStatus::Ready);
        assert_eq!(loads.get(), 1);
        let item = loader.loaded_item.get().unwrap();
        assert_eq!(item.parent(), Some(loader.item.clone()));
        // Not assigned: the loader takes the item's size.
        assert_eq!((loader.width.get(), loader.height.get()), (40.0, 30.0));
        item.width.set(50.0);
        assert_eq!(loader.width.get(), 50.0);
        // Assigned: the item takes the loader's.
        loader.width.set(100.0);
        assert_eq!(item.width.get(), 100.0);
        assert_eq!(item.height.get(), 30.0);
        loader.width.set(120.0);
        assert_eq!(item.width.get(), 120.0);
        // Deactivating destroys the item.
        loader.active.set(false);
        assert!(item.is_destroyed());
        assert_eq!(loader.status.get(), LoaderStatus::Null);
        loader.active.set(true);
        let again = loader.loaded_item.get().unwrap();
        assert_ne!(again, item);
        assert_eq!(
            again.width.get(),
            120.0,
            "a new item gets the assigned width"
        );
        assert_eq!(loads.get(), 2);
    }

    #[derive(Clone)]
    struct Token {
        id: u32,
        disposed: Rc<RefCell<Vec<u32>>>,
    }

    impl PartialEq for Token {
        fn eq(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    impl Dispose for Token {
        fn dispose(&self) {
            self.disposed.borrow_mut().push(self.id);
        }
    }

    #[test]
    fn lazy_loader_creates_while_active_and_disposes() {
        let disposed = Rc::new(RefCell::new(Vec::new()));
        let next = Rc::new(Cell::new(0));
        let loader = {
            let (disposed, next) = (disposed.clone(), next.clone());
            LazyLoader::new(move || {
                next.set(next.get() + 1);
                Token {
                    id: next.get(),
                    disposed: disposed.clone(),
                }
            })
        };
        assert!(loader.get().is_none());
        loader.active.set(true);
        assert_eq!(loader.get().map(|t| t.id), Some(1));
        loader.active.set(false);
        assert_eq!(*disposed.borrow(), vec![1]);
        assert!(loader.get().is_none());
        loader.active.set(true);
        let clone = loader.clone();
        drop(loader);
        assert_eq!(*disposed.borrow(), vec![1], "a clone keeps it");
        drop(clone);
        assert_eq!(
            *disposed.borrow(),
            vec![1, 2],
            "the last handle disposes it"
        );
    }

    #[test]
    fn instantiator_disposes_rows_that_go_and_everything_on_drop() {
        let disposed = Rc::new(RefCell::new(Vec::new()));
        let model = VecModel::from_vec(vec![10u32, 20, 30]);
        let instantiator = {
            let disposed = disposed.clone();
            Instantiator::new(Some(model.model()), move |delegate: &Delegate<u32>| Token {
                id: delegate.data.get_untracked(),
                disposed: disposed.clone(),
            })
        };
        assert_eq!(instantiator.count(), 3);
        model.remove(1);
        assert_eq!(*disposed.borrow(), vec![20]);
        model.push(40);
        assert_eq!(
            instantiator
                .objects()
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            vec![10, 30, 40]
        );
        drop(instantiator);
        let mut all = disposed.borrow().clone();
        all.sort_unstable();
        assert_eq!(all, vec![10, 20, 30, 40]);
    }
}
