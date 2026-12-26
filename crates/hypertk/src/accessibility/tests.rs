//! HyperTK, no upstream counterpart: tests of `crate::accessibility` (the
//! exported tree as `build_tree` builds it, and the action routing of
//! `crate::semantics`).

use hypertk_a11y::{Action, ActionRequest, Actions, NodeId, Role, States};
use hypertk_core::geom::{Point, Rect};
use hypertk_input::{Button, DeviceClass};

use super::*;
use crate::dispatch::testing::{Harness, child};
use crate::elements::Text;
use crate::flickable::Flickable;
use crate::handlers::TapHandler;

fn id(item: &Item) -> NodeId {
    NodeId(item.id().0)
}

#[test]
fn the_exported_tree_folds_unnamed_unknown_items() {
    let h = Harness::new(300.0, 200.0);
    let root = h.root();
    // root → wrapper (plain) → button (named) → icon (plain) → label (Text)
    let wrapper = child(&root, 10.0, 10.0, 200.0, 100.0);
    let button = child(&wrapper, 5.0, 5.0, 100.0, 40.0);
    button.accessible().role.set(Role::Button);
    button.accessible().name.set("OK".into());
    let icon = child(&button, 0.0, 0.0, 20.0, 20.0);
    let label = Text::new();
    label.text.set("Hello".into());
    wrapper.add_child(&label);
    let hidden = child(&wrapper, 0.0, 0.0, 10.0, 10.0);
    hidden.accessible().name.set("hidden".into());
    hidden.visible.set(false);
    let ignored = child(&wrapper, 0.0, 0.0, 10.0, 10.0);
    ignored.accessible().name.set("ignored".into());
    ignored.accessible().ignored.set(true);
    h.frame();

    let update = build_tree(&h.window, true, &State::default());
    assert_eq!(update.root, Some(id(&root)));
    let nodes: std::collections::HashMap<_, _> = update.nodes.iter().cloned().collect();
    assert_eq!(nodes.len(), 3, "window, button, label");
    let window_node = &nodes[&id(&root)];
    assert_eq!(window_node.role, Role::Window);
    assert_eq!(window_node.name, h.window.title());
    assert_eq!(window_node.bounds, Rect::new(0.0, 0.0, 300.0, 200.0));
    // The wrapper is folded away: its exported descendants are the
    // window's children, in paint order.
    assert_eq!(window_node.children, [id(&button), id(&label)]);
    let button_node = &nodes[&id(&button)];
    assert_eq!(button_node.role, Role::Button);
    assert_eq!(button_node.name, "OK");
    assert!(button_node.children.is_empty(), "the plain icon is folded");
    assert_eq!(button_node.bounds, Rect::new(15.0, 15.0, 100.0, 40.0));
    let label_node = &nodes[&id(&label)];
    assert_eq!(label_node.role, Role::Label);
    assert_eq!(label_node.name, "Hello");
    assert!(!nodes.contains_key(&id(&icon)));
    assert!(!nodes.contains_key(&id(&hidden)));
    assert!(!nodes.contains_key(&id(&ignored)));
    // Nothing focused: the window.
    assert_eq!(update.focus, id(&root));
}

#[test]
fn the_focus_node_is_the_nearest_exported_item_of_the_active_focus() {
    let h = Harness::new(300.0, 200.0);
    let root = h.root();
    let field = child(&root, 0.0, 0.0, 100.0, 20.0);
    field.accessible().role.set(Role::TextInput);
    field.active_focus_on_tab().set(true);
    let inner = child(&field, 0.0, 0.0, 10.0, 10.0);
    inner.force_active_focus();
    let update = build_tree(&h.window, true, &State::default());
    assert_eq!(update.focus, id(&field));
    let nodes: std::collections::HashMap<_, _> = update.nodes.into_iter().collect();
    let field_node = &nodes[&id(&field)];
    assert!(field_node.states.contains(States::FOCUSABLE));
    assert!(field_node.actions.contains(Actions::FOCUS));
}

#[test]
fn states_actions_and_incremental_updates() {
    let h = Harness::new(300.0, 200.0);
    let root = h.root();
    let panel = child(&root, 0.0, 0.0, 300.0, 200.0);
    panel.enabled.set(false);
    let button = child(&panel, 0.0, 0.0, 50.0, 50.0);
    button.accessible().role.set(Role::Button);
    TapHandler::new(&button);
    let other = child(&root, 100.0, 100.0, 50.0, 50.0);
    other.accessible().name.set("other".into());

    let full = build_tree(&h.window, true, &State::default());
    let nodes: std::collections::HashMap<_, _> = full.nodes.iter().cloned().collect();
    assert!(nodes[&id(&button)].states.contains(States::DISABLED));
    assert!(nodes[&id(&button)].actions.contains(Actions::CLICK));
    assert!(!nodes[&id(&other)].actions.contains(Actions::CLICK));

    // Only what changed is sent next.
    let since = State {
        nodes: full.nodes.iter().cloned().collect(),
        focus: Some(full.focus),
    };
    other.accessible().name.set("renamed".into());
    let update = build_tree(&h.window, false, &since);
    let changed: Vec<NodeId> = update.nodes.iter().map(|(i, _)| *i).collect();
    assert_eq!(changed, [id(&other)]);
    assert_eq!(update.nodes[0].1.name, "renamed");
    let nothing = build_tree(
        &h.window,
        false,
        &State {
            nodes: build_tree(&h.window, true, &State::default())
                .nodes
                .into_iter()
                .collect(),
            focus: None,
        },
    );
    assert!(nothing.nodes.is_empty());
}

#[test]
fn click_emits_activated_or_taps_the_first_tap_handler_at_the_centre() {
    let h = Harness::new(300.0, 200.0);
    let root = h.root();
    let button = child(&root, 10.0, 10.0, 80.0, 40.0);
    let tap = TapHandler::new(&button);
    let taps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let t = taps.clone();
    tap.tapped
        .connect(move |e| t.borrow_mut().push(*e))
        .detach();
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&button),
            action: Action::Click,
        },
    );
    {
        let taps = taps.borrow();
        assert_eq!(taps.len(), 1);
        assert_eq!(taps[0].position, Point::new(40.0, 20.0));
        assert_eq!(taps[0].button, Button::Primary);
        assert_eq!(taps[0].device, DeviceClass::Mouse);
        assert_eq!(taps[0].count, 1);
    }
    // With an `activated` handler, that wins.
    let activated = std::rc::Rc::new(std::cell::Cell::new(0));
    let a = activated.clone();
    button
        .accessible()
        .activated
        .connect(move |_| a.set(a.get() + 1))
        .detach();
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&button),
            action: Action::Click,
        },
    );
    assert_eq!(activated.get(), 1);
    assert_eq!(taps.borrow().len(), 1);
}

#[test]
fn focus_and_other_actions() {
    let h = Harness::new(300.0, 200.0);
    let root = h.root();
    let slider = child(&root, 0.0, 0.0, 80.0, 40.0);
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&slider),
            action: Action::Focus,
        },
    );
    assert!(slider.active_focus().get());
    let actions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let a = actions.clone();
    slider
        .accessible()
        .action
        .connect(move |action| a.borrow_mut().push(action.clone()))
        .detach();
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&slider),
            action: Action::Increment,
        },
    );
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&slider),
            action: Action::SetNumericValue(0.5),
        },
    );
    assert_eq!(
        *actions.borrow(),
        [Action::Increment, Action::SetNumericValue(0.5)]
    );
}

#[test]
fn scroll_down_scrolls_the_flickable_by_its_viewport_minus_ten_percent() {
    let mut h = Harness::new(300.0, 400.0);
    let flickable = Flickable::new();
    flickable.width.set(300.0);
    flickable.height.set(200.0);
    flickable.content_height.set(2000.0);
    h.root().add_child(&flickable);
    let row = child(&flickable.content_item, 0.0, 0.0, 300.0, 50.0);
    row.accessible().name.set("row".into());
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&row),
            action: Action::ScrollDown,
        },
    );
    h.frames(400);
    assert_eq!(flickable.content_y.get(), 180.0);
    // The flickable itself exports as a scroll view with the actions.
    let update = build_tree(&h.window, true, &State::default());
    let nodes: std::collections::HashMap<_, _> = update.nodes.into_iter().collect();
    let node = &nodes[&id(&flickable.item)];
    assert_eq!(node.role, Role::ScrollView);
    assert!(node.actions.contains(Actions::SCROLL_DOWN));
    assert!(node.actions.contains(Actions::SCROLL_UP));
    assert!(!node.actions.contains(Actions::SCROLL_LEFT));
}

#[test]
fn scroll_into_view_scrolls_every_flickable_ancestor() {
    let h = Harness::new(300.0, 400.0);
    let flickable = Flickable::new();
    flickable.width.set(300.0);
    flickable.height.set(200.0);
    flickable.content_height.set(2000.0);
    h.root().add_child(&flickable);
    let row = child(&flickable.content_item, 0.0, 1000.0, 300.0, 50.0);
    perform_action(
        &h.window,
        &ActionRequest {
            target: id(&row),
            action: Action::ScrollIntoView,
        },
    );
    assert_eq!(flickable.content_y.get(), 1050.0 - 200.0);
}

#[test]
fn view_delegates_export_as_list_items_with_their_position() {
    let h = Harness::new(300.0, 400.0);
    let view = crate::views::ListView::new(|d: &crate::repeater::Delegate<u32>| {
        let item = Item::new();
        item.height.set(50.0);
        item.accessible().name.set(format!("row {}", d.data.get()));
        item
    });
    view.height.set(120.0);
    h.root().add_child(&view);
    let model = crate::model::VecModel::from_vec(vec![7u32, 8, 9, 10]);
    view.model.set(Some(model.model()));
    let update = build_tree(&h.window, true, &State::default());
    let nodes: std::collections::HashMap<_, _> = update.nodes.into_iter().collect();
    let list = &nodes[&id(&view.item)];
    assert_eq!(list.role, Role::List);
    let first = view.item_at_index(1).expect("realised");
    let node = &nodes[&id(&first)];
    assert_eq!(node.role, Role::ListItem);
    assert_eq!(node.name, "row 8");
    assert_eq!(node.position_in_set, Some((2, 4)));
}
