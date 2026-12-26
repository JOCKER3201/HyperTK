//! HyperTK, no upstream counterpart: list models. Group A (tk-items).
//!
//! A [`ListModel`] has rows of one type, a stable key per row and change
//! notifications; [`Model`] is the shared, type-erased handle that views
//! (`Repeater`, `Instantiator`, `ListView`, `GridView`) and bindings use.
//! Reading `Model::len`/`get` inside a binding tracks the model (any
//! change re-evaluates it).
//!
//! Change notifications follow Qt's `QAbstractItemModel` signals, after the
//! fact: `Inserted { index, count }` (the new rows are at
//! `index..index + count`), `Removed { index, count }` (the rows that were
//! at `index..index + count` are gone), `Moved { from, to, count }` (the
//! rows at `from..from + count` are now at `to..to + count`, indices of the
//! model after the move), `Changed { index, count }` (data of those rows
//! changed, keys unchanged), `Reset` (anything may have changed; consumers
//! match rows by key). Observers run synchronously in the mutating call,
//! inside a batch.
//!
//! Keys: a row keeps its key while it exists; a key is never reused by
//! another row of the same model. Views keep the delegate of a row with
//! the same key ("keyed by model identity").

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use crate::reactive::{Prop, Subscription, batch, untracked};

/// A model observer with its id.
type Observer = (u64, Rc<dyn Fn(&ModelChange)>);

/// Observers of a model: (id, observer).
#[derive(Default)]
struct Observers {
    list: RefCell<Vec<Observer>>,
    next: Cell<u64>,
}

impl Observers {
    fn subscribe(self: &Rc<Self>, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
        let id = self.next.get() + 1;
        self.next.set(id);
        self.list.borrow_mut().push((id, observer));
        let weak = Rc::downgrade(self);
        Subscription::new(move || {
            if let Some(observers) = weak.upgrade() {
                // Dropped outside the borrow: the observer may own things
                // that unsubscribe from this list.
                let removed = {
                    let mut list = observers.list.borrow_mut();
                    let index = list.iter().position(|(i, _)| *i == id);
                    index.map(|index| list.remove(index))
                };
                drop(removed);
            }
        })
    }

    /// Calls every observer (inside a batch; the list may change meanwhile).
    fn notify(&self, change: &ModelChange) {
        let snapshot = self.list.borrow().clone();
        batch(|| {
            for (id, observer) in snapshot {
                let connected = self.list.borrow().iter().any(|(i, _)| *i == id);
                if connected {
                    observer(change);
                }
            }
        });
    }
}

/// A row's stable identity within its model.
pub type ModelKey = u64;

/// A change of a model (see the module documentation).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ModelChange {
    /// Anything changed.
    Reset,
    /// Rows were inserted.
    Inserted {
        /// The first new row.
        index: usize,
        /// How many.
        count: usize,
    },
    /// Rows were removed.
    Removed {
        /// The first removed row.
        index: usize,
        /// How many.
        count: usize,
    },
    /// Rows were moved.
    Moved {
        /// Where they were.
        from: usize,
        /// Where they are.
        to: usize,
        /// How many.
        count: usize,
    },
    /// Rows' data changed.
    Changed {
        /// The first changed row.
        index: usize,
        /// How many.
        count: usize,
    },
}

/// A list of rows with stable keys and change notifications.
pub trait ListModel<T>: 'static {
    /// The number of rows.
    fn row_count(&self) -> usize;
    /// A row's data.
    fn row(&self, index: usize) -> Option<T>;
    /// A row's key.
    fn row_key(&self, index: usize) -> Option<ModelKey>;
    /// Registers an observer of changes.
    fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription;
}

/// A shared handle to a model. Equality is identity.
pub struct Model<T: 'static> {
    inner: Rc<dyn ListModel<T>>,
    tracker: Rc<ModelTracker>,
}

/// Makes reads of a model trackable: a version bumped by every change.
struct ModelTracker {
    version: Prop<u64>,
    _subscription: Subscription,
}

impl ModelTracker {
    fn new<T: 'static>(model: &dyn ListModel<T>) -> Rc<ModelTracker> {
        let version = Prop::new(0u64);
        let weak = version.downgrade();
        let subscription = model.subscribe(Rc::new(move |_change: &ModelChange| {
            if let Some(version) = weak.upgrade() {
                version.update(|v| *v += 1);
            }
        }));
        Rc::new(ModelTracker {
            version,
            _subscription: subscription,
        })
    }

    fn track(&self) {
        let _ = self.version.get();
    }
}

impl<T: 'static> Clone for Model<T> {
    fn clone(&self) -> Self {
        Model {
            inner: self.inner.clone(),
            tracker: self.tracker.clone(),
        }
    }
}

impl<T: 'static> PartialEq for Model<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl<T: Clone + 'static> Model<T> {
    /// Wraps a model.
    pub fn new(model: impl ListModel<T>) -> Model<T> {
        Model::from_rc(Rc::new(model))
    }

    fn from_rc(inner: Rc<dyn ListModel<T>>) -> Model<T> {
        let tracker = ModelTracker::new(&*inner);
        Model { inner, tracker }
    }

    /// The number of rows (tracked).
    pub fn len(&self) -> usize {
        self.tracker.track();
        self.inner.row_count()
    }

    /// Whether it has no rows (tracked).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A row (tracked).
    pub fn get(&self, index: usize) -> Option<T> {
        self.tracker.track();
        self.inner.row(index)
    }

    /// A row's key (untracked).
    pub fn key(&self, index: usize) -> Option<ModelKey> {
        self.inner.row_key(index)
    }

    /// All rows (tracked).
    pub fn rows(&self) -> Vec<T> {
        self.tracker.track();
        (0..self.inner.row_count())
            .filter_map(|index| self.inner.row(index))
            .collect()
    }

    /// Observes changes.
    pub fn observe(&self, observer: impl Fn(&ModelChange) + 'static) -> Subscription {
        self.inner.subscribe(Rc::new(observer))
    }
}

/// A model owning its rows (QML `ListModel`). Cheap to clone (shared).
pub struct VecModel<T: 'static> {
    inner: Rc<VecInner<T>>,
}

/// The rows of a [`VecModel`] and its bookkeeping.
struct VecInner<T: 'static> {
    rows: RefCell<Vec<(ModelKey, T)>>,
    next_key: Cell<ModelKey>,
    observers: Rc<Observers>,
    version: Prop<u64>,
    /// The shared handle while one exists (weak: the handle owns this).
    model: RefCell<Option<WeakModel<T>>>,
    /// What keeps a derived model following its source (`model_from_prop`).
    keep: RefCell<Option<Subscription>>,
}

/// The parts of a [`Model`], weakly.
struct WeakModel<T: 'static> {
    inner: std::rc::Weak<dyn ListModel<T>>,
    tracker: std::rc::Weak<ModelTracker>,
}

/// The list side of a [`VecModel`] (what its [`Model`] wraps).
struct VecList<T: 'static>(Rc<VecInner<T>>);

impl<T: Clone + 'static> ListModel<T> for VecList<T> {
    fn row_count(&self) -> usize {
        self.0.rows.borrow().len()
    }

    fn row(&self, index: usize) -> Option<T> {
        self.0.rows.borrow().get(index).map(|(_, row)| row.clone())
    }

    fn row_key(&self, index: usize) -> Option<ModelKey> {
        self.0.rows.borrow().get(index).map(|(key, _)| *key)
    }

    fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
        self.0.observers.subscribe(observer)
    }
}

impl<T: 'static> Clone for VecModel<T> {
    fn clone(&self) -> Self {
        VecModel {
            inner: self.inner.clone(),
        }
    }
}

impl<T: Clone + PartialEq + 'static> VecModel<T> {
    /// An empty model.
    pub fn new() -> VecModel<T> {
        VecModel::from_vec(Vec::new())
    }

    /// A model of `rows` (keys 0, 1, 2, ...).
    pub fn from_vec(rows: Vec<T>) -> VecModel<T> {
        let count = rows.len() as ModelKey;
        VecModel {
            inner: Rc::new(VecInner {
                rows: RefCell::new((0..).zip(rows).collect()),
                next_key: Cell::new(count),
                observers: Rc::default(),
                version: Prop::new(0),
                model: RefCell::new(None),
                keep: RefCell::new(None),
            }),
        }
    }

    /// The shared handle.
    pub fn model(&self) -> Model<T> {
        if let Some(weak) = self.inner.model.borrow().as_ref()
            && let (Some(inner), Some(tracker)) = (weak.inner.upgrade(), weak.tracker.upgrade())
        {
            return Model { inner, tracker };
        }
        let model = Model::from_rc(Rc::new(VecList(self.inner.clone())));
        *self.inner.model.borrow_mut() = Some(WeakModel {
            inner: Rc::downgrade(&model.inner),
            tracker: Rc::downgrade(&model.tracker),
        });
        model
    }

    fn track(&self) {
        let _ = self.inner.version.get();
    }

    fn new_key(&self) -> ModelKey {
        let key = self.inner.next_key.get();
        self.inner.next_key.set(key + 1);
        key
    }

    /// Bumps the version and notifies observers.
    fn emit(&self, change: ModelChange) {
        batch(|| {
            self.inner.version.update(|v| *v += 1);
            self.inner.observers.notify(&change);
        });
    }

    /// The number of rows (tracked).
    pub fn len(&self) -> usize {
        self.track();
        self.inner.rows.borrow().len()
    }

    /// Whether it is empty (tracked).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A row (tracked).
    pub fn get(&self, index: usize) -> Option<T> {
        self.track();
        self.inner
            .rows
            .borrow()
            .get(index)
            .map(|(_, row)| row.clone())
    }

    /// All rows (tracked).
    pub fn rows(&self) -> Vec<T> {
        self.track();
        self.inner
            .rows
            .borrow()
            .iter()
            .map(|(_, row)| row.clone())
            .collect()
    }

    /// The key of a row (untracked).
    pub fn key(&self, index: usize) -> Option<ModelKey> {
        self.inner.rows.borrow().get(index).map(|(key, _)| *key)
    }

    /// Appends a row (`Inserted`).
    pub fn push(&self, row: T) {
        let index = self.inner.rows.borrow().len();
        self.insert(index, row);
    }

    /// Inserts a row at `index` (`Inserted`; panics past the end).
    pub fn insert(&self, index: usize, row: T) {
        let key = self.new_key();
        self.inner.rows.borrow_mut().insert(index, (key, row));
        self.emit(ModelChange::Inserted { index, count: 1 });
    }

    /// Removes the row at `index` (`Removed`).
    pub fn remove(&self, index: usize) -> T {
        let (_, row) = self.inner.rows.borrow_mut().remove(index);
        self.emit(ModelChange::Removed { index, count: 1 });
        row
    }

    /// Moves `count` rows from `from` to `to` (`Moved`; indices after the
    /// move, as `ModelChange::Moved`).
    pub fn move_rows(&self, from: usize, to: usize, count: usize) {
        if count == 0 || from == to {
            return;
        }
        {
            let mut rows = self.inner.rows.borrow_mut();
            assert!(
                from + count <= rows.len() && to + count <= rows.len(),
                "VecModel::move_rows: {from}+{count} → {to} out of range ({} rows)",
                rows.len()
            );
            let moved: Vec<(ModelKey, T)> = rows.drain(from..from + count).collect();
            for (offset, row) in moved.into_iter().enumerate() {
                rows.insert(to + offset, row);
            }
        }
        self.emit(ModelChange::Moved { from, to, count });
    }

    /// Replaces a row's data, keeping its key (`Changed` if it differs).
    pub fn set(&self, index: usize, row: T) {
        let changed = {
            let mut rows = self.inner.rows.borrow_mut();
            let slot = &mut rows[index].1;
            if *slot == row {
                false
            } else {
                *slot = row;
                true
            }
        };
        if changed {
            self.emit(ModelChange::Changed { index, count: 1 });
        }
    }

    /// Removes every row (`Removed` of all, nothing when empty).
    pub fn clear(&self) {
        let count = {
            let mut rows = self.inner.rows.borrow_mut();
            let count = rows.len();
            rows.clear();
            count
        };
        if count > 0 {
            self.emit(ModelChange::Removed { index: 0, count });
        }
    }

    /// Replaces all rows, new keys (`Reset`).
    pub fn reset(&self, rows: Vec<T>) {
        let keyed: Vec<(ModelKey, T)> = rows.into_iter().map(|row| (self.new_key(), row)).collect();
        *self.inner.rows.borrow_mut() = keyed;
        self.emit(ModelChange::Reset);
    }

    /// Replaces all rows, keeping the key of every old row whose
    /// `key_of` equals a new row's (the first match, in order); emits the
    /// removals (descending), then the moves, then the insertions
    /// (ascending), then `Changed` for kept rows whose data differs, so that
    /// applying them in order to the old list gives the new one.
    pub fn replace_by_key<K: Hash + Eq>(&self, rows: Vec<T>, key_of: impl Fn(&T) -> K) {
        let old: Vec<(ModelKey, T)> = self.inner.rows.borrow().clone();
        // Match every new row with the first unused old row of equal key.
        let mut by_key: HashMap<K, Vec<usize>> = HashMap::new();
        for (index, (_, row)) in old.iter().enumerate().rev() {
            by_key.entry(key_of(row)).or_default().push(index);
        }
        let matches: Vec<Option<usize>> = rows
            .iter()
            .map(|row| by_key.get_mut(&key_of(row)).and_then(Vec::pop))
            .collect();
        let mut kept = vec![false; old.len()];
        for index in matches.iter().flatten() {
            kept[*index] = true;
        }

        let mut changes = Vec::new();
        // Removals, descending; the working list holds old indices.
        let mut working: Vec<usize> = (0..old.len()).collect();
        for index in (0..old.len()).rev() {
            if !kept[index] {
                working.remove(index);
                changes.push(ModelChange::Removed { index, count: 1 });
            }
        }
        // Moves: bring the kept rows into the new order.
        let target: Vec<usize> = matches.iter().flatten().copied().collect();
        for (position, want) in target.iter().enumerate() {
            if working[position] != *want {
                let from = working
                    .iter()
                    .position(|old_index| old_index == want)
                    .expect("a kept row is in the working list");
                let row = working.remove(from);
                working.insert(position, row);
                changes.push(ModelChange::Moved {
                    from,
                    to: position,
                    count: 1,
                });
            }
        }
        // Insertions, ascending; Changed for kept rows whose data differs.
        let mut new_rows: Vec<(ModelKey, T)> = Vec::with_capacity(rows.len());
        let mut changed = Vec::new();
        for (index, (row, matched)) in rows.into_iter().zip(&matches).enumerate() {
            match matched {
                Some(old_index) => {
                    let (key, old_row) = &old[*old_index];
                    if *old_row != row {
                        changed.push(index);
                    }
                    new_rows.push((*key, row));
                }
                None => {
                    changes.push(ModelChange::Inserted { index, count: 1 });
                    new_rows.push((self.new_key(), row));
                }
            }
        }
        changes.extend(
            changed
                .into_iter()
                .map(|index| ModelChange::Changed { index, count: 1 }),
        );
        if changes.is_empty() {
            return;
        }
        *self.inner.rows.borrow_mut() = new_rows;
        batch(|| {
            self.inner.version.update(|v| *v += 1);
            for change in &changes {
                self.inner.observers.notify(change);
            }
        });
    }
}

/// A model whose rows are `0..count` (QML `model: 5`); the key of row `i`
/// is `i`.
pub struct CountModel {
    count: Prop<usize>,
    shared: Rc<CountShared>,
}

struct CountShared {
    observers: Rc<Observers>,
    /// The count the observers know.
    current: Cell<usize>,
    _follow: RefCell<Option<Subscription>>,
}

impl CountModel {
    /// `count` rows.
    pub fn new(count: usize) -> CountModel {
        CountModel::bound(Prop::new(count))
    }

    /// Rows following a prop (shrinking emits `Removed` at the end, growing
    /// `Inserted` at the end).
    pub fn bound(count: Prop<usize>) -> CountModel {
        let current = count.get_untracked();
        let shared = Rc::new(CountShared {
            observers: Rc::default(),
            current: Cell::new(current),
            _follow: RefCell::new(None),
        });
        let weak = Rc::downgrade(&shared);
        let follow = count.on_change(move |&count| {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let old = shared.current.replace(count);
            if count > old {
                shared.observers.notify(&ModelChange::Inserted {
                    index: old,
                    count: count - old,
                });
            } else if count < old {
                shared.observers.notify(&ModelChange::Removed {
                    index: count,
                    count: old - count,
                });
            }
        });
        *shared._follow.borrow_mut() = Some(follow);
        CountModel { count, shared }
    }
}

impl ListModel<usize> for CountModel {
    fn row_count(&self) -> usize {
        let _ = &self.count;
        self.shared.current.get()
    }
    fn row(&self, index: usize) -> Option<usize> {
        (index < self.shared.current.get()).then_some(index)
    }
    fn row_key(&self, index: usize) -> Option<ModelKey> {
        (index < self.shared.current.get()).then_some(index as ModelKey)
    }
    fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
        self.shared.observers.subscribe(observer)
    }
}

/// A model following a `Prop<Vec<T>>` (QML's JS array models): every
/// change of the prop is applied with [`VecModel::replace_by_key`]
/// semantics, so rows whose key stays keep their delegates.
pub fn model_from_prop<T: Clone + PartialEq + 'static, K: Hash + Eq + 'static>(
    rows: &Prop<Vec<T>>,
    key_of: impl Fn(&T) -> K + 'static,
) -> Model<T> {
    let initial = untracked(|| rows.get());
    let model = VecModel::from_vec(Vec::new());
    model.replace_by_key(initial, &key_of);
    let weak = Rc::downgrade(&model.inner);
    let follow = rows.on_change(move |rows| {
        if let Some(inner) = weak.upgrade() {
            VecModel { inner }.replace_by_key(rows.clone(), &key_of);
        }
    });
    *model.inner.keep.borrow_mut() = Some(follow);
    model.model()
}

impl<T: Clone + PartialEq + 'static> Default for VecModel<T> {
    fn default() -> Self {
        VecModel::new()
    }
}

#[cfg(test)]
mod tests {
    // Change notifications are Qt's `QAbstractItemModel` signals after the
    // fact (module documentation); the expected lists are replayed.

    use std::cell::RefCell;

    use super::*;

    fn record<T: Clone + 'static>(
        model: &Model<T>,
    ) -> (Rc<RefCell<Vec<ModelChange>>>, Subscription) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let sub = {
            let log = log.clone();
            model.observe(move |change| log.borrow_mut().push(*change))
        };
        (log, sub)
    }

    /// Applies `changes` to `rows` as the module documentation defines
    /// them (data of inserted rows taken from `new`).
    fn replay<T: Clone>(mut rows: Vec<T>, changes: &[ModelChange], new: &[T]) -> Vec<T> {
        for change in changes {
            match *change {
                ModelChange::Removed { index, count } => {
                    rows.drain(index..index + count);
                }
                ModelChange::Inserted { index, count } => {
                    for (i, row) in new.iter().enumerate().skip(index).take(count) {
                        rows.insert(i, row.clone());
                    }
                }
                ModelChange::Moved { from, to, count } => {
                    let moved: Vec<T> = rows.drain(from..from + count).collect();
                    for (offset, row) in moved.into_iter().enumerate() {
                        rows.insert(to + offset, row);
                    }
                }
                ModelChange::Changed { index, count } => {
                    rows[index..index + count].clone_from_slice(&new[index..index + count]);
                }
                ModelChange::Reset => rows = new.to_vec(),
            }
        }
        rows
    }

    #[test]
    fn vec_model_notifications() {
        let model = VecModel::from_vec(vec!["a", "b"]);
        let handle = model.model();
        let (log, _sub) = record(&handle);
        model.push("c");
        model.insert(0, "z");
        assert_eq!(model.remove(1), "a");
        model.set(0, "y");
        model.set(0, "y");
        model.move_rows(2, 0, 1);
        model.clear();
        model.clear();
        model.reset(vec!["n"]);
        assert_eq!(
            *log.borrow(),
            vec![
                ModelChange::Inserted { index: 2, count: 1 },
                ModelChange::Inserted { index: 0, count: 1 },
                ModelChange::Removed { index: 1, count: 1 },
                ModelChange::Changed { index: 0, count: 1 },
                ModelChange::Moved {
                    from: 2,
                    to: 0,
                    count: 1
                },
                ModelChange::Removed { index: 0, count: 3 },
                ModelChange::Reset,
            ]
        );
        assert_eq!(handle.rows(), vec!["n"]);
        assert!(handle == model.model(), "one shared handle");
    }

    #[test]
    fn keys_are_stable_and_never_reused() {
        let model = VecModel::from_vec(vec![10, 20, 30]);
        assert_eq!((model.key(0), model.key(2)), (Some(0), Some(2)));
        model.remove(1);
        model.push(40);
        assert_eq!(model.key(1), Some(2), "row 30 keeps its key");
        assert_eq!(model.key(2), Some(3), "a new key for the new row");
    }

    #[test]
    fn replace_by_key_emits_changes_that_replay_to_the_new_list() {
        let model = VecModel::from_vec(vec!["a", "b", "c", "d"]);
        let keys_before: Vec<ModelKey> = (0..4).map(|i| model.key(i).unwrap()).collect();
        let (log, _sub) = record(&model.model());
        let new = vec!["d", "a", "x", "c"];
        model.replace_by_key(new.clone(), |row| *row);
        let changes = log.borrow().clone();
        assert_eq!(replay(vec!["a", "b", "c", "d"], &changes, &new), new);
        // Removals first (descending), then moves, then insertions.
        assert_eq!(changes[0], ModelChange::Removed { index: 1, count: 1 });
        assert!(matches!(
            changes.last(),
            Some(ModelChange::Inserted { index: 2, .. })
        ));
        // Surviving rows keep their keys.
        assert_eq!(model.key(0), Some(keys_before[3]));
        assert_eq!(model.key(1), Some(keys_before[0]));
        assert_eq!(model.key(3), Some(keys_before[2]));
        assert!(!keys_before.contains(&model.key(2).unwrap()));
    }

    #[test]
    fn replace_by_key_with_changed_data_and_duplicates() {
        #[derive(Clone, PartialEq, Debug)]
        struct Row(u32, &'static str);
        let model = VecModel::from_vec(vec![Row(1, "one"), Row(2, "two"), Row(1, "uno")]);
        let (log, _sub) = record(&model.model());
        let new = vec![
            Row(2, "zwei"),
            Row(1, "one"),
            Row(1, "eins"),
            Row(3, "drei"),
        ];
        model.replace_by_key(new.clone(), |row| row.0);
        let changes = log.borrow().clone();
        assert_eq!(
            replay(
                vec![Row(1, "one"), Row(2, "two"), Row(1, "uno")],
                &changes,
                &new
            ),
            new
        );
        assert!(changes.contains(&ModelChange::Changed { index: 0, count: 1 }));
        assert_eq!(model.rows(), new);
    }

    #[test]
    fn model_reads_are_tracked() {
        let model = VecModel::from_vec(vec![1, 2]);
        let handle = model.model();
        let total = {
            let handle = handle.clone();
            crate::reactive::Memo::new(move || handle.rows().iter().sum::<i32>())
        };
        assert_eq!(total.get(), 3);
        model.push(4);
        assert_eq!(total.get(), 7);
        assert_eq!(handle.len(), 3);
    }

    #[test]
    fn count_model_follows_its_prop() {
        let count = Prop::new(2usize);
        let model = Model::new(CountModel::bound(count.clone()));
        let (log, _sub) = record(&model);
        assert_eq!(model.rows(), vec![0, 1]);
        count.set(5);
        count.set(1);
        assert_eq!(
            *log.borrow(),
            vec![
                ModelChange::Inserted { index: 2, count: 3 },
                ModelChange::Removed { index: 1, count: 4 },
            ]
        );
        assert_eq!(model.key(0), Some(0));
        assert_eq!(model.len(), 1);
    }

    #[test]
    fn model_from_prop_applies_replace_by_key() {
        let rows = Prop::new(vec!["a", "b"]);
        let model = model_from_prop(&rows, |row| *row);
        let key_b = model.key(1);
        rows.set(vec!["b", "c"]);
        assert_eq!(model.rows(), vec!["b", "c"]);
        assert_eq!(model.key(0), key_b);
    }
}
