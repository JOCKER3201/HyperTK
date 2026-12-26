//! HyperTK, no upstream counterpart: tests of `crate::views`
//! (realisation, pooling and reuse, positions after model changes,
//! positioning modes, keyed resets, grids, key navigation).
//!
//! Expected positions are computed by hand from the layout rules of the
//! module documentation (rows of 50 px stacked from 0; the first visible
//! row is the anchor kept in place, as Android's `RecyclerView` keeps its
//! anchor view).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk_core::geom::Point;
use hypertk_input::Keysym;

use super::*;
use crate::dispatch::testing::{Counter, Harness};
use crate::model::{ListModel, ModelChange, VecModel};
use crate::reactive::Subscription;

/// Delegates of 50 px, counting creations, pools and reuses.
struct Rows {
    created: Rc<Cell<usize>>,
    log: Counter,
}

fn list(rows: usize) -> (Harness, ListView<u32>, VecModel<u32>, Rows) {
    let h = Harness::new(200.0, 400.0);
    let created = Rc::new(Cell::new(0));
    let log = Counter::default();
    let (c, l) = (created.clone(), log.clone());
    let view = ListView::new(move |delegate: &Delegate<u32>| {
        c.set(c.get() + 1);
        let item = Item::new();
        item.height.set(50.0);
        let (l1, l2) = (l.clone(), l.clone());
        let index = delegate.index.clone();
        delegate
            .pooled
            .connect(move |_| l1.push(format!("pooled {}", index.get())))
            .detach();
        let index = delegate.index.clone();
        delegate
            .reused
            .connect(move |_| l2.push(format!("reused {}", index.get())))
            .detach();
        item
    });
    view.width.set(200.0);
    view.height.set(120.0);
    h.root().add_child(&view);
    let model = VecModel::from_vec((0..rows as u32).collect());
    view.model.set(Some(model.model()));
    h.frame();
    (h, view, model, Rows { created, log })
}

fn realised(view: &ListView<u32>, rows: usize) -> Vec<usize> {
    (0..rows)
        .filter(|&i| view.item_at_index(i).is_some())
        .collect()
}

#[test]
fn the_rows_intersecting_the_viewport_are_realised() {
    let (_h, view, _model, rows) = list(100);
    assert_eq!(realised(&view, 100), [0, 1, 2]);
    assert_eq!(rows.created.get(), 3);
    assert_eq!(view.count.get(), 100);
    let ys: Vec<f32> = (0..3)
        .map(|i| view.item_at_index(i).expect("realised").y.get())
        .collect();
    assert_eq!(ys, [0.0, 50.0, 100.0]);
    assert_eq!(view.flickable.content_height.get(), 5000.0);
    // Rows fill the view's width.
    assert_eq!(view.item_at_index(0).expect("realised").width.get(), 200.0);
}

#[test]
fn the_cache_buffer_realises_more() {
    let (_h, view, _model, _rows) = list(100);
    view.cache_buffer.set(60.0);
    // [−60, 180): rows 0..=3.
    assert_eq!(realised(&view, 100), [0, 1, 2, 3]);
}

#[test]
fn scrolling_pools_and_reuses_delegates() {
    let (h, view, _model, rows) = list(100);
    rows.log.take();
    view.flickable.content_y.set(100.0);
    h.frame();
    // [100, 220): rows 2..=4.
    assert_eq!(realised(&view, 100), [2, 3, 4]);
    let mut log = rows.log.take();
    log.sort();
    assert_eq!(log, ["pooled 0", "pooled 1", "reused 3", "reused 4"]);
    assert_eq!(rows.created.get(), 3, "no new delegate");

    view.flickable.content_y.set(1000.0);
    assert_eq!(realised(&view, 100), [20, 21, 22]);
    assert_eq!(rows.created.get(), 3);
    // The delegate count stays bounded by the viewport.
    assert_eq!(view.core.delegate_count(), (3, 0));
    assert_eq!(view.flickable.content_item.child_count(), 3);
    // The reused delegate shows its new row's data.
    let item = view.item_at_index(21).expect("realised");
    assert_eq!(item.y.get(), 1050.0);
}

#[test]
fn the_pool_is_bounded() {
    let (_h, view, _model, rows) = list(100);
    view.pool_size.set(1);
    view.cache_buffer.set(200.0);
    // [−200, 320): rows 0..=6.
    assert_eq!(realised(&view, 100), (0..=6).collect::<Vec<_>>());
    view.cache_buffer.set(0.0);
    assert_eq!(view.core.delegate_count(), (3, 1));
    assert_eq!(view.flickable.content_item.child_count(), 4);
    let _ = rows;
}

#[test]
fn an_insertion_above_the_first_visible_row_keeps_it_in_place() {
    let (h, view, model, _rows) = list(100);
    view.flickable.content_y.set(125.0);
    h.frame();
    assert_eq!(realised(&view, 100), [2, 3, 4]);
    let anchor = view.item_at_index(2).expect("realised");
    let screen_y = anchor.y.get() - view.flickable.content_y.get();

    model.insert(0, 1000);
    assert_eq!(view.flickable.content_y.get(), 175.0);
    assert_eq!(
        view.item_at_index(3).as_ref(),
        Some(&anchor),
        "same delegate"
    );
    assert_eq!(anchor.y.get() - view.flickable.content_y.get(), screen_y);
    assert_eq!(view.flickable.content_height.get(), 5050.0);

    model.remove(0);
    assert_eq!(view.flickable.content_y.get(), 125.0);
    assert_eq!(view.item_at_index(2).as_ref(), Some(&anchor));
    assert_eq!(anchor.y.get(), 100.0);

    // Insertions below the visible rows move nothing visible.
    model.insert(50, 2000);
    assert_eq!(view.flickable.content_y.get(), 125.0);
    assert_eq!(anchor.y.get(), 100.0);
}

#[test]
fn removed_rows_release_their_delegates_and_rows_below_move_up() {
    let (_h, view, model, rows) = list(100);
    let second = view.item_at_index(2).expect("realised");
    rows.log.take();
    model.remove(1);
    // Row 1 is gone; the old row 2 is row 1 now at y 50; row 3 fills in.
    assert_eq!(view.item_at_index(1).as_ref(), Some(&second));
    assert_eq!(second.y.get(), 50.0);
    assert_eq!(realised(&view, 99), [0, 1, 2]);
    let log = rows.log.take();
    assert_eq!(log.len(), 2, "one pooled, one reused: {log:?}");
}

#[test]
fn moved_rows_move_their_delegates() {
    let (_h, view, model, _rows) = list(100);
    let first = view.item_at_index(0).expect("realised");
    let third = view.item_at_index(2).expect("realised");
    let second = view.item_at_index(1).expect("realised");
    // A move below the anchor (row 0): rows 1 and 2 swap places.
    model.move_rows(2, 1, 1);
    assert_eq!(view.flickable.content_y.get(), 0.0);
    assert_eq!(view.item_at_index(1).as_ref(), Some(&third));
    assert_eq!(view.item_at_index(2).as_ref(), Some(&second));
    assert_eq!(
        (first.y.get(), third.y.get(), second.y.get()),
        (0.0, 50.0, 100.0)
    );
    // A move above the first visible row (old row 0, the anchor): it stays
    // at the top of the viewport and the moved row lands above it, out of
    // view (RecyclerView keeps its anchor).
    model.move_rows(2, 0, 1);
    assert_eq!(view.flickable.content_y.get(), 50.0);
    assert_eq!(view.item_at_index(1).as_ref(), Some(&first));
    assert_eq!(first.y.get(), 50.0);
    assert!(view.item_at_index(0).is_none(), "above the viewport");
    assert_eq!(realised(&view, 100), [1, 2, 3]);
    assert_eq!(view.item_at_index(2).expect("realised").y.get(), 100.0);
}

#[test]
fn changed_rows_update_their_delegates_data() {
    let h = Harness::new(200.0, 400.0);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    let view = ListView::new(move |delegate: &Delegate<u32>| {
        let item = Item::new();
        item.height.set(50.0);
        let s = s.clone();
        delegate
            .data
            .on_change(move |v| s.borrow_mut().push(*v))
            .detach();
        item
    });
    view.height.set(120.0);
    h.root().add_child(&view);
    let model = VecModel::from_vec(vec![1u32, 2, 3]);
    view.model.set(Some(model.model()));
    model.set(1, 20);
    assert_eq!(*seen.borrow(), [20]);
}

#[test]
fn position_view_at_index_places_the_row_by_mode() {
    let (_h, view, _model, _rows) = list(100);
    let y = || view.flickable.content_y.get();
    view.position_view_at_index(10, PositionMode::Beginning);
    assert_eq!(y(), 500.0);
    assert!(view.item_at_index(10).is_some());
    view.position_view_at_index(10, PositionMode::Center);
    assert_eq!(y(), 500.0 + 25.0 - 60.0);
    view.position_view_at_index(10, PositionMode::End);
    assert_eq!(y(), 500.0 + 50.0 - 120.0);
    view.position_view_at_index(0, PositionMode::Beginning);
    view.position_view_at_index(10, PositionMode::Contain);
    assert_eq!(y(), 430.0, "scrolled just enough");
    view.position_view_at_index(9, PositionMode::Contain);
    assert_eq!(y(), 430.0, "already fully visible");
    view.position_view_at_index(5, PositionMode::Visible);
    assert_eq!(y(), 250.0);
    view.position_view_at_index(99, PositionMode::Beginning);
    assert_eq!(y(), 5000.0 - 120.0, "clamped to the end");
}

#[test]
fn index_at_finds_the_row_under_a_content_point() {
    let (_h, view, _model, _rows) = list(100);
    assert_eq!(view.index_at(Point::new(10.0, 0.0)), Some(0));
    assert_eq!(view.index_at(Point::new(10.0, 149.0)), Some(2));
    assert_eq!(view.index_at(Point::new(10.0, 4999.0)), Some(99));
    assert_eq!(view.index_at(Point::new(10.0, 5000.0)), None);
    assert_eq!(view.index_at(Point::new(-1.0, 10.0)), None);
}

/// The observers of a [`KeyedModel`]: (id, observer).
type Observers = Rc<RefCell<Vec<(u64, Rc<dyn Fn(&ModelChange)>)>>>;

/// A model whose rows keep their keys across a `Reset`.
#[derive(Clone)]
struct KeyedModel {
    rows: Rc<RefCell<Vec<(u64, u32)>>>,
    observers: Observers,
}

impl KeyedModel {
    fn reset(&self, rows: Vec<(u64, u32)>) {
        *self.rows.borrow_mut() = rows;
        let observers: Vec<_> = self
            .observers
            .borrow()
            .iter()
            .map(|(_, o)| o.clone())
            .collect();
        crate::reactive::batch(|| {
            for observer in observers {
                observer(&ModelChange::Reset);
            }
        });
    }
}

impl ListModel<u32> for KeyedModel {
    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn row(&self, index: usize) -> Option<u32> {
        self.rows.borrow().get(index).map(|r| r.1)
    }
    fn row_key(&self, index: usize) -> Option<u64> {
        self.rows.borrow().get(index).map(|r| r.0)
    }
    fn subscribe(&self, observer: Rc<dyn Fn(&ModelChange)>) -> Subscription {
        let id = self.observers.borrow().len() as u64 + 1;
        self.observers.borrow_mut().push((id, observer));
        let observers = Rc::downgrade(&self.observers);
        Subscription::new(move || {
            if let Some(observers) = observers.upgrade() {
                observers.borrow_mut().retain(|(i, _)| *i != id);
            }
        })
    }
}

#[test]
fn a_keyed_reset_keeps_the_delegates_of_surviving_keys() {
    let h = Harness::new(200.0, 400.0);
    let created = Rc::new(Cell::new(0));
    let c = created.clone();
    let view = ListView::new(move |_d: &Delegate<u32>| {
        c.set(c.get() + 1);
        let item = Item::new();
        item.height.set(50.0);
        item
    });
    view.height.set(120.0);
    h.root().add_child(&view);
    let keyed = KeyedModel {
        rows: Rc::new(RefCell::new(vec![(10, 1), (11, 2), (12, 3), (13, 4)])),
        observers: Rc::default(),
    };
    view.model.set(Some(Model::new(keyed.clone())));
    let row_b = view.item_at_index(1).expect("realised");
    let row_c = view.item_at_index(2).expect("realised");
    assert_eq!(created.get(), 3);

    keyed.reset(vec![(12, 30), (11, 2), (20, 5)]);
    assert_eq!(view.item_at_index(0).as_ref(), Some(&row_c), "key 12 kept");
    assert_eq!(view.item_at_index(1).as_ref(), Some(&row_b), "key 11 kept");
    assert_eq!(row_c.y.get(), 0.0);
    assert_eq!(row_b.y.get(), 50.0);
    assert!(view.item_at_index(2).is_some());
    assert_eq!(
        created.get(),
        3,
        "the new row reuses the pooled delegate of key 10"
    );
}

#[test]
fn a_new_model_starts_over_at_the_beginning() {
    let (_h, view, _model, _rows) = list(100);
    view.flickable.content_y.set(300.0);
    let other = VecModel::from_vec((0..10u32).collect());
    view.model.set(Some(other.model()));
    assert_eq!(view.flickable.content_y.get(), 0.0);
    assert_eq!(view.count.get(), 10);
    assert_eq!(realised(&view, 10), [0, 1, 2]);
    view.model.set(None);
    assert_eq!(view.count.get(), 0);
    assert_eq!(view.core.delegate_count().0, 0);
}

#[test]
fn spacing_separates_rows() {
    let (_h, view, _model, _rows) = list(100);
    view.spacing.set(10.0);
    // Rows at 0, 60, 120 (> 120: not visible).
    assert_eq!(realised(&view, 100), [0, 1]);
    assert_eq!(view.item_at_index(1).expect("realised").y.get(), 60.0);
    assert_eq!(
        view.flickable.content_height.get(),
        100.0 * 50.0 + 99.0 * 10.0
    );
}

#[test]
fn rows_of_different_sizes_estimate_the_rest_from_the_average() {
    let h = Harness::new(200.0, 400.0);
    let view = ListView::new(|delegate: &Delegate<u32>| {
        let item = Item::new();
        item.height.set(if delegate.index.get().is_multiple_of(2) {
            40.0
        } else {
            60.0
        });
        item
    });
    view.height.set(100.0);
    h.root().add_child(&view);
    let model = VecModel::from_vec((0..10u32).collect());
    view.model.set(Some(model.model()));
    // Rows 0 (0..40) and 1 (40..100) are realised: average 50.
    assert_eq!(realised_u32(&view, 10), [0, 1]);
    assert_eq!(view.flickable.content_height.get(), 100.0 + 8.0 * 50.0);
}

fn realised_u32(view: &ListView<u32>, rows: usize) -> Vec<usize> {
    (0..rows)
        .filter(|&i| view.item_at_index(i).is_some())
        .collect()
}

#[test]
fn arrow_keys_move_the_current_index_and_keep_it_visible() {
    let (mut h, view, _model, _rows) = list(100);
    view.force_active_focus();
    assert_eq!(view.current_index.get(), -1);
    h.press_key(Keysym::DOWN, 0);
    assert_eq!(view.current_index.get(), 0);
    h.press_key(Keysym::DOWN, 0);
    h.press_key(Keysym::DOWN, 0);
    h.press_key(Keysym::DOWN, 0);
    assert_eq!(view.current_index.get(), 3);
    // Row 3 (150..200) is contained: the viewport ends at 200.
    assert_eq!(view.flickable.content_y.get(), 80.0);
    h.press_key(Keysym::UP, 0);
    assert_eq!(view.current_index.get(), 2);
    assert_eq!(view.flickable.content_y.get(), 80.0);
    view.key_navigation_enabled.set(false);
    h.press_key(Keysym::UP, 0);
    assert_eq!(view.current_index.get(), 2);
}

fn grid(cells: u32) -> (Harness, GridView<u32>, VecModel<u32>, Rc<Cell<usize>>) {
    let h = Harness::new(400.0, 400.0);
    let created = Rc::new(Cell::new(0));
    let c = created.clone();
    let view = GridView::new(move |_d: &Delegate<u32>| {
        c.set(c.get() + 1);
        Item::new()
    });
    view.width.set(250.0);
    view.height.set(150.0);
    h.root().add_child(&view);
    let model = VecModel::from_vec((0..cells).collect());
    view.model.set(Some(model.model()));
    (h, view, model, created)
}

#[test]
fn a_grid_places_cells_in_rows_and_realises_the_visible_ones() {
    let (_h, view, _model, created) = grid(20);
    // 250 / 100 → 2 columns; rows 0 (0..100) and 1 (100..200) intersect
    // the 150 px viewport: cells 0..=3.
    let realised: Vec<usize> = (0..20)
        .filter(|&i| view.item_at_index(i).is_some())
        .collect();
    assert_eq!(realised, [0, 1, 2, 3]);
    assert_eq!(created.get(), 4);
    let cell = view.item_at_index(3).expect("realised");
    assert_eq!((cell.x.get(), cell.y.get()), (100.0, 100.0));
    assert_eq!(view.flickable.content_height.get(), 1000.0);
    assert_eq!(view.index_at(Point::new(150.0, 250.0)), Some(5));
    assert_eq!(
        view.index_at(Point::new(210.0, 10.0)),
        None,
        "no third column"
    );
    view.position_view_at_index(9, PositionMode::Beginning);
    assert_eq!(view.flickable.content_y.get(), 400.0);
}

#[test]
fn a_grid_flowing_top_to_bottom_scrolls_horizontally() {
    let (_h, view, _model, _created) = grid(20);
    view.flow.set(FlowOrder::TopToBottom);
    // 150 / 100 → 1 cell per column; columns of 100 px across 250 px.
    let cell = view.item_at_index(2).expect("realised");
    assert_eq!((cell.x.get(), cell.y.get()), (200.0, 0.0));
    assert!(view.item_at_index(3).is_none());
    assert_eq!(view.flickable.content_width.get(), 2000.0);
}

#[test]
fn grid_arrow_keys_move_in_two_dimensions() {
    let (mut h, view, _model, _created) = grid(20);
    view.force_active_focus();
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(view.current_index.get(), 0);
    h.press_key(Keysym::RIGHT, 0);
    assert_eq!(view.current_index.get(), 1);
    h.press_key(Keysym::DOWN, 0);
    assert_eq!(view.current_index.get(), 3);
    h.press_key(Keysym::LEFT, 0);
    assert_eq!(view.current_index.get(), 2);
    h.press_key(Keysym::UP, 0);
    assert_eq!(view.current_index.get(), 0);
}

#[test]
fn a_horizontal_list_stacks_delegates_left_to_right() {
    let h = Harness::new(400.0, 400.0);
    let view = ListView::new(|_d: &Delegate<u32>| {
        let item = Item::new();
        item.width.set(50.0);
        item
    });
    view.orientation.set(Orientation::Horizontal);
    view.width.set(120.0);
    view.height.set(80.0);
    h.root().add_child(&view);
    let model = VecModel::from_vec((0..10u32).collect());
    view.model.set(Some(model.model()));
    assert_eq!(realised_u32(&view, 10), [0, 1, 2]);
    let row = view.item_at_index(2).expect("realised");
    assert_eq!((row.x.get(), row.y.get()), (100.0, 0.0));
    assert_eq!(row.height.get(), 80.0, "rows fill the view's height");
    assert_eq!(view.flickable.content_width.get(), 500.0);
    view.flickable.content_x.set(200.0);
    assert_eq!(realised_u32(&view, 10), [4, 5, 6]);
}

/// Item documentation ("Ownership and destruction"): a destroyed view is
/// freed with its delegates (its flickable, which is its own pointer
/// handler, held the view's item while the handlers survived `destroy`).
#[test]
fn a_destroyed_list_view_is_freed() {
    let (h, view, model, _rows) = list(20);
    let weak_item = view.item.downgrade();
    let weak_data = Rc::downgrade(&view.0);
    let delegate = view
        .item_at_index(0)
        .expect("row 0 is realised")
        .downgrade();
    view.item.destroy();
    drop(view);
    drop(model);
    h.frame();
    assert!(weak_item.upgrade().is_none(), "the view's item leaked");
    assert!(weak_data.upgrade().is_none(), "the view's data leaked");
    assert!(delegate.upgrade().is_none(), "a delegate leaked");
}
