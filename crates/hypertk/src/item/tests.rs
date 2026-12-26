// HyperTK, no upstream counterpart: tests of items, anchors and transforms
// against QML's documented rules (Qt documentation "Positioning with
// Anchors", "Item"); expected points are computed by hand from the
// transform composition in the module documentation.

use std::cell::Cell;
use std::rc::Rc;

use super::*;

fn sized(width: f32, height: f32) -> Item {
    let item = Item::new();
    item.width.set(width);
    item.height.set(height);
    item
}

fn close(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3
}

#[test]
fn ids_are_unique_and_never_zero() {
    let a = Item::new();
    let b = Item::new();
    assert_ne!(a.id(), b.id());
    assert_ne!(a.id(), ItemId(0));
    assert_ne!(b.id(), ItemId(0));
}

#[test]
fn width_follows_implicit_width_until_assigned() {
    let item = Item::new();
    item.implicit_width.set(30.0);
    assert_eq!(item.width.get(), 30.0);
    assert!(item.width.has_default_binding());
    item.width.set(10.0);
    item.implicit_width.set(40.0);
    assert_eq!(item.width.get(), 10.0);
    assert!(!item.width.has_default_binding());
    item.implicit_height.set(7.0);
    assert_eq!(item.height.get(), 7.0);
}

#[test]
fn anchors_fill_with_margins() {
    let parent = sized(200.0, 100.0);
    let child = Item::new();
    parent.add_child(&child);
    child.anchors().fill(Some(&parent));
    assert_eq!(child.geometry(), Rect::new(0.0, 0.0, 200.0, 100.0));
    child.anchors().margins.set(10.0);
    assert_eq!(child.geometry(), Rect::new(10.0, 10.0, 180.0, 80.0));
    // Assigning one side's margin breaks only its binding to `margins`.
    child.anchors().left_margin.set(20.0);
    child.anchors().margins.set(5.0);
    assert_eq!(child.geometry(), Rect::new(20.0, 5.0, 175.0, 90.0));
    parent.width.set(300.0);
    assert_eq!(child.width.get(), 275.0);
    // Clearing removes the bindings; the props keep their values.
    child.anchors().fill(None);
    parent.width.set(100.0);
    assert_eq!(child.geometry(), Rect::new(20.0, 5.0, 275.0, 90.0));
    assert!(!child.x.is_bound());
}

#[test]
fn anchors_center_in() {
    let parent = sized(200.0, 100.0);
    let child = sized(50.0, 20.0);
    parent.add_child(&child);
    child.anchors().center_in(Some(&parent));
    assert_eq!((child.x.get(), child.y.get()), (75.0, 40.0));
    child.anchors().horizontal_center_offset.set(10.0);
    assert_eq!(child.x.get(), 85.0);
    child.width.set(60.0);
    assert_eq!(child.x.get(), 80.0);
}

#[test]
fn centring_follows_qts_align_when_centered() {
    // Observed with Qt 6 (QML `anchors.centerIn: parent`, alignWhenCentered true): (parent size, child size, child
    // position) — an odd whole part centres at (size + 1) / 2, then the position is rounded.
    let observed = [
        (48.0, 31.0, 8.0),
        (48.0, 30.0, 9.0),
        (44.0, 28.0, 8.0),
        (56.0, 35.0, 10.0),
        (56.0, 35.5, 10.0),
        (57.0, 35.0, 11.0),
        (57.0, 34.0, 12.0),
        (48.5, 31.0, 8.0),
        (49.0, 31.0, 9.0),
        (10.4, 3.2, 3.0),
        (11.0, 3.6, 4.0),
    ];
    for (outer, inner, expected) in observed {
        let parent = sized(outer, outer);
        let child = sized(inner, inner);
        parent.add_child(&child);
        child.anchors().center_in(Some(&parent));
        assert_eq!(
            (child.x.get(), child.y.get()),
            (expected, expected),
            "{inner} in {outer}"
        );
        // The vertical centre alone gives the same.
        let alone = sized(inner, inner);
        parent.add_child(&alone);
        alone
            .anchors()
            .vertical_center(Some(parent.vertical_center()));
        assert_eq!(
            alone.y.get(),
            expected,
            "{inner} in {outer}, vertical centre"
        );
    }
}

#[test]
fn left_and_right_anchors_set_the_width_and_siblings_anchor() {
    let parent = sized(200.0, 100.0);
    let sibling = sized(30.0, 10.0);
    sibling.x.set(10.0);
    let child = Item::new();
    parent.add_child(&sibling);
    parent.add_child(&child);
    let anchors = child.anchors();
    anchors.left(Some(sibling.right()));
    assert_eq!(child.x.get(), 40.0, "a sibling's line is its edge");
    anchors.right(Some(parent.right()));
    anchors.right_margin.set(5.0);
    assert_eq!(child.width.get(), 200.0 - 5.0 - 40.0);
    sibling.x.set(20.0);
    assert_eq!(child.x.get(), 50.0);
    assert_eq!(child.width.get(), 145.0);
    // Right alone: x = line − width − margin.
    anchors.left(None);
    child.width.set(40.0);
    assert_eq!(child.x.get(), 200.0 - 40.0 - 5.0);
}

#[test]
fn an_invalid_anchor_target_is_ignored() {
    let parent = sized(100.0, 100.0);
    let child = Item::new();
    parent.add_child(&child);
    child.x.set(3.0);
    let stranger = sized(50.0, 50.0);
    child.anchors().left(Some(stranger.right()));
    assert_eq!(child.x.get(), 3.0);
    assert!(!child.x.is_bound());
    // A horizontal anchor cannot take a vertical line.
    child.anchors().left(Some(parent.top()));
    assert!(!child.x.is_bound());
}

#[test]
fn paint_order_is_a_stable_sort_by_z() {
    let parent = Item::new();
    let a = Item::new();
    let b = Item::new();
    let c = Item::new();
    let d = Item::new();
    for item in [&a, &b, &c, &d] {
        parent.add_child(item);
    }
    b.z.set(1.0);
    d.z.set(-1.0);
    assert_eq!(parent.paint_order(), vec![d, a, c, b]);
}

#[test]
fn effective_visibility_and_enabled_need_every_ancestor() {
    let top = Item::new();
    let middle = Item::new();
    let leaf = Item::new();
    top.add_child(&middle);
    middle.add_child(&leaf);
    assert!(leaf.effective_visible());
    assert!(leaf.effective_enabled());
    top.visible.set(false);
    assert!(!leaf.effective_visible());
    assert!(leaf.visible.get());
    top.visible.set(true);
    middle.enabled.set(false);
    assert!(!leaf.effective_enabled());
    assert!(top.effective_enabled());
    // Tracked: a binding follows an ancestor's change.
    let shown = {
        let leaf = leaf.clone();
        crate::reactive::Memo::new(move || leaf.effective_visible())
    };
    assert!(shown.get());
    middle.visible.set(false);
    assert!(!shown.get());
}

#[test]
fn map_to_item_through_scale_and_rotation() {
    let root = sized(400.0, 400.0);
    let parent = sized(100.0, 50.0);
    parent.x.set(10.0);
    parent.y.set(20.0);
    parent.scale.set(2.0);
    parent.rotation.set(90.0);
    let child = sized(10.0, 10.0);
    child.x.set(5.0);
    child.y.set(5.0);
    root.add_child(&parent);
    parent.add_child(&child);
    // (0, 0) in the child is (5, 5) in the parent; about the centre
    // o = (50, 25): (5, 5) − o = (−45, −20); scale 2: (−90, −40); rotate
    // 90° clockwise (x' = −y, y' = x): (40, −90); + o: (90, −65); + the
    // parent's position: (100, −45).
    let mapped = child.map_to_item(Point::new(0.0, 0.0), None);
    assert!(close(mapped, Point::new(100.0, -45.0)), "{mapped:?}");
    let in_root = child.map_to_item(Point::new(0.0, 0.0), Some(&root));
    assert!(close(in_root, Point::new(100.0, -45.0)));
    let back = child.map_from_item(Point::new(100.0, -45.0), None);
    assert!(close(back, Point::new(0.0, 0.0)), "{back:?}");
    // (1, 0) in the child: (6, 5) in the parent → (−44, −20) → (−88, −40)
    // → (40, −88) → (90, −63) → (100, −43).
    let mapped = child.map_to_item(Point::new(1.0, 0.0), None);
    assert!(close(mapped, Point::new(100.0, -43.0)), "{mapped:?}");
    // The parent's rectangle in the window: corners (0,0) → (110, −55),
    // (100,0) → (110, 145), (0,50) → (10, −55), (100,50) → (10, 145):
    // x 10..110, y −55..145.
    let bounds = parent.window_bounds();
    assert!((bounds.x - 10.0).abs() < 1e-3 && (bounds.y + 55.0).abs() < 1e-3);
    assert!((bounds.width - 100.0).abs() < 1e-3 && (bounds.height - 200.0).abs() < 1e-3);
}

#[test]
fn child_at_finds_the_topmost_visible_child() {
    let parent = sized(100.0, 100.0);
    let first = sized(50.0, 50.0);
    let second = sized(50.0, 50.0);
    second.x.set(25.0);
    parent.add_child(&first);
    parent.add_child(&second);
    assert_eq!(
        parent.child_at(Point::new(30.0, 10.0)),
        Some(second.clone())
    );
    assert_eq!(parent.child_at(Point::new(10.0, 10.0)), Some(first.clone()));
    first.z.set(1.0);
    assert_eq!(parent.child_at(Point::new(30.0, 10.0)), Some(first.clone()));
    first.visible.set(false);
    assert_eq!(
        parent.child_at(Point::new(30.0, 10.0)),
        Some(second.clone())
    );
    assert_eq!(parent.child_at(Point::new(90.0, 90.0)), None);
}

#[test]
fn reparenting_and_insertion_order() {
    let a = Item::new();
    let b = Item::new();
    let one = Item::new();
    let two = Item::new();
    a.add_child(&one);
    a.insert_child(0, &two);
    assert_eq!(a.children(), vec![two.clone(), one.clone()]);
    b.add_child(&one);
    assert_eq!(a.children(), vec![two.clone()]);
    assert_eq!(one.parent(), Some(b.clone()));
    a.remove_child(&two);
    assert!(two.parent().is_none());
    assert_eq!(a.child_count(), 0);
    // An item cannot become its own descendant.
    one.add_child(&b);
    assert!(b.parent().is_none());
}

#[test]
fn destroy_clears_bindings_scope_and_children() {
    let source = Prop::new(1.0f32);
    let parent = Item::new();
    let item = Item::new();
    let child = Item::new();
    parent.add_child(&item);
    item.add_child(&child);
    let s = source.clone();
    item.x.bind(move || s.get() * 10.0);
    assert_eq!(item.x.get(), 10.0);
    let dropped = Rc::new(Cell::new(false));
    {
        let dropped = dropped.clone();
        item.scope().on_drop(move || dropped.set(true));
    }
    let handled = Rc::new(Cell::new(0));
    item.y
        .on_change({
            let handled = handled.clone();
            move |_| handled.set(handled.get() + 1)
        })
        .detach();
    item.destroy();
    assert!(item.is_destroyed());
    assert!(child.is_destroyed());
    assert!(dropped.get());
    assert!(item.parent().is_none());
    assert_eq!(parent.child_count(), 0);
    assert_eq!(item.child_count(), 0);
    source.set(2.0);
    assert_eq!(
        item.x.get(),
        10.0,
        "the binding is gone; the last value stays"
    );
    assert!(!item.x.is_bound());
    item.y.set(4.0);
    assert_eq!(handled.get(), 0, "handlers are gone");
    // A destroyed item never shows again.
    parent.add_child(&item);
    assert_eq!(parent.child_count(), 0);
    item.destroy();
}

#[test]
fn window_is_tracked_through_the_parent_chain() {
    let root = Item::new();
    let child = Item::new();
    let seen = {
        let child = child.clone();
        crate::reactive::Memo::new(move || child.window().is_some() || child.parent().is_some())
    };
    assert!(!seen.get());
    root.add_child(&child);
    assert!(seen.get(), "the parent change re-evaluates the binding");
}

#[test]
fn local_transform_composition() {
    let item = sized(20.0, 10.0);
    item.x.set(3.0);
    item.y.set(4.0);
    assert_eq!(item.local_transform(), Transform::translate(3.0, 4.0));
    item.transform_origin.set(TransformOrigin::TopLeft);
    item.scale.set(2.0);
    let p = item.local_transform().map_point(Point::new(1.0, 1.0));
    assert!(close(p, Point::new(5.0, 6.0)));
    // The extra transform comes first (item coordinates).
    item.transform.set(Transform::translate(1.0, 0.0));
    let p = item.local_transform().map_point(Point::new(1.0, 1.0));
    assert!(close(p, Point::new(7.0, 6.0)));
}

#[test]
fn containment_function_wins() {
    let item = sized(10.0, 10.0);
    assert!(item.contains(Point::new(5.0, 5.0)));
    assert!(!item.contains(Point::new(10.0, 5.0)));
    item.set_containment(Some(Rc::new(|p: Point| p.x < 2.0)));
    assert!(!item.contains(Point::new(5.0, 5.0)));
    assert!(item.contains(Point::new(1.0, 50.0)));
    item.set_debug_name("probe");
    assert_eq!(item.debug_name(), "probe");
}
