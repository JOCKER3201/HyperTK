//! HyperTK, no upstream counterpart: the DBusMenu client against fake menus
//! on a private dbus-daemon.
//!
//! Expected behaviour comes from the dbusmenu interface description
//! (`GetLayout`, `AboutToShow`, `Event`, `LayoutUpdated`,
//! `ItemsPropertiesUpdated`, `ItemActivationRequested`, the item properties
//! and their defaults, the root's properties) and from the module's
//! documentation. The fakes are zbus services with their own threads.

mod notify_support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{Array, Dict, OwnedValue, Signature, StructureBuilder, Value};
use hypertk_svc_system::{
    ChildrenDisplay, DbusMenu, MenuChange, MenuEvent, MenuItem, MenuItemKind, MenuStatus,
    ToggleState, ToggleType,
};
use notify_support::{PNG_RED_GREEN, fake_connection, ready, record, run, until};

const PATH: &str = "/MenuBar";

/// What `GetLayout` returns: the revision and the root with its children.
type Layout = (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>));

/// A property value of a fake item.
#[derive(Clone)]
enum Prop {
    Text(String),
    Flag(bool),
    Int(i32),
    Bytes(Vec<u8>),
    Shortcut(Vec<Vec<String>>),
}

impl Prop {
    fn text(text: &str) -> Prop {
        Prop::Text(text.to_owned())
    }

    fn value(&self) -> Value<'static> {
        match self {
            Prop::Text(text) => Value::from(text.clone()),
            Prop::Flag(flag) => Value::from(*flag),
            Prop::Int(number) => Value::from(*number),
            Prop::Bytes(bytes) => Value::from(bytes.clone()),
            Prop::Shortcut(rows) => Value::from(rows.clone()),
        }
    }
}

/// A fake item with its children.
#[derive(Clone)]
struct Node {
    id: i32,
    props: Vec<(&'static str, Prop)>,
    children: Vec<Node>,
}

fn node(id: i32, props: Vec<(&'static str, Prop)>, children: Vec<Node>) -> Node {
    Node {
        id,
        props,
        children,
    }
}

fn labelled(id: i32, label: &str) -> Node {
    node(id, vec![("label", Prop::text(label))], Vec::new())
}

impl Node {
    fn find(&self, id: i32) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }

    fn find_mut(&mut self, id: i32) -> Option<&mut Node> {
        if self.id == id {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_mut(id))
    }

    fn properties(&self) -> HashMap<String, OwnedValue> {
        self.props
            .iter()
            .map(|(name, prop)| {
                (
                    (*name).to_owned(),
                    OwnedValue::try_from(prop.value()).unwrap(),
                )
            })
            .collect()
    }

    /// The `(ia{sv}av)` of a child, as a value of an `av`.
    fn child_value(&self) -> OwnedValue {
        let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (name, prop) in &self.props {
            dict.add(*name, Value::Value(Box::new(prop.value())))
                .unwrap();
        }
        let mut array = Array::new(&Signature::Variant);
        for child in &self.children {
            array
                .append(Value::Value(Box::new(Value::from(child.child_value()))))
                .unwrap();
        }
        OwnedValue::try_from(Value::Structure(
            StructureBuilder::new()
                .add_field(self.id)
                .append_field(Value::Dict(dict))
                .append_field(Value::Array(array))
                .build()
                .unwrap(),
        ))
        .unwrap()
    }
}

/// What a fake menu serves and records.
struct State {
    root: Node,
    revision: u32,
    about_to_show_answer: bool,
    /// How long `GetLayout` takes (a burst of signals arrives meanwhile).
    layout_delay: Duration,
    layout_calls: Vec<i32>,
    about_to_show_calls: Vec<i32>,
    events: Vec<(i32, String, OwnedValue, u32)>,
    status: String,
    text_direction: String,
    icon_theme_path: Vec<String>,
}

type Shared = Arc<Mutex<State>>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap()
}

struct FakeMenu {
    state: Shared,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl FakeMenu {
    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<Layout> {
        let (delay, found, revision) = {
            let mut state = lock(&self.state);
            state.layout_calls.push(parent_id);
            (
                state.layout_delay,
                state.root.find(parent_id).cloned(),
                state.revision,
            )
        };
        std::thread::sleep(delay);
        let found = found.ok_or_else(|| zbus::fdo::Error::InvalidArgs("no such item".into()))?;
        Ok((
            revision,
            (
                found.id,
                found.properties(),
                found.children.iter().map(Node::child_value).collect(),
            ),
        ))
    }

    fn about_to_show(&self, id: i32) -> bool {
        let mut state = lock(&self.state);
        state.about_to_show_calls.push(id);
        state.about_to_show_answer
    }

    fn event(&self, id: i32, event_id: String, data: OwnedValue, timestamp: u32) {
        lock(&self.state)
            .events
            .push((id, event_id, data, timestamp));
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> String {
        lock(&self.state).text_direction.clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        lock(&self.state).status.clone()
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        lock(&self.state).icon_theme_path.clone()
    }
}

/// An application that offers `GetLayout` and nothing else.
struct BareMenu;

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl BareMenu {
    fn get_layout(
        &self,
        _parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> Layout {
        (
            1,
            (0, HashMap::new(), vec![labelled(1, "Only").child_value()]),
        )
    }
}

fn first_layout() -> Node {
    node(
        0,
        vec![("children-display", Prop::text("submenu"))],
        vec![
            labelled(1, "_Open"),
            node(2, vec![("type", Prop::text("separator"))], Vec::new()),
            node(
                3,
                vec![
                    ("label", Prop::text("Autostart")),
                    ("toggle-type", Prop::text("checkmark")),
                    ("toggle-state", Prop::Int(1)),
                ],
                Vec::new(),
            ),
            node(
                4,
                vec![
                    ("label", Prop::text("More")),
                    ("children-display", Prop::text("submenu")),
                ],
                vec![
                    node(
                        5,
                        vec![
                            ("label", Prop::text("Sub A")),
                            ("enabled", Prop::Flag(false)),
                        ],
                        Vec::new(),
                    ),
                    node(
                        6,
                        vec![
                            ("label", Prop::text("Sub B")),
                            ("icon-name", Prop::text("folder")),
                        ],
                        Vec::new(),
                    ),
                ],
            ),
            labelled(7, "Plain"),
            node(
                8,
                vec![
                    ("label", Prop::text("Everything")),
                    ("visible", Prop::Flag(false)),
                    ("icon-data", Prop::Bytes(PNG_RED_GREEN.to_vec())),
                    (
                        "shortcut",
                        Prop::Shortcut(vec![vec!["Control".into(), "S".into()]]),
                    ),
                    ("toggle-type", Prop::text("radio")),
                    ("toggle-state", Prop::Int(0)),
                    ("disposition", Prop::text("alert")),
                    ("accessible-desc", Prop::text("Does everything")),
                ],
                Vec::new(),
            ),
            node(
                9,
                vec![
                    ("label", Prop::text("Broken icon")),
                    ("icon-data", Prop::Bytes(b"not an image".to_vec())),
                    ("toggle-state", Prop::Int(-1)),
                ],
                Vec::new(),
            ),
        ],
    )
}

fn new_state() -> Shared {
    Arc::new(Mutex::new(State {
        root: first_layout(),
        revision: 1,
        about_to_show_answer: false,
        layout_delay: Duration::ZERO,
        layout_calls: Vec::new(),
        about_to_show_calls: Vec::new(),
        events: Vec::new(),
        status: "normal".to_owned(),
        text_direction: "ltr".to_owned(),
        icon_theme_path: vec!["/usr/share/test-icons".to_owned()],
    }))
}

/// Serves a fake menu on its own connection of `daemon`.
fn serve(daemon: &PrivateBus, state: &Shared) -> zbus::blocking::Connection {
    let connection = fake_connection(daemon);
    connection
        .object_server()
        .at(
            PATH,
            FakeMenu {
                state: state.clone(),
            },
        )
        .unwrap();
    ready(&connection);
    connection
}

fn unique(connection: &zbus::blocking::Connection) -> String {
    connection.unique_name().unwrap().to_string()
}

fn labels(menu: &DbusMenu, id: i32) -> Vec<String> {
    menu.children(id)
        .into_iter()
        .map(|item| item.label)
        .collect()
}

#[test]
fn the_layout_loads_with_the_defaults_of_the_specification() {
    let Some(daemon) = PrivateBus::start("dmload") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        assert!(!menu.is_loaded());
        let (changes, callback) = record::<MenuChange>();
        let _subscription = menu.subscribe(callback);
        until(|| menu.is_loaded()).await;
        assert_eq!(menu.revision(), 1);
        assert_eq!(*changes.borrow(), [MenuChange::Layout(0)]);
        // `GetLayout(0, -1, [])` asks for the whole tree once.
        assert_eq!(lock(&state).layout_calls, [0]);

        let root = menu.root().unwrap();
        assert_eq!(root.id, 0);
        assert_eq!(root.children, [1, 2, 3, 4, 7, 8, 9]);
        assert_eq!(root.children_display, ChildrenDisplay::Submenu);
        assert!(root.has_submenu());

        // A label keeps its mnemonic as given.
        let open = menu.item(1).unwrap();
        assert_eq!(open.label, "_Open");
        assert_eq!(open.kind, MenuItemKind::Standard);
        assert!(!open.has_submenu());
        assert_eq!(menu.item(2).unwrap().kind, MenuItemKind::Separator);

        let autostart = menu.item(3).unwrap();
        assert_eq!(autostart.toggle_type, ToggleType::Checkmark);
        assert_eq!(autostart.toggle_state, ToggleState::On);

        let more = menu.item(4).unwrap();
        assert_eq!(more.children_display, ChildrenDisplay::Submenu);
        assert!(more.has_submenu());
        assert_eq!(more.children, [5, 6]);
        assert_eq!(labels(&menu, 4), ["Sub A", "Sub B"]);
        assert!(!menu.item(5).unwrap().enabled);
        assert_eq!(menu.item(6).unwrap().icon_name, "folder");

        // Only a label: everything else is at the specification's default.
        assert_eq!(
            menu.item(7).unwrap(),
            MenuItem {
                id: 7,
                label: "Plain".to_owned(),
                ..MenuItem::default()
            }
        );
        let default = MenuItem::default();
        assert!(default.enabled && default.visible);
        assert_eq!(default.toggle_state, ToggleState::Indeterminate);
        assert_eq!(default.disposition, "normal");

        // Every property set.
        let everything = menu.item(8).unwrap();
        assert!(!everything.visible && everything.enabled);
        assert_eq!(everything.shortcut, [["Control", "S"]]);
        assert_eq!(everything.toggle_type, ToggleType::Radio);
        assert_eq!(everything.toggle_state, ToggleState::Off);
        assert_eq!(everything.disposition, "alert");
        assert_eq!(everything.accessible_description, "Does everything");
        // `icon-data` is a PNG: decoded (red and green, premultiplied by
        // an alpha of 255 changes nothing).
        let icon = everything.icon.expect("icon-data decodes");
        assert_eq!((icon.width, icon.height), (2, 1));
        assert_eq!(icon.data, [255, 0, 0, 255, 0, 255, 0, 255]);
        // Garbage in `icon-data`: no icon; -1 is indeterminate.
        let broken = menu.item(9).unwrap();
        assert!(broken.icon.is_none());
        assert_eq!(broken.toggle_state, ToggleState::Indeterminate);

        assert!(menu.item(99).is_none());
        assert!(menu.children(99).is_empty());
        assert_eq!(menu.children(0).len(), 7);

        // The root's properties.
        until(|| !menu.icon_theme_path().is_empty()).await;
        assert_eq!(menu.icon_theme_path(), ["/usr/share/test-icons"]);
        assert_eq!(menu.status(), MenuStatus::Normal);
        assert!(!menu.is_right_to_left());
    });
}

#[test]
fn the_roots_properties_follow_their_signals() {
    let Some(daemon) = PrivateBus::start("dmprops") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded() && !menu.icon_theme_path().is_empty()).await;
        {
            let mut state = lock(&state);
            state.status = "notice".to_owned();
            state.text_direction = "rtl".to_owned();
        }
        service
            .emit_signal(
                None::<&str>,
                PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(
                    "com.canonical.dbusmenu",
                    HashMap::from([
                        ("Status", Value::from("notice")),
                        ("TextDirection", Value::from("rtl")),
                    ]),
                    Vec::<&str>::new(),
                ),
            )
            .unwrap();
        until(|| menu.status() == MenuStatus::Notice && menu.is_right_to_left()).await;
    });
}

/// Emits `LayoutUpdated(revision, parent)` from the fake.
fn layout_updated(service: &zbus::blocking::Connection, revision: u32, parent: i32) {
    service
        .emit_signal(
            None::<&str>,
            PATH,
            "com.canonical.dbusmenu",
            "LayoutUpdated",
            &(revision, parent),
        )
        .unwrap();
}

#[test]
fn layout_updated_refreshes_the_subtree_and_drops_what_is_gone() {
    let Some(daemon) = PrivateBus::start("dmlayout") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        let (changes, callback) = record::<MenuChange>();
        let _subscription = menu.subscribe(callback);

        // The whole menu changes: item 2 and the submenu 4 go, 10 comes.
        {
            let mut state = lock(&state);
            state.revision = 2;
            state
                .root
                .children
                .retain(|child| child.id != 2 && child.id != 4);
            state.root.children[0] = labelled(1, "_Close");
            state.root.children.push(labelled(10, "New"));
        }
        layout_updated(&service, 2, 0);
        until(|| menu.revision() == 2).await;
        assert_eq!(menu.root().unwrap().children, [1, 3, 7, 8, 9, 10]);
        assert_eq!(menu.item(1).unwrap().label, "_Close");
        assert_eq!(menu.item(10).unwrap().label, "New");
        // The dropped items and the whole submenu below one of them.
        for gone in [2, 4, 5, 6] {
            assert!(menu.item(gone).is_none(), "item {gone}");
        }
        assert_eq!(*changes.borrow(), [MenuChange::Layout(0)]);

        // A subtree: item 3 gets children (as a submenu would), the rest is
        // not touched.
        {
            let mut state = lock(&state);
            state.revision = 3;
            let item = state.root.find_mut(3).unwrap();
            item.children = vec![labelled(20, "Child")];
            state.root.find_mut(1).unwrap().props = vec![("label", Prop::text("not fetched"))];
        }
        layout_updated(&service, 3, 3);
        until(|| menu.item(20).is_some()).await;
        assert_eq!(menu.item(3).unwrap().children, [20]);
        assert_eq!(menu.item(1).unwrap().label, "_Close");
        assert_eq!(changes.borrow().last(), Some(&MenuChange::Layout(3)));
        assert_eq!(lock(&state).layout_calls.last(), Some(&3));
    });
}

#[test]
fn a_burst_of_layout_signals_costs_two_fetches() {
    let Some(daemon) = PrivateBus::start("dmburst") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        let before = lock(&state).layout_calls.len();
        lock(&state).layout_delay = Duration::from_millis(300);
        for revision in 2..7 {
            layout_updated(&service, revision, 0);
        }
        // One fetch in flight, one more because it changed meanwhile.
        sleep(Duration::from_millis(1200)).await;
        assert_eq!(lock(&state).layout_calls.len() - before, 2);
        until(|| menu.revision() == 1).await;
    });
}

#[test]
fn items_properties_updated_changes_and_resets_properties() {
    let Some(daemon) = PrivateBus::start("dmitems") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        let (changes, callback) = record::<MenuChange>();
        let _subscription = menu.subscribe(callback);
        assert!(!menu.item(5).unwrap().enabled);

        // Item 1 gets a new label; item 5 loses `enabled` (back to true) and
        // item 3 its toggle state; item 77 is not in the menu.
        let updated: Vec<(i32, HashMap<&str, Value<'_>>)> = vec![
            (1, HashMap::from([("label", Value::from("_Changed"))])),
            (77, HashMap::from([("label", Value::from("nobody"))])),
        ];
        let removed: Vec<(i32, Vec<&str>)> = vec![(5, vec!["enabled"]), (3, vec!["toggle-state"])];
        service
            .emit_signal(
                None::<&str>,
                PATH,
                "com.canonical.dbusmenu",
                "ItemsPropertiesUpdated",
                &(updated, removed),
            )
            .unwrap();
        until(|| !changes.borrow().is_empty()).await;
        assert_eq!(menu.item(1).unwrap().label, "_Changed");
        assert!(menu.item(5).unwrap().enabled);
        assert_eq!(
            menu.item(3).unwrap().toggle_state,
            ToggleState::Indeterminate
        );
        // Untouched properties stay.
        assert_eq!(menu.item(3).unwrap().toggle_type, ToggleType::Checkmark);
        assert_eq!(menu.item(5).unwrap().label, "Sub A");
        assert_eq!(*changes.borrow(), [MenuChange::Properties(vec![1, 5, 3])]);
        // No layout fetch for property updates.
        assert_eq!(lock(&state).layout_calls, [0]);
    });
}

#[test]
fn item_activation_requested_is_reported() {
    let Some(daemon) = PrivateBus::start("dmact") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        let (changes, callback) = record::<MenuChange>();
        let _subscription = menu.subscribe(callback);
        service
            .emit_signal(
                None::<&str>,
                PATH,
                "com.canonical.dbusmenu",
                "ItemActivationRequested",
                &(3i32, 1234u32),
            )
            .unwrap();
        until(|| !changes.borrow().is_empty()).await;
        assert_eq!(*changes.borrow(), [MenuChange::ActivationRequested(3)]);
    });
}

#[test]
fn about_to_show_refreshes_before_it_resolves() {
    let Some(daemon) = PrivateBus::start("dmabout") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;

        // needUpdate false: no fetch, even though the menu changed.
        lock(&state).root.children[0] = labelled(1, "_Later");
        assert!(!menu.about_to_show(0).await.unwrap());
        assert_eq!(menu.item(1).unwrap().label, "_Open");
        assert_eq!(lock(&state).layout_calls, [0]);

        // needUpdate true: the subtree is fetched before the call resolves.
        lock(&state).about_to_show_answer = true;
        assert!(menu.about_to_show(0).await.unwrap());
        assert_eq!(menu.item(1).unwrap().label, "_Later");
        assert_eq!(lock(&state).about_to_show_calls, [0, 0]);
        assert_eq!(lock(&state).layout_calls, [0, 0]);

        // A submenu: only its subtree.
        lock(&state).root.find_mut(4).unwrap().children = vec![labelled(30, "Fresh")];
        assert!(menu.about_to_show(4).await.unwrap());
        assert_eq!(labels(&menu, 4), ["Fresh"]);
        assert!(menu.item(5).is_none());
        assert_eq!(lock(&state).layout_calls, [0, 0, 4]);
    });
}

#[test]
fn an_application_without_about_to_show_needs_no_update() {
    let Some(daemon) = PrivateBus::start("dmbare") else {
        return;
    };
    let service = fake_connection(&daemon);
    service.object_server().at(PATH, BareMenu).unwrap();
    ready(&service);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        assert_eq!(labels(&menu, 0), ["Only"]);
        assert!(!menu.about_to_show(0).await.unwrap());
        // No properties interface answer: the defaults.
        assert_eq!(menu.status(), MenuStatus::Normal);
        assert!(menu.icon_theme_path().is_empty());
        // An answer for another item than the one asked for is no refresh.
        assert!(menu.refresh(1).await.is_err());
        assert_eq!(labels(&menu, 0), ["Only"]);
    });
}

#[test]
fn events_reach_the_application_in_order() {
    let Some(daemon) = PrivateBus::start("dmevent") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, &unique(&service), PATH).unwrap();
        until(|| menu.is_loaded()).await;
        menu.event(0, MenuEvent::Opened, 0);
        menu.event(5, MenuEvent::Hovered, 7);
        menu.event(5, MenuEvent::Clicked, 0);
        menu.event(0, MenuEvent::Closed, 99);
        until(|| lock(&state).events.len() == 4).await;
        let zero = OwnedValue::try_from(Value::I32(0)).unwrap();
        let events: Vec<_> = lock(&state)
            .events
            .iter()
            .map(|(id, event, data, timestamp)| (*id, event.clone(), data.clone(), *timestamp))
            .collect();
        assert_eq!(
            events,
            [
                (0, "opened".to_owned(), zero.clone(), 0),
                (5, "hovered".to_owned(), zero.clone(), 7),
                (5, "clicked".to_owned(), zero.clone(), 0),
                (0, "closed".to_owned(), zero.clone(), 99),
            ]
        );
        // The data is an int32 0 in a variant.
        assert_eq!(&*events[2].2, &Value::I32(0));

        // An event sent right before the handle is dropped still goes out.
        menu.event(6, MenuEvent::Clicked, 5);
        drop(menu);
        until(|| lock(&state).events.len() == 5).await;
        assert_eq!(lock(&state).events[4].0, 6);
    });
}

#[test]
fn event_names_are_the_specifications() {
    assert_eq!(MenuEvent::Clicked.as_str(), "clicked");
    assert_eq!(MenuEvent::Hovered.as_str(), "hovered");
    assert_eq!(MenuEvent::Opened.as_str(), "opened");
    assert_eq!(MenuEvent::Closed.as_str(), "closed");
}

#[test]
fn a_menu_of_a_well_known_name_and_a_wrong_name() {
    let Some(daemon) = PrivateBus::start("dmname") else {
        return;
    };
    let state = new_state();
    let service = serve(&daemon, &state);
    service.request_name("org.hypertk.MenuOwner").unwrap();
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let menu = DbusMenu::new(&bus, "org.hypertk.MenuOwner", PATH).unwrap();
        until(|| menu.is_loaded()).await;
        assert_eq!(labels(&menu, 0).len(), 7);
        assert!(DbusMenu::new(&bus, "not a name", PATH).is_err());
        assert!(DbusMenu::new(&bus, "org.hypertk.MenuOwner", "no path").is_err());

        // An owner that does not exist: nothing loads, nothing breaks.
        let lost = DbusMenu::new(&bus, "org.hypertk.Nobody", PATH).unwrap();
        sleep(Duration::from_millis(200)).await;
        assert!(!lost.is_loaded());
        assert!(lost.root().is_none());
        assert!(lost.refresh(0).await.is_err());
    });
}
