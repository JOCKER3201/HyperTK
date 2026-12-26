//! HyperTK, no upstream counterpart: a DBusMenu client
//! (`com.canonical.dbusmenu`), written from the interface's documented
//! description (libdbusmenu's interface XML text is a specification here;
//! no code is read). Owner: svc-system-notify.
//!
//! - **Layout.** `GetLayout(parent, recursion_depth = -1, property_names =
//!   [])` → `(revision, (id, properties, children))`; the client keeps the
//!   tree by id. The root is id 0. [`DbusMenu::refresh`] fetches a subtree
//!   and replaces it (items gone from it are dropped).
//! - **Item properties and defaults** (the specification's table): `type`
//!   (`standard`; `separator`), `label` (`""`, `_` marks the mnemonic),
//!   `enabled` (true), `visible` (true), `icon-name` (`""`), `icon-data`
//!   (PNG bytes, decoded with `hypertk_image::decode`; undecodable: none),
//!   `shortcut` (`aas`), `toggle-type` (`""`; `checkmark`, `radio`),
//!   `toggle-state` (−1 indeterminate; 0 off, 1 on), `children-display`
//!   (`""`; `submenu`), `disposition` (`normal`), `accessible-desc`. A
//!   property missing from an update keeps its default.
//! - **Signals** (rules first): `LayoutUpdated(revision, parent)` refreshes
//!   the subtree of `parent` (bursts coalesce: one `GetLayout` in flight per
//!   parent, one more when it changed meanwhile); `ItemsPropertiesUpdated(
//!   updated a(ia{sv}), removed a(ias))` applies changed and removed
//!   (back to default) properties; `ItemActivationRequested(id, timestamp)`
//!   is reported ([`MenuChange::ActivationRequested`]).
//! - **Opening**: [`DbusMenu::about_to_show`] calls `AboutToShow(id)` and,
//!   when it answers `needUpdate`, refreshes that subtree before returning;
//!   an application without the method counts as "no update". Then
//!   [`DbusMenu::event`] with [`MenuEvent::Opened`]; clicks
//!   [`MenuEvent::Clicked`]; closing [`MenuEvent::Closed`] (what Quickshell's
//!   `QsMenuOpener` does, and the shell's tray menu after it). `Event(id,
//!   event_id, data = int32 0, timestamp)`; the timestamp is the caller's
//!   (an input event time) or 0.
//! - The root's properties `Version`, `TextDirection`, `Status`,
//!   `IconThemePath` come from a property cache.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::{Rc, Weak};

use hypertk_core::{Subscription, Task, spawn_local};
use hypertk_dbus::zvariant::{OwnedValue, Value};
use hypertk_dbus::{Bus, Error, PropertyCache, SignalWatch, signal_rule};
use hypertk_image::Pixmap;

use crate::notifications::{Callbacks, Serial, value};

/// The interface name.
pub const DBUSMENU_INTERFACE: &str = "com.canonical.dbusmenu";

/// `type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum MenuItemKind {
    /// `standard`.
    #[default]
    Standard,
    /// `separator`.
    Separator,
}

/// `toggle-type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ToggleType {
    /// `""`.
    #[default]
    None,
    /// `checkmark`.
    Checkmark,
    /// `radio`.
    Radio,
}

/// `toggle-state`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ToggleState {
    /// 0.
    Off,
    /// 1.
    On,
    /// Anything else (−1 by default).
    #[default]
    Indeterminate,
}

/// `children-display`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ChildrenDisplay {
    /// `""`.
    #[default]
    None,
    /// `submenu`.
    Submenu,
}

/// One menu item with its children's ids.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MenuItem {
    /// The id.
    pub id: i32,
    /// `type`.
    pub kind: MenuItemKind,
    /// `label`, as given (with `_` mnemonics).
    pub label: String,
    /// `enabled`.
    pub enabled: bool,
    /// `visible`.
    pub visible: bool,
    /// `icon-name`.
    pub icon_name: String,
    /// `icon-data`, decoded.
    pub icon: Option<Rc<Pixmap>>,
    /// `shortcut`.
    pub shortcut: Vec<Vec<String>>,
    /// `toggle-type`.
    pub toggle_type: ToggleType,
    /// `toggle-state`.
    pub toggle_state: ToggleState,
    /// `children-display`.
    pub children_display: ChildrenDisplay,
    /// `disposition`.
    pub disposition: String,
    /// `accessible-desc`.
    pub accessible_description: String,
    /// The children's ids, in order.
    pub children: Vec<i32>,
}

impl Default for MenuItem {
    fn default() -> MenuItem {
        MenuItem {
            id: 0,
            kind: MenuItemKind::Standard,
            label: String::new(),
            enabled: true,
            visible: true,
            icon_name: String::new(),
            icon: None,
            shortcut: Vec::new(),
            toggle_type: ToggleType::None,
            toggle_state: ToggleState::Indeterminate,
            children_display: ChildrenDisplay::None,
            disposition: "normal".to_owned(),
            accessible_description: String::new(),
            children: Vec::new(),
        }
    }
}

impl MenuItem {
    /// Whether it opens a submenu (`children-display` is `submenu`, or it
    /// has children).
    pub fn has_submenu(&self) -> bool {
        self.children_display == ChildrenDisplay::Submenu || !self.children.is_empty()
    }
}

/// `Status`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum MenuStatus {
    /// `normal`.
    #[default]
    Normal,
    /// `notice`: the menu should be shown more prominently.
    Notice,
}

/// An event sent with `Event`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MenuEvent {
    /// `clicked`.
    Clicked,
    /// `hovered`.
    Hovered,
    /// `opened`.
    Opened,
    /// `closed`.
    Closed,
}

impl MenuEvent {
    /// The event id on the bus.
    pub fn as_str(self) -> &'static str {
        match self {
            MenuEvent::Clicked => "clicked",
            MenuEvent::Hovered => "hovered",
            MenuEvent::Opened => "opened",
            MenuEvent::Closed => "closed",
        }
    }
}

/// What changed in a menu.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MenuChange {
    /// The subtree of this id was replaced (also the first load: 0).
    Layout(i32),
    /// Properties of these items changed.
    Properties(Vec<i32>),
    /// `ItemActivationRequested`: the application asks to show this item.
    ActivationRequested(i32),
}

/// The deepest menu nesting read (a broken or hostile application cannot
/// recurse further).
const MAX_DEPTH: u32 = 64;

/// A property of an item as `GetLayout` or `ItemsPropertiesUpdated` give
/// it; `None` resets it to its default.
fn apply_property(item: &mut MenuItem, name: &str, value: Option<&Value<'_>>) {
    let default = MenuItem::default();
    match name {
        "type" => {
            item.kind = match value.and_then(value::string).as_deref() {
                Some("separator") => MenuItemKind::Separator,
                _ => MenuItemKind::Standard,
            }
        }
        "label" => item.label = value.and_then(value::string).unwrap_or_default(),
        "enabled" => item.enabled = value.and_then(value::boolean).unwrap_or(default.enabled),
        "visible" => item.visible = value.and_then(value::boolean).unwrap_or(default.visible),
        "icon-name" => item.icon_name = value.and_then(value::string).unwrap_or_default(),
        "icon-data" => {
            item.icon = value
                .and_then(value::bytes)
                .filter(|bytes| !bytes.is_empty())
                .and_then(|bytes| match hypertk_image::decode(&bytes, None, 1) {
                    Ok(pixmap) => Some(Rc::new(pixmap)),
                    Err(error) => {
                        log::debug!("a menu item's icon-data does not decode: {error}");
                        None
                    }
                });
        }
        "shortcut" => {
            item.shortcut = value
                .and_then(value::elements)
                .map(|keys| {
                    keys.iter()
                        .filter_map(|combination| {
                            value::elements(combination).map(|parts| {
                                parts.iter().filter_map(value::string).collect::<Vec<_>>()
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        "toggle-type" => {
            item.toggle_type = match value.and_then(value::string).as_deref() {
                Some("checkmark") => ToggleType::Checkmark,
                Some("radio") => ToggleType::Radio,
                _ => ToggleType::None,
            }
        }
        "toggle-state" => {
            item.toggle_state = match value.and_then(value::integer) {
                Some(0) => ToggleState::Off,
                Some(1) => ToggleState::On,
                _ => ToggleState::Indeterminate,
            }
        }
        "children-display" => {
            item.children_display = match value.and_then(value::string).as_deref() {
                Some("submenu") => ChildrenDisplay::Submenu,
                _ => ChildrenDisplay::None,
            }
        }
        "disposition" => {
            item.disposition = value.and_then(value::string).unwrap_or(default.disposition)
        }
        "accessible-desc" => {
            item.accessible_description = value.and_then(value::string).unwrap_or_default()
        }
        _ => {}
    }
}

/// Builds the item `id` with `properties` and, recursively, its children
/// (each a variant holding `(ia{sv}av)`); every item built goes to `out`.
fn build_items<'a>(
    id: i32,
    properties: impl IntoIterator<Item = (String, &'a Value<'a>)>,
    children: impl IntoIterator<Item = &'a Value<'a>>,
    depth: u32,
    out: &mut Vec<MenuItem>,
) {
    let mut item = MenuItem {
        id,
        ..MenuItem::default()
    };
    for (name, property) in properties {
        apply_property(&mut item, &name, Some(value::inner(property)));
    }
    if depth < MAX_DEPTH {
        for child in children {
            let Some([child_id, child_properties, grandchildren]) = value::fields(child) else {
                continue;
            };
            let Some(child_id) = value::int32(child_id) else {
                continue;
            };
            let properties: Vec<(String, &Value<'_>)> = match value::inner(child_properties) {
                Value::Dict(dict) => dict
                    .iter()
                    .filter_map(|(key, value)| Some((value::string(key)?, value)))
                    .collect(),
                _ => Vec::new(),
            };
            item.children.push(child_id);
            build_items(
                child_id,
                properties,
                value::elements(grandchildren).unwrap_or_default(),
                depth + 1,
                out,
            );
        }
    }
    out.push(item);
}

/// Removes the item `id` and everything below it.
fn remove_subtree(items: &mut HashMap<i32, MenuItem>, id: i32) {
    let mut pending = vec![id];
    while let Some(next) = pending.pop() {
        if let Some(item) = items.remove(&next) {
            pending.extend(item.children);
        }
    }
}

type GetLayout = (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>));

struct MenuInner {
    bus: Bus,
    bus_name: String,
    path: String,
    items: RefCell<HashMap<i32, MenuItem>>,
    revision: Cell<u32>,
    loaded: Cell<bool>,
    callbacks: Rc<Callbacks<MenuChange>>,
    /// Sends `Event` calls in order.
    serial: Serial,
    /// `Version`, `TextDirection`, `Status` and `IconThemePath`.
    properties: PropertyCache,
    /// The parents whose `GetLayout` is in flight.
    in_flight: RefCell<HashSet<i32>>,
    /// The parents whose layout changed again meanwhile.
    dirty: RefCell<HashSet<i32>>,
    /// Numbers the `GetLayout` calls; an older answer than one applied is
    /// dropped.
    tickets: Cell<u64>,
    applied: RefCell<HashMap<i32, u64>>,
    tasks: RefCell<Vec<Task<()>>>,
    signals: RefCell<Vec<SignalWatch>>,
}

impl MenuInner {
    /// `GetLayout` for the subtree of `id`, applied.
    async fn fetch(weak: &Weak<MenuInner>, id: i32) -> Result<(), Error> {
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        let ticket = inner.tickets.get() + 1;
        inner.tickets.set(ticket);
        let bus = inner.bus.clone();
        let (name, path) = (inner.bus_name.clone(), inner.path.clone());
        drop(inner);
        let reply = bus
            .call(
                &name,
                &path,
                DBUSMENU_INTERFACE,
                "GetLayout",
                &(id, -1i32, Vec::<&str>::new()),
            )
            .await?;
        let (revision, (root, properties, children)): GetLayout = reply.body().deserialize()?;
        let Some(inner) = weak.upgrade() else {
            return Ok(());
        };
        if inner
            .applied
            .borrow()
            .get(&id)
            .is_some_and(|last| *last > ticket)
        {
            return Ok(());
        }
        inner.applied.borrow_mut().insert(id, ticket);
        if root != id {
            return Err(Error::wrong_type(
                "GetLayout",
                &format!("item {id}"),
                &format!("item {root}"),
            ));
        }
        let mut built = Vec::new();
        build_items(
            root,
            properties
                .iter()
                .map(|(name, value)| (name.clone(), &**value)),
            children.iter().map(|child| &**child),
            0,
            &mut built,
        );
        {
            let mut items = inner.items.borrow_mut();
            // A subtree of an item that is gone is of no use.
            if id != 0 && !items.contains_key(&id) {
                return Ok(());
            }
            remove_subtree(&mut items, id);
            for item in built {
                items.insert(item.id, item);
            }
        }
        inner.revision.set(revision);
        if id == 0 {
            inner.loaded.set(true);
        }
        let callbacks = inner.callbacks.clone();
        drop(inner);
        callbacks.emit(&MenuChange::Layout(id));
        Ok(())
    }

    /// Fetches the subtree of `parent` in the background; bursts of
    /// requests coalesce into one fetch in flight and one more.
    fn request_refresh(self: &Rc<Self>, parent: i32) {
        let parent = if parent != 0 && !self.items.borrow().contains_key(&parent) {
            0
        } else {
            parent
        };
        if !self.in_flight.borrow_mut().insert(parent) {
            self.dirty.borrow_mut().insert(parent);
            return;
        }
        let weak = Rc::downgrade(self);
        let task = spawn_local(async move {
            loop {
                if let Err(error) = MenuInner::fetch(&weak, parent).await {
                    log::debug!("GetLayout({parent}) failed: {error}");
                }
                let Some(inner) = weak.upgrade() else { return };
                if !inner.dirty.borrow_mut().remove(&parent) {
                    inner.in_flight.borrow_mut().remove(&parent);
                    return;
                }
            }
        });
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// `ItemsPropertiesUpdated(updated, removed)`.
    fn properties_updated(
        &self,
        updated: Vec<(i32, HashMap<String, OwnedValue>)>,
        removed: Vec<(i32, Vec<String>)>,
    ) {
        let mut changed: Vec<i32> = Vec::new();
        {
            let mut items = self.items.borrow_mut();
            for (id, properties) in updated {
                let Some(item) = items.get_mut(&id) else {
                    continue;
                };
                for (name, property) in &properties {
                    apply_property(item, name, Some(&**property));
                }
                if !changed.contains(&id) {
                    changed.push(id);
                }
            }
            for (id, names) in removed {
                let Some(item) = items.get_mut(&id) else {
                    continue;
                };
                for name in &names {
                    apply_property(item, name, None);
                }
                if !changed.contains(&id) {
                    changed.push(id);
                }
            }
        }
        if !changed.is_empty() {
            self.callbacks.emit(&MenuChange::Properties(changed));
        }
    }

    /// Adds the signal rules, then loads the root layout.
    async fn start(weak: Weak<MenuInner>) {
        let Some(inner) = weak.upgrade() else { return };
        let bus = inner.bus.clone();
        let (name, path) = (inner.bus_name.clone(), inner.path.clone());
        drop(inner);
        let mut watches = Vec::new();
        for member in [
            "LayoutUpdated",
            "ItemsPropertiesUpdated",
            "ItemActivationRequested",
        ] {
            let rule = match signal_rule(Some(&name), Some(&path), DBUSMENU_INTERFACE, Some(member))
            {
                Ok(rule) => rule,
                Err(error) => {
                    log::warn!("menu signal rule: {error}");
                    return;
                }
            };
            let handler = weak.clone();
            let watch = SignalWatch::new(&bus, rule, move |message| {
                let Some(inner) = handler.upgrade() else {
                    return;
                };
                let member = message.header().member().map(|member| member.to_string());
                let body = message.body();
                match member.as_deref() {
                    Some("LayoutUpdated") => match body.deserialize::<(u32, i32)>() {
                        Ok((_, parent)) => inner.request_refresh(parent),
                        Err(error) => log::debug!("LayoutUpdated: {error}"),
                    },
                    Some("ItemsPropertiesUpdated") => {
                        type Updated = (
                            Vec<(i32, HashMap<String, OwnedValue>)>,
                            Vec<(i32, Vec<String>)>,
                        );
                        match body.deserialize::<Updated>() {
                            Ok((updated, removed)) => inner.properties_updated(updated, removed),
                            Err(error) => log::debug!("ItemsPropertiesUpdated: {error}"),
                        }
                    }
                    Some("ItemActivationRequested") => match body.deserialize::<(i32, u32)>() {
                        Ok((id, _)) => inner.callbacks.emit(&MenuChange::ActivationRequested(id)),
                        Err(error) => log::debug!("ItemActivationRequested: {error}"),
                    },
                    _ => {}
                }
            })
            .await;
            match watch {
                Ok(watch) => watches.push(watch),
                Err(error) => {
                    log::warn!("watching a menu failed: {error}");
                    return;
                }
            }
        }
        let Some(inner) = weak.upgrade() else { return };
        *inner.signals.borrow_mut() = watches;
        inner.request_refresh(0);
    }
}

/// A DBusMenu of an application. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct DbusMenu {
    inner: Rc<MenuInner>,
}

impl fmt::Debug for DbusMenu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DbusMenu")
            .field("bus_name", &self.inner.bus_name)
            .field("path", &self.inner.path)
            .field("loaded", &self.inner.loaded.get())
            .field("items", &self.inner.items.borrow().len())
            .finish_non_exhaustive()
    }
}

impl DbusMenu {
    /// Follows the menu at `path` of `bus_name`; the root layout loads on
    /// the loop's executor.
    pub fn new(session: &Bus, bus_name: &str, path: &str) -> Result<DbusMenu, Error> {
        hypertk_dbus::zbus::names::BusName::try_from(bus_name)?;
        hypertk_dbus::zvariant::ObjectPath::try_from(path)?;
        let properties = PropertyCache::new(session, bus_name, path, DBUSMENU_INTERFACE)?;
        let inner = Rc::new(MenuInner {
            bus: session.clone(),
            bus_name: bus_name.to_owned(),
            path: path.to_owned(),
            items: RefCell::new(HashMap::new()),
            revision: Cell::new(0),
            loaded: Cell::new(false),
            callbacks: Callbacks::new(),
            serial: Serial::new(),
            properties,
            in_flight: RefCell::new(HashSet::new()),
            dirty: RefCell::new(HashSet::new()),
            tickets: Cell::new(0),
            applied: RefCell::new(HashMap::new()),
            tasks: RefCell::new(Vec::new()),
            signals: RefCell::new(Vec::new()),
        });
        let task = spawn_local(MenuInner::start(Rc::downgrade(&inner)));
        inner.tasks.borrow_mut().push(task);
        Ok(DbusMenu { inner })
    }

    /// Whether the root layout loaded.
    pub fn is_loaded(&self) -> bool {
        self.inner.loaded.get()
    }

    /// The last layout revision.
    pub fn revision(&self) -> u32 {
        self.inner.revision.get()
    }

    /// The root (id 0).
    pub fn root(&self) -> Option<MenuItem> {
        self.item(0)
    }

    /// One item.
    pub fn item(&self, id: i32) -> Option<MenuItem> {
        self.inner.items.borrow().get(&id).cloned()
    }

    /// The children of an item, in order.
    pub fn children(&self, id: i32) -> Vec<MenuItem> {
        let items = self.inner.items.borrow();
        items
            .get(&id)
            .map(|item| {
                item.children
                    .iter()
                    .filter_map(|child| items.get(child).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `Status`.
    pub fn status(&self) -> MenuStatus {
        match self.inner.properties.get_as::<String>("Status").as_deref() {
            Some("notice") => MenuStatus::Notice,
            _ => MenuStatus::Normal,
        }
    }

    /// `TextDirection` is `rtl`.
    pub fn is_right_to_left(&self) -> bool {
        self.inner
            .properties
            .get_as::<String>("TextDirection")
            .is_some_and(|direction| direction == "rtl")
    }

    /// `IconThemePath`.
    pub fn icon_theme_path(&self) -> Vec<String> {
        self.inner
            .properties
            .get_as::<Vec<String>>("IconThemePath")
            .unwrap_or_default()
    }

    /// Fetches the subtree of `id` again.
    pub async fn refresh(&self, id: i32) -> Result<(), Error> {
        MenuInner::fetch(&Rc::downgrade(&self.inner), id).await
    }

    /// `AboutToShow(id)`, then a refresh when it asks for one; true when
    /// the subtree was refreshed.
    pub async fn about_to_show(&self, id: i32) -> Result<bool, Error> {
        let inner = &self.inner;
        let reply = inner
            .bus
            .call(
                &inner.bus_name,
                &inner.path,
                DBUSMENU_INTERFACE,
                "AboutToShow",
                &(id,),
            )
            .await;
        let needs_update = match reply {
            Ok(message) => message.body().deserialize::<bool>()?,
            // An application without the method has nothing to update.
            Err(error) if error.is_unknown() => false,
            Err(error) => return Err(error),
        };
        if needs_update {
            self.refresh(id).await?;
        }
        Ok(needs_update)
    }

    /// `Event(id, event, 0, timestamp)` (sent on the loop's executor;
    /// failures are logged).
    pub fn event(&self, id: i32, event: MenuEvent, timestamp: u32) {
        let bus = self.inner.bus.clone();
        let (name, path) = (self.inner.bus_name.clone(), self.inner.path.clone());
        self.inner.serial.push(async move {
            let result = bus
                .call(
                    &name,
                    &path,
                    DBUSMENU_INTERFACE,
                    "Event",
                    &(id, event.as_str(), Value::I32(0), timestamp),
                )
                .await;
            if let Err(error) = result {
                log::debug!(
                    "menu event {} for item {id} failed: {error}",
                    event.as_str()
                );
            }
        });
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&MenuChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}
