//! HyperTK, no upstream counterpart: the system tray against fake
//! StatusNotifierItems, watchers and menus on a private dbus-daemon.
//!
//! Expected behaviour comes from the StatusNotifierItem specification and
//! the interface descriptions `kf6_org.kde.StatusNotifierWatcher.xml` and
//! `kf6_org.kde.StatusNotifierItem.xml` (property and signal names and
//! types, the pixmap format ARGB32 in network byte order, the id form
//! `<bus name><object path>`, `RegisterStatusNotifierItem` with a bus name
//! or an object path, the watcher's signals) and from the module's
//! documentation. The fakes are zbus services with their own threads; their
//! calls to the code under test run on worker threads, never on the thread
//! that runs the loop.

mod notify_support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{OwnedObjectPath, OwnedValue};
use hypertk_dbus::{Bus, PropertyCache, SignalWatch, signal_rule};
use hypertk_svc_system::tray::{WATCHER_NAME, WATCHER_PATH};
use hypertk_svc_system::{SystemTray, TrayCategory, TrayChange, TrayIcon, TrayOptions, TrayStatus};
use notify_support::{fake_connection, ready, record, run, until};

const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

/// What `GetLayout` returns: the revision and the root with its children.
type Layout = (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>));

/// What a fake item serves and records.
struct ItemState {
    category: String,
    id: String,
    title: String,
    status: String,
    window_id: i32,
    icon_theme_path: String,
    menu: String,
    item_is_menu: bool,
    icon_name: String,
    icon_pixmap: Pixmaps,
    overlay_icon_name: String,
    overlay_icon_pixmap: Pixmaps,
    attention_icon_name: String,
    attention_icon_pixmap: Pixmaps,
    attention_movie_name: String,
    tool_tip: (String, Pixmaps, String, String),
    calls: Vec<String>,
}

type Shared = Arc<Mutex<ItemState>>;

fn lock(state: &Shared) -> MutexGuard<'_, ItemState> {
    state.lock().unwrap()
}

fn item_state(id: &str) -> Shared {
    Arc::new(Mutex::new(ItemState {
        category: "ApplicationStatus".to_owned(),
        id: id.to_owned(),
        title: "Title".to_owned(),
        status: "Active".to_owned(),
        window_id: 0,
        icon_theme_path: String::new(),
        menu: "/".to_owned(),
        item_is_menu: false,
        icon_name: "icon".to_owned(),
        icon_pixmap: Vec::new(),
        overlay_icon_name: String::new(),
        overlay_icon_pixmap: Vec::new(),
        attention_icon_name: String::new(),
        attention_icon_pixmap: Vec::new(),
        attention_movie_name: String::new(),
        tool_tip: (String::new(), Vec::new(), String::new(), String::new()),
        calls: Vec::new(),
    }))
}

struct FakeItem {
    state: Shared,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl FakeItem {
    fn activate(&self, x: i32, y: i32) {
        lock(&self.state).calls.push(format!("Activate({x},{y})"));
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        lock(&self.state)
            .calls
            .push(format!("SecondaryActivate({x},{y})"));
    }

    fn context_menu(&self, x: i32, y: i32) {
        lock(&self.state)
            .calls
            .push(format!("ContextMenu({x},{y})"));
    }

    fn scroll(&self, delta: i32, orientation: String) {
        lock(&self.state)
            .calls
            .push(format!("Scroll({delta},{orientation})"));
    }

    fn provide_xdg_activation_token(&self, token: String) {
        lock(&self.state)
            .calls
            .push(format!("ProvideXdgActivationToken({token})"));
    }

    #[zbus(property)]
    fn category(&self) -> String {
        lock(&self.state).category.clone()
    }

    #[zbus(property)]
    fn id(&self) -> String {
        lock(&self.state).id.clone()
    }

    #[zbus(property)]
    fn title(&self) -> String {
        lock(&self.state).title.clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        lock(&self.state).status.clone()
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        lock(&self.state).window_id
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        lock(&self.state).icon_theme_path.clone()
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(lock(&self.state).menu.as_str()).unwrap()
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        lock(&self.state).item_is_menu
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        lock(&self.state).icon_name.clone()
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmaps {
        lock(&self.state).icon_pixmap.clone()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> String {
        lock(&self.state).overlay_icon_name.clone()
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Pixmaps {
        lock(&self.state).overlay_icon_pixmap.clone()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> String {
        lock(&self.state).attention_icon_name.clone()
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Pixmaps {
        lock(&self.state).attention_icon_pixmap.clone()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> String {
        lock(&self.state).attention_movie_name.clone()
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Pixmaps, String, String) {
        lock(&self.state).tool_tip.clone()
    }
}

/// An item that offers little: `Activate` and two properties.
struct MinimalItem;

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl MinimalItem {
    fn activate(&self, _x: i32, _y: i32) {}

    #[zbus(property)]
    fn id(&self) -> String {
        "minimal".to_owned()
    }

    #[zbus(property)]
    fn title(&self) -> String {
        "Minimal".to_owned()
    }
}

/// A DBusMenu with one entry (what `TrayItem::menu` follows).
struct FakeMenu {
    calls: Arc<Mutex<u32>>,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl FakeMenu {
    fn get_layout(
        &self,
        _parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> Layout {
        *self.calls.lock().unwrap() += 1;
        (1, (0, HashMap::new(), Vec::new()))
    }
}

/// A fake item on its own connection, served at `path`.
fn serve_item(daemon: &PrivateBus, path: &str, state: &Shared) -> zbus::blocking::Connection {
    let connection = fake_connection(daemon);
    connection
        .object_server()
        .at(
            path,
            FakeItem {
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

/// Calls `method` of the watcher from a worker thread (the loop runs on
/// this one); the thread's result.
fn call_watcher(
    connection: &zbus::blocking::Connection,
    method: &'static str,
    argument: &str,
) -> std::thread::JoinHandle<zbus::Result<()>> {
    let connection = connection.clone();
    let argument = argument.to_owned();
    std::thread::spawn(move || {
        connection
            .call_method(
                Some(WATCHER_NAME),
                WATCHER_PATH,
                Some(WATCHER_INTERFACE),
                method,
                &(argument,),
            )
            .map(|_| ())
    })
}

/// Registers the item of `connection` with the watcher and waits for it.
async fn register(connection: &zbus::blocking::Connection, service: &str) -> zbus::Result<()> {
    let handle = call_watcher(connection, "RegisterStatusNotifierItem", service);
    until(|| handle.is_finished()).await;
    handle.join().unwrap()
}

fn emit(connection: &zbus::blocking::Connection, path: &str, signal: &str) {
    connection
        .emit_signal(None::<&str>, path, ITEM_INTERFACE, signal, &())
        .unwrap();
}

/// A signal of the watcher as a client sees it.
#[derive(Clone, PartialEq, Debug)]
enum Announced {
    ItemRegistered(String),
    ItemUnregistered(String),
    HostRegistered,
    HostUnregistered,
}

async fn watch_watcher(client: &Bus) -> (Rc<RefCell<Vec<Announced>>>, SignalWatch) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let rule = signal_rule(None, Some(WATCHER_PATH), WATCHER_INTERFACE, None).unwrap();
    let watch = SignalWatch::new(client, rule, move |message| {
        let header = message.header();
        let member = header.member().map(|member| member.to_string());
        let announced = match member.as_deref() {
            Some("StatusNotifierItemRegistered") => {
                Announced::ItemRegistered(message.body().deserialize().unwrap())
            }
            Some("StatusNotifierItemUnregistered") => {
                Announced::ItemUnregistered(message.body().deserialize().unwrap())
            }
            Some("StatusNotifierHostRegistered") => Announced::HostRegistered,
            Some("StatusNotifierHostUnregistered") => Announced::HostUnregistered,
            // PropertiesChanged and the like arrive on other interfaces.
            _ => return,
        };
        sink.borrow_mut().push(announced);
    })
    .await
    .unwrap();
    (seen, watch)
}

/// A pixmap of `size` x `size` pixels, all `argb`.
fn square(size: i32, argb: [u8; 4]) -> (i32, i32, Vec<u8>) {
    (size, size, argb.repeat((size * size) as usize))
}

#[test]
fn this_process_serves_the_watcher_and_lists_items() {
    let Some(daemon) = PrivateBus::start("trwatch") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let first = item_state("first-app");
    let second = item_state("second-app");
    let item_one = serve_item(&daemon, "/StatusNotifierItem", &first);
    let item_two = serve_item(&daemon, "/org/ayatana/NotificationItem/x", &second);
    {
        let mut state = lock(&first);
        state.category = "Communications".to_owned();
        state.title = "First".to_owned();
        state.window_id = 7;
        state.icon_theme_path = "/test/themes".to_owned();
        state.item_is_menu = true;
        state.attention_icon_name = "attention".to_owned();
        state.attention_movie_name = "movie".to_owned();
        state.overlay_icon_name = "overlay".to_owned();
        state.tool_tip = (
            "tip-icon".to_owned(),
            vec![square(1, [0xFF, 0, 0xFF, 0])],
            "Tip title".to_owned(),
            "<b>tip</b> text".to_owned(),
        );
    }
    run(&event_loop, async {
        let tray_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let (announced, _watch) = watch_watcher(&client).await;
        let tray = SystemTray::start(&tray_bus, TrayOptions::default())
            .await
            .unwrap();
        assert!(tray.is_watcher());
        assert!(tray.items().is_empty());
        let (changes, callback) = record::<TrayChange>();
        let _subscription = tray.subscribe(callback);

        // The watcher's properties: no items yet, this tray's host, version 0.
        let properties =
            PropertyCache::new(&client, WATCHER_NAME, WATCHER_PATH, WATCHER_INTERFACE).unwrap();
        until(|| properties.is_loaded()).await;
        assert_eq!(
            properties.get_as::<Vec<String>>("RegisteredStatusNotifierItems"),
            Some(Vec::new())
        );
        assert_eq!(
            properties.get_as::<bool>("IsStatusNotifierHostRegistered"),
            Some(true)
        );
        assert_eq!(properties.get_as::<i32>("ProtocolVersion"), Some(0));

        // An item registers by bus name, another by object path.
        register(&item_one, &unique(&item_one)).await.unwrap();
        register(&item_two, "/org/ayatana/NotificationItem/x")
            .await
            .unwrap();
        let id_one = format!("{}/StatusNotifierItem", unique(&item_one));
        let id_two = format!("{}/org/ayatana/NotificationItem/x", unique(&item_two));
        until(|| tray.items().len() == 2).await;
        let items = tray.items();
        assert_eq!(items[0].service(), id_one);
        assert_eq!(items[1].service(), id_two);
        assert_eq!(items[0].bus_name(), unique(&item_one));
        assert_eq!(items[0].object_path(), "/StatusNotifierItem");
        assert_eq!(items[1].object_path(), "/org/ayatana/NotificationItem/x");
        until(|| announced.borrow().len() >= 2).await;
        assert_eq!(
            announced
                .borrow()
                .iter()
                .filter(|a| matches!(a, Announced::ItemRegistered(_)))
                .cloned()
                .collect::<Vec<_>>(),
            [
                Announced::ItemRegistered(id_one.clone()),
                Announced::ItemRegistered(id_two.clone())
            ]
        );
        until(|| {
            properties
                .get_as::<Vec<String>>("RegisteredStatusNotifierItems")
                .is_some_and(|ids| ids.len() == 2)
        })
        .await;
        assert_eq!(
            properties.get_as::<Vec<String>>("RegisteredStatusNotifierItems"),
            Some(vec![id_one.clone(), id_two.clone()])
        );
        let added: Vec<String> = changes
            .borrow()
            .iter()
            .filter_map(|change| match change {
                TrayChange::Added(item) => Some(item.service()),
                _ => None,
            })
            .collect();
        assert_eq!(added, [id_one.clone(), id_two.clone()]);

        // The first item's properties.
        let one = &items[0];
        assert_eq!(one.id(), "first-app");
        assert_eq!(one.category(), TrayCategory::Communications);
        assert_eq!(one.title(), "First");
        assert_eq!(one.status(), TrayStatus::Active);
        assert_eq!(one.window_id(), 7);
        assert!(one.item_is_menu());
        assert!(!one.has_menu());
        assert!(one.menu().is_none());
        assert_eq!(one.attention_movie_name(), "movie");
        let icon = one.icon();
        assert_eq!(icon.name, "icon");
        assert_eq!(icon.theme_path, "/test/themes");
        assert!(icon.pixmaps.is_empty());
        assert_eq!(one.overlay_icon().name, "overlay");
        let tooltip = one.tooltip();
        assert_eq!(tooltip.title, "Tip title");
        assert_eq!(tooltip.text, "<b>tip</b> text");
        assert_eq!(tooltip.icon.name, "tip-icon");
        // The bytes 0xFF, 0x00, 0xFF, 0x00 are alpha, red, green, blue: an
        // opaque green.
        assert_eq!(tooltip.icon.pixmaps[0].data, [0, 255, 0, 255]);
        assert_eq!(items[1].id(), "second-app");

        // NewStatus: the attention icon is shown while attention is needed.
        let (item_changes, mut callback) = record::<Vec<String>>();
        let _item_subscription = one.subscribe(move |names| callback(&names.to_vec()));
        lock(&first).status = "NeedsAttention".to_owned();
        item_one
            .emit_signal(
                None::<&str>,
                "/StatusNotifierItem",
                ITEM_INTERFACE,
                "NewStatus",
                &("NeedsAttention",),
            )
            .unwrap();
        until(|| one.status() == TrayStatus::NeedsAttention).await;
        assert_eq!(one.icon().name, "attention");
        assert_eq!(one.normal_icon().name, "icon");
        assert_eq!(one.attention_icon().name, "attention");
        until(|| !item_changes.borrow().is_empty()).await;
        assert_eq!(item_changes.borrow()[0], ["Status"]);
        assert!(
            changes
                .borrow()
                .iter()
                .any(|change| matches!(change, TrayChange::Changed(item) if item == one))
        );
        // The status goes back; the attention icon is not shown.
        lock(&first).status = "Passive".to_owned();
        item_one
            .emit_signal(
                None::<&str>,
                "/StatusNotifierItem",
                ITEM_INTERFACE,
                "NewStatus",
                &("Passive",),
            )
            .unwrap();
        until(|| one.status() == TrayStatus::Passive).await;
        assert_eq!(one.icon().name, "icon");

        // NewTitle and NewIcon read the properties again.
        {
            let mut state = lock(&first);
            state.title = "Renamed".to_owned();
            state.icon_name = "other-icon".to_owned();
        }
        emit(&item_one, "/StatusNotifierItem", "NewTitle");
        until(|| one.title() == "Renamed").await;
        emit(&item_one, "/StatusNotifierItem", "NewIcon");
        until(|| one.icon().name == "other-icon").await;
        assert!(
            item_changes
                .borrow()
                .iter()
                .any(|names| names.contains(&"Title".to_owned()))
        );
        assert!(
            item_changes
                .borrow()
                .iter()
                .any(|names| names.contains(&"IconName".to_owned()))
        );

        // A duplicate registration changes nothing.
        register(&item_one, &unique(&item_one)).await.unwrap();
        sleep(Duration::from_millis(150)).await;
        assert_eq!(tray.items().len(), 2);
        assert_eq!(
            announced
                .borrow()
                .iter()
                .filter(|a| matches!(a, Announced::ItemRegistered(_)))
                .count(),
            2
        );
        // Something that is neither a bus name nor an object path is refused.
        assert!(register(&item_two, "not a service!").await.is_err());
        // A bus name nobody owns is refused.
        assert!(register(&item_two, "org.hypertk.Nobody").await.is_err());

        // The owner of an item leaves the bus.
        let seen_before = announced.borrow().len();
        drop(item_one);
        until(|| tray.items().len() == 1).await;
        assert_eq!(tray.items()[0].service(), id_two);
        until(|| announced.borrow().len() > seen_before).await;
        assert_eq!(
            announced.borrow().last(),
            Some(&Announced::ItemUnregistered(id_one.clone()))
        );
        assert!(
            changes.borrow().iter().any(
                |change| matches!(change, TrayChange::Removed(item) if item.service() == id_one)
            )
        );
        until(|| {
            properties.get_as::<Vec<String>>("RegisteredStatusNotifierItems")
                == Some(vec![id_two.clone()])
        })
        .await;
    });
}

#[test]
fn icon_pixmaps_are_premultiplied_rgba_and_malformed_ones_are_skipped() {
    let Some(daemon) = PrivateBus::start("trpix") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("pixmaps");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    {
        let mut state = lock(&state);
        state.icon_pixmap = vec![
            // ARGB32 in network byte order: 0x80, 0xFF, 0x00, 0x00 is a
            // half-transparent red.
            (1, 1, vec![0x80, 0xFF, 0x00, 0x00]),
            // 2x2 needs 16 bytes.
            (2, 2, vec![0xFF; 15]),
            // A size that is not positive.
            (0, 1, Vec::new()),
            square(16, [0xFF, 1, 2, 3]),
            square(32, [0xFF, 4, 5, 6]),
            square(64, [0xFF, 7, 8, 9]),
        ];
    }
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions::default())
            .await
            .unwrap();
        register(&item, &unique(&item)).await.unwrap();
        until(|| tray.items().len() == 1).await;
        let icon = tray.items()[0].icon();
        assert_eq!(icon.pixmaps.len(), 4, "the 15-byte entry is skipped");
        assert_eq!(icon.pixmaps[0].data, [128, 0, 0, 128]);
        assert_eq!((icon.pixmaps[0].width, icon.pixmaps[0].height), (1, 1));
        assert_eq!(icon.pixmaps[1].data[..4], [1, 2, 3, 255]);

        // The smallest at least as large, else the largest.
        let size = |wanted: u32| icon.best_pixmap(wanted).map(|pixmap| pixmap.width);
        assert_eq!(size(1), Some(1));
        assert_eq!(size(2), Some(16));
        assert_eq!(size(16), Some(16));
        assert_eq!(size(17), Some(32));
        assert_eq!(size(64), Some(64));
        assert_eq!(size(65), Some(64));
        assert_eq!(TrayIcon::default().best_pixmap(16), None);
        assert!(TrayIcon::default().is_empty());
        assert!(!icon.is_empty());
    });
}

#[test]
fn calls_reach_the_item_and_missing_optional_methods_are_no_error() {
    let Some(daemon) = PrivateBus::start("trcall") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("calls");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    let minimal = fake_connection(&daemon);
    minimal
        .object_server()
        .at("/StatusNotifierItem", MinimalItem)
        .unwrap();
    ready(&minimal);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions::default())
            .await
            .unwrap();
        register(&item, &unique(&item)).await.unwrap();
        register(&minimal, &unique(&minimal)).await.unwrap();
        until(|| tray.items().len() == 2).await;
        let full = tray.items()[0].clone();
        let bare = tray.items()[1].clone();

        full.activate(10, 20).await.unwrap();
        full.secondary_activate(-1, 2).await.unwrap();
        full.context_menu(3, 4).await.unwrap();
        full.scroll(5, false).await.unwrap();
        full.scroll(-120, true).await.unwrap();
        full.provide_activation_token("tok-1").await.unwrap();
        assert_eq!(
            lock(&state).calls,
            [
                "Activate(10,20)",
                "SecondaryActivate(-1,2)",
                "ContextMenu(3,4)",
                "Scroll(5,vertical)",
                "Scroll(-120,horizontal)",
                "ProvideXdgActivationToken(tok-1)"
            ]
        );

        // The minimal item answers UnknownMethod: no error for the optional
        // calls, an error for the others.
        assert_eq!(bare.title(), "Minimal");
        bare.activate(0, 0).await.unwrap();
        bare.context_menu(1, 1).await.unwrap();
        bare.scroll(1, false).await.unwrap();
        bare.provide_activation_token("t").await.unwrap();
        let error = bare.secondary_activate(0, 0).await.unwrap_err();
        assert!(error.is_unknown(), "{error:?}");
    });
}

#[test]
fn a_menu_is_followed_when_the_item_has_one() {
    let Some(daemon) = PrivateBus::start("trmenu") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("menu");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    let layout_calls = Arc::new(Mutex::new(0));
    item.object_server()
        .at(
            "/MenuBar",
            FakeMenu {
                calls: layout_calls.clone(),
            },
        )
        .unwrap();
    ready(&item);
    lock(&state).menu = "/MenuBar".to_owned();
    let placeholder_state = item_state("placeholder");
    lock(&placeholder_state).menu = "/NO_DBUSMENU".to_owned();
    let placeholder = serve_item(&daemon, "/StatusNotifierItem", &placeholder_state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions::default())
            .await
            .unwrap();
        register(&item, &unique(&item)).await.unwrap();
        register(&placeholder, &unique(&placeholder)).await.unwrap();
        until(|| tray.items().len() == 2).await;
        let with_menu = tray.items()[0].clone();
        assert!(with_menu.has_menu());
        let menu = with_menu.menu().expect("a menu");
        until(|| menu.is_loaded()).await;
        // The menu is created once and shared.
        let again = with_menu.menu().unwrap();
        assert!(again.is_loaded());
        sleep(Duration::from_millis(100)).await;
        assert_eq!(*layout_calls.lock().unwrap(), 1);
        // `/NO_DBUSMENU` is libappindicator's way to say there is none.
        assert!(!tray.items()[1].has_menu());
        assert!(tray.items()[1].menu().is_none());
    });
}

#[test]
fn an_item_without_properties_never_appears_until_it_has_them() {
    let Some(daemon) = PrivateBus::start("trbad") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let good_state = item_state("good");
    let good = serve_item(&daemon, "/StatusNotifierItem", &good_state);
    // A connection that registers before it serves its item: it has an
    // object server (so the bus gets an `UnknownObject` reply) and nothing
    // at the item's path.
    let late_state = item_state("late");
    let late = fake_connection(&daemon);
    late.object_server().at("/Elsewhere", MinimalItem).unwrap();
    ready(&late);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions::default())
            .await
            .unwrap();
        let (changes, callback) = record::<TrayChange>();
        let _subscription = tray.subscribe(callback);
        register(&late, &unique(&late)).await.unwrap();
        register(&good, &unique(&good)).await.unwrap();
        until(|| tray.items().len() == 1).await;
        sleep(Duration::from_millis(150)).await;
        assert_eq!(tray.items().len(), 1);
        assert_eq!(tray.items()[0].id(), "good");
        assert_eq!(
            changes
                .borrow()
                .iter()
                .filter(|change| matches!(change, TrayChange::Added(_)))
                .count(),
            1
        );

        // The item is served now; registering again lists it.
        late.object_server()
            .at(
                "/StatusNotifierItem",
                FakeItem {
                    state: late_state.clone(),
                },
            )
            .unwrap();
        ready(&late);
        register(&late, &unique(&late)).await.unwrap();
        until(|| tray.items().len() == 2).await;
        assert_eq!(tray.items()[0].id(), "good");
        assert_eq!(tray.items()[1].id(), "late");
    });
}

/// What a fake watcher serves and records.
struct WatcherState {
    items: Vec<String>,
    hosts: Vec<String>,
}

struct FakeWatcher {
    state: Arc<Mutex<WatcherState>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl FakeWatcher {
    fn register_status_notifier_item(&self, service: String) {
        self.state.lock().unwrap().items.push(service);
    }

    fn register_status_notifier_host(&self, service: String) {
        self.state.lock().unwrap().hosts.push(service);
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.state.lock().unwrap().items.clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        !self.state.lock().unwrap().hosts.is_empty()
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

#[test]
fn a_watcher_of_another_process_is_used_and_replaced_when_it_leaves() {
    let Some(daemon) = PrivateBus::start("trfake") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("foreign");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    let late_state = item_state("late");
    let late = serve_item(&daemon, "/StatusNotifierItem", &late_state);
    let id = format!("{}/StatusNotifierItem", unique(&item));
    let late_id = format!("{}/StatusNotifierItem", unique(&late));

    // The fake watcher owns the name first and lists one item.
    let watcher_state = Arc::new(Mutex::new(WatcherState {
        items: vec![id.clone()],
        hosts: Vec::new(),
    }));
    let watcher = fake_connection(&daemon);
    watcher
        .object_server()
        .at(
            WATCHER_PATH,
            FakeWatcher {
                state: watcher_state.clone(),
            },
        )
        .unwrap();
    ready(&watcher);
    watcher.request_name(WATCHER_NAME).unwrap();

    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions::default())
            .await
            .unwrap();
        assert!(!tray.is_watcher());
        let (changes, callback) = record::<TrayChange>();
        let _subscription = tray.subscribe(callback);

        // The tray uses the watcher's items and registers its host there.
        until(|| tray.items().len() == 1).await;
        assert_eq!(tray.items()[0].service(), id);
        assert_eq!(tray.items()[0].id(), "foreign");
        until(|| !watcher_state.lock().unwrap().hosts.is_empty()).await;
        let hosts = watcher_state.lock().unwrap().hosts.clone();
        assert_eq!(hosts.len(), 1);
        let prefix = format!("org.kde.StatusNotifierHost-{}-", std::process::id());
        assert!(hosts[0].starts_with(&prefix), "{hosts:?}");

        // StatusNotifierItemRegistered / Unregistered from the watcher.
        watcher_state.lock().unwrap().items.push(late_id.clone());
        watcher
            .emit_signal(
                None::<&str>,
                WATCHER_PATH,
                WATCHER_INTERFACE,
                "StatusNotifierItemRegistered",
                &(late_id.as_str(),),
            )
            .unwrap();
        until(|| tray.items().len() == 2).await;
        assert_eq!(tray.items()[1].service(), late_id);
        watcher_state
            .lock()
            .unwrap()
            .items
            .retain(|other| *other != late_id);
        watcher
            .emit_signal(
                None::<&str>,
                WATCHER_PATH,
                WATCHER_INTERFACE,
                "StatusNotifierItemUnregistered",
                &(late_id.as_str(),),
            )
            .unwrap();
        until(|| tray.items().len() == 1).await;
        assert!(!tray.is_watcher());

        // The watcher leaves: this process takes the name over; the items of
        // the old watcher are gone until they register again.
        watcher.release_name(WATCHER_NAME).unwrap();
        drop(watcher);
        until(|| tray.is_watcher()).await;
        assert!(tray.items().is_empty());
        assert!(
            changes
                .borrow()
                .iter()
                .any(|change| *change == TrayChange::Watcher(true))
        );
        assert!(
            changes
                .borrow()
                .iter()
                .any(|change| matches!(change, TrayChange::Removed(item) if item.service() == id))
        );
        register(&item, &unique(&item)).await.unwrap();
        until(|| tray.items().len() == 1).await;
        assert_eq!(tray.items()[0].service(), id);
    });
}

#[test]
fn a_second_tray_follows_the_first_ones_watcher() {
    let Some(daemon) = PrivateBus::start("trtwo") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("shared");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    run(&event_loop, async {
        let first_bus = daemon.connect().await.unwrap();
        let second_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let (announced, _watch) = watch_watcher(&client).await;
        let first = SystemTray::start(&first_bus, TrayOptions::default())
            .await
            .unwrap();
        assert!(first.is_watcher());
        register(&item, &unique(&item)).await.unwrap();
        until(|| first.items().len() == 1).await;

        let second = SystemTray::start(&second_bus, TrayOptions::default())
            .await
            .unwrap();
        assert!(!second.is_watcher());
        // It sees the item the first watcher has, and its host registers
        // with the first watcher.
        until(|| second.items().len() == 1).await;
        assert_eq!(second.items()[0].service(), first.items()[0].service());
        until(|| {
            announced
                .borrow()
                .iter()
                .filter(|a| **a == Announced::HostRegistered)
                .count()
                == 2
        })
        .await;
        let (second_changes, callback) = record::<TrayChange>();
        let _subscription = second.subscribe(callback);

        // A host only never serves a watcher.
        let third_bus = daemon.connect().await.unwrap();
        let third = SystemTray::start(&third_bus, TrayOptions { host_only: true })
            .await
            .unwrap();
        assert!(!third.is_watcher());
        until(|| third.items().len() == 1).await;

        // The first tray goes: the second one takes over, the third follows.
        drop(first);
        until(|| second.is_watcher()).await;
        assert!(second_changes.borrow().contains(&TrayChange::Watcher(true)));
        assert!(!third.is_watcher());
        register(&item, &unique(&item)).await.unwrap();
        until(|| second.items().len() == 1 && third.items().len() == 1).await;
    });
}

#[test]
fn a_host_only_tray_waits_for_a_watcher() {
    let Some(daemon) = PrivateBus::start("trhost") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = item_state("waiting");
    let item = serve_item(&daemon, "/StatusNotifierItem", &state);
    let id = format!("{}/StatusNotifierItem", unique(&item));
    let watcher_state = Arc::new(Mutex::new(WatcherState {
        items: vec![id.clone()],
        hosts: Vec::new(),
    }));
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let tray = SystemTray::start(&bus, TrayOptions { host_only: true })
            .await
            .unwrap();
        assert!(!tray.is_watcher());
        sleep(Duration::from_millis(150)).await;
        // Nobody owns the watcher's name: this process did not take it.
        let probe = daemon.connect().await.unwrap();
        let owner = probe
            .call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                &(WATCHER_NAME,),
            )
            .await
            .unwrap();
        assert!(!owner.body().deserialize::<bool>().unwrap());
        assert!(tray.items().is_empty());

        // A watcher appears.
        let watcher = fake_connection(&daemon);
        watcher
            .object_server()
            .at(
                WATCHER_PATH,
                FakeWatcher {
                    state: watcher_state.clone(),
                },
            )
            .unwrap();
        ready(&watcher);
        watcher.request_name(WATCHER_NAME).unwrap();
        until(|| tray.items().len() == 1).await;
        until(|| !watcher_state.lock().unwrap().hosts.is_empty()).await;
        assert!(!tray.is_watcher());
        // It leaves again: still no watcher of this process's.
        drop(watcher);
        until(|| tray.items().is_empty()).await;
        assert!(!tray.is_watcher());
    });
}
