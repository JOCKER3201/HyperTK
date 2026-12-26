//! HyperTK, no upstream counterpart: the system tray, written from the
//! StatusNotifierItem specification (freedesktop.org's draft) and the
//! interfaces as KDE Frameworks 6 installs them
//! (`kf6_org.kde.StatusNotifierWatcher.xml`,
//! `kf6_org.kde.StatusNotifierItem.xml`). Owner: svc-system-notify.
//!
//! - **Watcher.** [`SystemTray::start`] requests `org.kde.StatusNotifierWatcher`
//!   with `do_not_queue`. Obtained: this process serves the watcher at
//!   `/StatusNotifierWatcher` (`RegisterStatusNotifierItem(s)`,
//!   `RegisterStatusNotifierHost(s)`, the properties
//!   `RegisteredStatusNotifierItems`, `IsStatusNotifierHostRegistered`,
//!   `ProtocolVersion` = 0, the four signals), and an item leaves the list
//!   when its owner leaves the bus. Taken by another process: that watcher
//!   is used (its property and signals) and its name watched; when it
//!   leaves, this process requests the name again (and the items
//!   re-register with it, as the specification makes them do when a watcher
//!   appears).
//! - **Item ids.** `RegisterStatusNotifierItem(service)`: `service` is a bus
//!   name (the item at `/StatusNotifierItem`), or an object path (the item
//!   at that path of the caller, as libappindicator registers); the watcher
//!   stores `"<bus name><object path>"` (KDE's form, e.g.
//!   `:1.42/org/ayatana/NotificationItem/x`) and announces that string.
//!   Duplicate registrations are ignored.
//! - **Host.** The tray owns `org.kde.StatusNotifierHost-<pid>-<n>` and
//!   registers it with the watcher (also with a replacement watcher).
//! - **Items.** One [`TrayItem`] per registered id, in registration order:
//!   a property cache of `org.kde.StatusNotifierItem` (items emit no
//!   `PropertiesChanged`; the signals `NewTitle`, `NewIcon`,
//!   `NewAttentionIcon`, `NewOverlayIcon`, `NewToolTip`, `NewStatus(s)`,
//!   `NewMenu`, and KDE's `NewIconThemePath(s)` refresh the affected
//!   properties with `Get`, the cache's `refresh` when unsure). An item
//!   appears ([`TrayChange::Added`]) once its properties loaded; an item
//!   whose properties cannot be read is dropped (logged).
//! - **Pixmaps** (`a(iiay)`): width, height, ARGB32 in network byte order;
//!   converted to premultiplied RGBA8 `hypertk_image::Pixmap`s; entries
//!   whose data length is not `4 · w · h` are skipped.
//!   [`TrayItem::icon`] is what to show: the attention icon (name or
//!   pixmaps) while the status is `NeedsAttention` and it has one, else the
//!   icon (Quickshell's `SystemTrayItem.icon` does the same).
//!
//! Where this implementation settles what the specification leaves open:
//!
//! - The property cache of an item (`GetAll`, reset on every load) is
//!   refreshed as a whole by every `New*` signal except `NewStatus`, whose
//!   argument is applied directly; a refresh that changes nothing reports
//!   nothing, and [`TrayItem::subscribe`] names the properties whose parsed
//!   value changed.
//! - A `Menu` of `/` or `/NO_DBUSMENU` (libappindicator's placeholder)
//!   means no menu.
//! - The tray's own watcher registers a host or an item only while the
//!   registered name has an owner (a name without one is refused), and it
//!   forgets it when the owner leaves the bus.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Poll, Waker};

use hypertk_core::{EventLoop, Registration, Subscription, Task, spawn_local};
use hypertk_dbus::zvariant::{OwnedValue, Value};
use hypertk_dbus::{
    Bus, Error, Forwarder, NameFlags, NameWatch, OwnedName, PropertyCache, Reply, Served,
    SignalWatch, forwarder, signal_rule,
};
use hypertk_image::Pixmap;
use zbus::MatchRule;
use zbus::message::{Header, Type as MessageType};
use zbus::object_server::SignalEmitter;

use crate::dbusmenu::DbusMenu;
use crate::notifications::{Callbacks, Serial, value};

/// The watcher's bus name.
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
/// The watcher's object path.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
/// An item's default object path.
pub const ITEM_PATH: &str = "/StatusNotifierItem";

const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";

/// The properties of an item the tray reads.
const ITEM_PROPERTIES: [&str; 16] = [
    "Category",
    "Id",
    "Title",
    "Status",
    "WindowId",
    "IconThemePath",
    "Menu",
    "ItemIsMenu",
    "IconName",
    "IconPixmap",
    "OverlayIconName",
    "OverlayIconPixmap",
    "AttentionIconName",
    "AttentionIconPixmap",
    "AttentionMovieName",
    "ToolTip",
];

/// `Category`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum TrayCategory {
    /// `ApplicationStatus`.
    #[default]
    ApplicationStatus,
    /// `Communications`.
    Communications,
    /// `SystemServices`.
    SystemServices,
    /// `Hardware`.
    Hardware,
    /// Anything else, as written.
    Other(String),
}

/// `Status`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum TrayStatus {
    /// `Passive`: hidden by the shell.
    Passive,
    /// `Active`.
    #[default]
    Active,
    /// `NeedsAttention`.
    NeedsAttention,
}

/// An icon: a theme name (looked up in `IconThemePath` first) and pixmaps.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TrayIcon {
    /// The icon name (`""`: none).
    pub name: String,
    /// The pixmaps, as the item lists them.
    pub pixmaps: Vec<Rc<Pixmap>>,
    /// `IconThemePath` (`""`: none).
    pub theme_path: String,
}

impl TrayIcon {
    /// Whether there is nothing to show.
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.pixmaps.is_empty()
    }

    /// The pixmap to draw at `size` pixels: the smallest at least that
    /// large, else the largest.
    pub fn best_pixmap(&self, size: u32) -> Option<Rc<Pixmap>> {
        let area = |pixmap: &&Rc<Pixmap>| u64::from(pixmap.width) * u64::from(pixmap.height);
        self.pixmaps
            .iter()
            .filter(|pixmap| pixmap.width >= size && pixmap.height >= size)
            .min_by_key(area)
            .or_else(|| self.pixmaps.iter().max_by_key(area))
            .cloned()
    }
}

/// `ToolTip`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ToolTip {
    /// The icon.
    pub icon: TrayIcon,
    /// The title.
    pub title: String,
    /// The text (may have markup).
    pub text: String,
}

// ---------------------------------------------------------------------------
// Reading an item's properties.

/// A pixmap in the item's byte order: ARGB32, network byte order (one
/// pixel is the bytes alpha, red, green, blue), straight alpha.
fn pixmap_from_argb(width: i32, height: i32, data: &[u8]) -> Option<Pixmap> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let length = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if data.len() != length {
        return None;
    }
    let mut rgba = Vec::with_capacity(length);
    for pixel in data.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[pixel[1], pixel[2], pixel[3], pixel[0]]);
    }
    Some(Pixmap::from_straight_rgba(
        width as u32,
        height as u32,
        rgba,
    ))
}

/// An `a(iiay)`: the entries that are well formed.
fn pixmaps_from(value: &Value<'_>) -> Vec<Rc<Pixmap>> {
    let Some(entries) = value::elements(value) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let [width, height, data] = value::fields(entry)? else {
                return None;
            };
            let pixmap = pixmap_from_argb(
                value::int32(width)?,
                value::int32(height)?,
                &value::bytes(data)?,
            );
            if pixmap.is_none() {
                log::debug!("a tray icon pixmap is malformed; skipped");
            }
            pixmap.map(Rc::new)
        })
        .collect()
}

/// The raw `ToolTip` (`(sa(iiay)ss)`).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct RawToolTip {
    icon_name: String,
    icon_pixmaps: Vec<Rc<Pixmap>>,
    title: String,
    text: String,
}

/// What the tray keeps of an item's properties, parsed.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct ItemData {
    category: TrayCategory,
    id: String,
    title: String,
    status: TrayStatus,
    window_id: i32,
    icon_theme_path: String,
    menu: Option<String>,
    item_is_menu: bool,
    icon_name: String,
    icon_pixmaps: Vec<Rc<Pixmap>>,
    overlay_name: String,
    overlay_pixmaps: Vec<Rc<Pixmap>>,
    attention_name: String,
    attention_pixmaps: Vec<Rc<Pixmap>>,
    attention_movie_name: String,
    tooltip: RawToolTip,
}

fn status_from(text: &str) -> TrayStatus {
    match text {
        "Passive" => TrayStatus::Passive,
        "NeedsAttention" => TrayStatus::NeedsAttention,
        _ => TrayStatus::Active,
    }
}

impl ItemData {
    /// Sets the parsed form of one property; `None` (the property is gone)
    /// resets it to the default.
    fn apply(&mut self, name: &str, value: Option<&Value<'_>>) {
        let text = || value.and_then(value::string).unwrap_or_default();
        let pixmaps = || value.map(pixmaps_from).unwrap_or_default();
        match name {
            "Category" => {
                self.category = match text().as_str() {
                    "" | "ApplicationStatus" => TrayCategory::ApplicationStatus,
                    "Communications" => TrayCategory::Communications,
                    "SystemServices" => TrayCategory::SystemServices,
                    "Hardware" => TrayCategory::Hardware,
                    other => TrayCategory::Other(other.to_owned()),
                }
            }
            "Id" => self.id = text(),
            "Title" => self.title = text(),
            "Status" => self.status = status_from(&text()),
            "WindowId" => self.window_id = value.and_then(value::int32).unwrap_or(0),
            "IconThemePath" => self.icon_theme_path = text(),
            "Menu" => {
                self.menu = value
                    .and_then(value::string)
                    .filter(|path| !path.is_empty())
            }
            "ItemIsMenu" => self.item_is_menu = value.and_then(value::boolean).unwrap_or(false),
            "IconName" => self.icon_name = text(),
            "IconPixmap" => self.icon_pixmaps = pixmaps(),
            "OverlayIconName" => self.overlay_name = text(),
            "OverlayIconPixmap" => self.overlay_pixmaps = pixmaps(),
            "AttentionIconName" => self.attention_name = text(),
            "AttentionIconPixmap" => self.attention_pixmaps = pixmaps(),
            "AttentionMovieName" => self.attention_movie_name = text(),
            "ToolTip" => {
                self.tooltip = value
                    .and_then(value::fields)
                    .and_then(|fields| {
                        let [icon_name, icon_pixmaps, title, text] = fields else {
                            return None;
                        };
                        Some(RawToolTip {
                            icon_name: value::string(icon_name)?,
                            icon_pixmaps: pixmaps_from(icon_pixmaps),
                            title: value::string(title)?,
                            text: value::string(text)?,
                        })
                    })
                    .unwrap_or_default();
            }
            _ => {}
        }
    }

    fn icon(&self, name: &str, pixmaps: &[Rc<Pixmap>]) -> TrayIcon {
        TrayIcon {
            name: name.to_owned(),
            pixmaps: pixmaps.to_vec(),
            theme_path: self.icon_theme_path.clone(),
        }
    }
}

/// An item's bus name and object path from the id the watcher announces
/// (`"<bus name><object path>"`; a bare bus name is the default path).
fn parse_item_id(id: &str) -> Option<(String, String)> {
    let (bus_name, path) = match id.find('/') {
        Some(index) => (&id[..index], &id[index..]),
        None => (id, ITEM_PATH),
    };
    zbus::names::BusName::try_from(bus_name).ok()?;
    hypertk_dbus::zvariant::ObjectPath::try_from(path).ok()?;
    Some((bus_name.to_owned(), path.to_owned()))
}

// ---------------------------------------------------------------------------
// Items.

struct ItemInner {
    bus: Bus,
    service: String,
    bus_name: String,
    path: String,
    tray: Weak<TrayInner>,
    cache: PropertyCache,
    cache_subscription: RefCell<Option<Subscription>>,
    signals: RefCell<Option<SignalWatch>>,
    /// The cache's values as last read.
    raw: RefCell<BTreeMap<String, OwnedValue>>,
    data: RefCell<ItemData>,
    menu: RefCell<Option<(String, DbusMenu)>>,
    callbacks: Rc<Callbacks<[String]>>,
    /// The properties loaded; the item is listed.
    ready: Cell<bool>,
    refreshing: Cell<bool>,
    refresh_again: Cell<bool>,
    tasks: RefCell<Vec<Task<()>>>,
}

impl ItemInner {
    fn new(bus: &Bus, tray: Weak<TrayInner>, id: &str) -> Result<Rc<ItemInner>, Error> {
        let (bus_name, path) =
            parse_item_id(id).ok_or_else(|| Error::InvalidName(format!("the item id {id:?}")))?;
        let cache = PropertyCache::new(bus, &bus_name, &path, ITEM_INTERFACE)?;
        let item = Rc::new(ItemInner {
            bus: bus.clone(),
            service: id.to_owned(),
            bus_name,
            path,
            tray,
            cache,
            cache_subscription: RefCell::new(None),
            signals: RefCell::new(None),
            raw: RefCell::new(BTreeMap::new()),
            data: RefCell::new(ItemData::default()),
            menu: RefCell::new(None),
            callbacks: Callbacks::new(),
            ready: Cell::new(false),
            refreshing: Cell::new(false),
            refresh_again: Cell::new(false),
            tasks: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&item);
        let subscription = item.cache.subscribe(move |_| {
            if let Some(item) = weak.upgrade() {
                item.cache_changed();
            }
        });
        *item.cache_subscription.borrow_mut() = Some(subscription);
        let task = spawn_local(ItemInner::load(Rc::downgrade(&item)));
        item.tasks.borrow_mut().push(task);
        Ok(item)
    }

    /// Rules first, then the properties; the item becomes ready when they
    /// loaded, and is dropped when they cannot be read.
    async fn load(weak: Weak<ItemInner>) {
        let Some(item) = weak.upgrade() else { return };
        let bus = item.bus.clone();
        let rule = match signal_rule(Some(&item.bus_name), Some(&item.path), ITEM_INTERFACE, None) {
            Ok(rule) => rule,
            Err(error) => {
                log::debug!("tray item rule: {error}");
                return;
            }
        };
        let handler = weak.clone();
        let watch = SignalWatch::new(&bus, rule, move |message| {
            if let Some(item) = handler.upgrade() {
                item.signal(message);
            }
        })
        .await;
        match watch {
            Ok(watch) => *item.signals.borrow_mut() = Some(watch),
            Err(error) => log::debug!("watching a tray item failed: {error}"),
        }
        let cache = item.cache.clone();
        let tray = item.tray.clone();
        let service = item.service.clone();
        drop(item);
        let loaded = cache.refresh().await;
        let Some(item) = weak.upgrade() else { return };
        match loaded {
            Ok(()) => {
                item.sync();
                item.ready.set(true);
                if let Some(tray) = tray.upgrade() {
                    tray.item_ready(&item);
                }
            }
            Err(error) => {
                log::debug!("the tray item {service} cannot be read, dropped: {error}");
                if let Some(tray) = tray.upgrade() {
                    tray.remove_item(&service);
                }
            }
        }
    }

    /// Brings the parsed data up to date with the cache; the names of the
    /// properties whose parsed value changed.
    fn sync(&self) -> Vec<String> {
        let mut changed = Vec::new();
        for name in ITEM_PROPERTIES {
            let new = self.cache.get(name);
            {
                let mut raw = self.raw.borrow_mut();
                if raw.get(name) == new.as_ref() {
                    continue;
                }
                match &new {
                    Some(value) => {
                        if let Ok(copy) = value.try_clone() {
                            raw.insert(name.to_owned(), copy);
                        }
                    }
                    None => {
                        raw.remove(name);
                    }
                }
            }
            let mut data = self.data.borrow_mut();
            let before = data.clone();
            data.apply(name, new.as_deref());
            if *data != before {
                changed.push(name.to_owned());
                if name == "Menu" {
                    // The menu may be another one now.
                    self.menu.borrow_mut().take();
                }
            }
        }
        changed
    }

    fn cache_changed(self: &Rc<Self>) {
        if !self.cache.is_loaded() {
            return;
        }
        let changed = self.sync();
        self.notify(changed);
    }

    /// Reports changed properties of a listed item.
    fn notify(self: &Rc<Self>, changed: Vec<String>) {
        if changed.is_empty() || !self.ready.get() {
            return;
        }
        self.callbacks.emit(&changed);
        if let Some(tray) = self.tray.upgrade() {
            tray.callbacks.emit(&TrayChange::Changed(TrayItem {
                inner: self.clone(),
            }));
        }
    }

    /// A signal of the item's interface.
    fn signal(self: &Rc<Self>, message: &zbus::Message) {
        let header = message.header();
        match header.member().map(|member| member.as_str()) {
            Some("NewStatus") => {
                // The argument is the new status; applying it needs no
                // round trip.
                let Ok(status) = message.body().deserialize::<String>() else {
                    return;
                };
                let status = status_from(&status);
                let changed = {
                    let mut data = self.data.borrow_mut();
                    let differs = data.status != status;
                    data.status = status;
                    differs
                };
                if changed {
                    self.notify(vec!["Status".to_owned()]);
                }
            }
            Some(
                "NewTitle" | "NewIcon" | "NewAttentionIcon" | "NewOverlayIcon" | "NewToolTip"
                | "NewMenu" | "NewIconThemePath",
            ) => self.request_refresh(),
            _ => {}
        }
    }

    /// Reads the properties again; signals in a burst share one read in
    /// flight and one more.
    fn request_refresh(self: &Rc<Self>) {
        if self.refreshing.replace(true) {
            self.refresh_again.set(true);
            return;
        }
        let weak = Rc::downgrade(self);
        let task = spawn_local(async move {
            loop {
                let Some(item) = weak.upgrade() else { return };
                item.refresh_again.set(false);
                let cache = item.cache.clone();
                drop(item);
                if let Err(error) = cache.refresh().await {
                    log::debug!("reading a tray item's properties failed: {error}");
                }
                let Some(item) = weak.upgrade() else { return };
                if !item.refresh_again.get() {
                    item.refreshing.set(false);
                    return;
                }
            }
        });
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    /// Ends the item's work (it left the tray).
    fn stop(&self) {
        self.ready.set(false);
        self.tasks.borrow_mut().clear();
        self.signals.borrow_mut().take();
        self.cache_subscription.borrow_mut().take();
        self.menu.borrow_mut().take();
    }

    /// Calls a method of the item's interface.
    async fn call<B>(&self, method: &str, body: &B) -> Result<(), Error>
    where
        B: hypertk_dbus::zbus::export::serde::Serialize + hypertk_dbus::zvariant::DynamicType,
    {
        self.bus
            .call(&self.bus_name, &self.path, ITEM_INTERFACE, method, body)
            .await
            .map(|_| ())
    }

    /// Like [`call`](Self::call), but a peer without the method is no
    /// failure (`ContextMenu`, `Scroll` and `ProvideXdgActivationToken` are
    /// optional).
    async fn call_optional<B>(&self, method: &str, body: &B) -> Result<(), Error>
    where
        B: hypertk_dbus::zbus::export::serde::Serialize + hypertk_dbus::zvariant::DynamicType,
    {
        match self.call(method, body).await {
            Err(error) if error.is_unknown() => {
                log::debug!("{} has no {method}", self.service);
                Ok(())
            }
            other => other,
        }
    }
}

/// One tray item. A handle: clones are the same item. `!Send`.
#[derive(Clone)]
pub struct TrayItem {
    inner: Rc<ItemInner>,
}

impl PartialEq for TrayItem {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for TrayItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let data = self.inner.data.borrow();
        f.debug_struct("TrayItem")
            .field("service", &self.inner.service)
            .field("id", &data.id)
            .field("title", &data.title)
            .field("status", &data.status)
            .finish_non_exhaustive()
    }
}

impl TrayItem {
    /// The registered id (`"<bus name><object path>"`).
    pub fn service(&self) -> String {
        self.inner.service.clone()
    }

    /// The bus name.
    pub fn bus_name(&self) -> String {
        self.inner.bus_name.clone()
    }

    /// The object path.
    pub fn object_path(&self) -> String {
        self.inner.path.clone()
    }

    /// `Id`.
    pub fn id(&self) -> String {
        self.inner.data.borrow().id.clone()
    }

    /// `Category`.
    pub fn category(&self) -> TrayCategory {
        self.inner.data.borrow().category.clone()
    }

    /// `Status`.
    pub fn status(&self) -> TrayStatus {
        self.inner.data.borrow().status
    }

    /// `Title`.
    pub fn title(&self) -> String {
        self.inner.data.borrow().title.clone()
    }

    /// `WindowId` (0: none).
    pub fn window_id(&self) -> i32 {
        self.inner.data.borrow().window_id
    }

    /// What to show (module docs).
    pub fn icon(&self) -> TrayIcon {
        let data = self.inner.data.borrow();
        let attention = data.icon(&data.attention_name, &data.attention_pixmaps);
        if data.status == TrayStatus::NeedsAttention && !attention.is_empty() {
            attention
        } else {
            data.icon(&data.icon_name, &data.icon_pixmaps)
        }
    }

    /// `IconName` and `IconPixmap`.
    pub fn normal_icon(&self) -> TrayIcon {
        let data = self.inner.data.borrow();
        data.icon(&data.icon_name, &data.icon_pixmaps)
    }

    /// `AttentionIconName` and `AttentionIconPixmap`.
    pub fn attention_icon(&self) -> TrayIcon {
        let data = self.inner.data.borrow();
        data.icon(&data.attention_name, &data.attention_pixmaps)
    }

    /// `OverlayIconName` and `OverlayIconPixmap`.
    pub fn overlay_icon(&self) -> TrayIcon {
        let data = self.inner.data.borrow();
        data.icon(&data.overlay_name, &data.overlay_pixmaps)
    }

    /// `AttentionMovieName`.
    pub fn attention_movie_name(&self) -> String {
        self.inner.data.borrow().attention_movie_name.clone()
    }

    /// `ToolTip`.
    pub fn tooltip(&self) -> ToolTip {
        let data = self.inner.data.borrow();
        ToolTip {
            icon: data.icon(&data.tooltip.icon_name, &data.tooltip.icon_pixmaps),
            title: data.tooltip.title.clone(),
            text: data.tooltip.text.clone(),
        }
    }

    /// `ItemIsMenu`: the item only shows a menu (any click opens it).
    pub fn item_is_menu(&self) -> bool {
        self.inner.data.borrow().item_is_menu
    }

    /// Whether it has a `Menu` (a path other than `/` and than
    /// libappindicator's `/NO_DBUSMENU`).
    pub fn has_menu(&self) -> bool {
        self.inner
            .data
            .borrow()
            .menu
            .as_deref()
            .is_some_and(|path| path != "/" && path != "/NO_DBUSMENU")
    }

    /// The item's DBusMenu (created on first use, shared afterwards).
    pub fn menu(&self) -> Option<DbusMenu> {
        if !self.has_menu() {
            return None;
        }
        let path = self.inner.data.borrow().menu.clone()?;
        let mut slot = self.inner.menu.borrow_mut();
        if let Some((current, menu)) = slot.as_ref()
            && *current == path
        {
            return Some(menu.clone());
        }
        match DbusMenu::new(&self.inner.bus, &self.inner.bus_name, &path) {
            Ok(menu) => {
                *slot = Some((path, menu.clone()));
                Some(menu)
            }
            Err(error) => {
                log::debug!(
                    "the menu of {} cannot be followed: {error}",
                    self.inner.service
                );
                None
            }
        }
    }

    /// `Activate(x, y)` (screen coordinates; 0, 0 when unknown).
    pub async fn activate(&self, x: i32, y: i32) -> Result<(), Error> {
        self.inner.call("Activate", &(x, y)).await
    }

    /// `SecondaryActivate(x, y)`.
    pub async fn secondary_activate(&self, x: i32, y: i32) -> Result<(), Error> {
        self.inner.call("SecondaryActivate", &(x, y)).await
    }

    /// `ContextMenu(x, y)` (for items without a DBusMenu).
    pub async fn context_menu(&self, x: i32, y: i32) -> Result<(), Error> {
        self.inner.call_optional("ContextMenu", &(x, y)).await
    }

    /// `Scroll(delta, "vertical" | "horizontal")`.
    pub async fn scroll(&self, delta: i32, horizontal: bool) -> Result<(), Error> {
        let orientation = if horizontal { "horizontal" } else { "vertical" };
        self.inner
            .call_optional("Scroll", &(delta, orientation))
            .await
    }

    /// `ProvideXdgActivationToken(token)` (KDE); an unknown method is
    /// ignored.
    pub async fn provide_activation_token(&self, token: &str) -> Result<(), Error> {
        self.inner
            .call_optional("ProvideXdgActivationToken", &(token,))
            .await
    }

    /// Calls `callback` with the names of the properties that changed.
    pub fn subscribe(&self, callback: impl FnMut(&[String]) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

/// How the tray starts.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TrayOptions {
    /// Do not serve a watcher even when none runs (a host only).
    pub host_only: bool,
}

/// What changed in the tray.
#[derive(Clone, Debug, PartialEq)]
pub enum TrayChange {
    /// An item appeared.
    Added(TrayItem),
    /// An item went away.
    Removed(TrayItem),
    /// An item's properties changed.
    Changed(TrayItem),
    /// This process started or stopped serving the watcher.
    Watcher(bool),
}

// ---------------------------------------------------------------------------
// The watcher this process serves.

/// What the served watcher forwards to the main thread.
enum Request {
    RegisterItem {
        sender: String,
        service: String,
        reply: Reply<Result<(), String>>,
    },
    RegisterHost {
        service: String,
        reply: Reply<Result<(), String>>,
    },
}

/// The served `org.kde.StatusNotifierWatcher`.
struct WatcherInterface {
    forward: Forwarder<Request>,
    /// The snapshot the properties read.
    items: Vec<String>,
    host_registered: bool,
}

fn sender_of(header: &Header<'_>) -> String {
    header
        .sender()
        .map(|name| name.to_string())
        .unwrap_or_default()
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl WatcherInterface {
    async fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = sender_of(&header);
        drop(header);
        self.forward
            .call(|reply| Request::RegisterItem {
                sender,
                service,
                reply,
            })
            .await?
            .map_err(zbus::fdo::Error::InvalidArgs)
    }

    async fn register_status_notifier_host(&self, service: String) -> zbus::fdo::Result<()> {
        self.forward
            .call(|reply| Request::RegisterHost { service, reply })
            .await?
            .map_err(zbus::fdo::Error::InvalidArgs)
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.host_registered
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// A change of the served watcher to publish, in order.
enum Publish {
    ItemRegistered(String),
    ItemUnregistered(String),
    HostRegistered,
    HostUnregistered,
}

/// An item or host registered with the watcher this process serves, and
/// the rule that tells when its owner leaves the bus.
struct Registered {
    name: String,
    _left: SignalWatch,
}

/// The owner of `name` now (`None`: nobody).
async fn name_owner(bus: &Bus, name: &str) -> Result<Option<String>, Error> {
    let reply = bus
        .call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            &(name,),
        )
        .await;
    match reply {
        Ok(message) => Ok(Some(message.body().deserialize::<String>()?)),
        Err(error) if error.is_no_owner() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Calls `on_left` when `name` loses its owner. The rule is added before
/// the owner is asked for, so a name that is gone by now is not missed:
/// `Ok(None)` for a name without an owner.
async fn watch_owner(
    bus: &Bus,
    name: &str,
    mut on_left: impl FnMut() + 'static,
) -> Result<Option<SignalWatch>, Error> {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender("org.freedesktop.DBus")?
        .path("/org/freedesktop/DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, name.to_owned())?
        .build()
        .to_owned();
    let watch = SignalWatch::new(bus, rule, move |message| {
        if let Ok((_, _, new_owner)) = message.body().deserialize::<(String, String, String)>()
            && new_owner.is_empty()
        {
            on_left();
        }
    })
    .await?;
    Ok(name_owner(bus, name).await?.map(|_| watch))
}

/// Which watcher the tray uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// None yet (a host only, no watcher on the bus).
    Absent,
    /// This process serves it.
    Own,
    /// Another process does.
    Foreign,
}

/// The watcher of another process the tray follows.
struct Foreign {
    owner: String,
    cache: PropertyCache,
    _cache_subscription: Subscription,
    _signals: Vec<SignalWatch>,
}

/// Wakes the task that follows the watcher's name.
#[derive(Default)]
struct Kick {
    pending: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Kick {
    fn kick(&self) {
        self.pending.set(true);
        let waker = self.waker.borrow_mut().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn wait(&self) {
        poll_fn(|cx| {
            if self.pending.replace(false) {
                Poll::Ready(())
            } else {
                *self.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }
}

/// Makes the names of the hosts of this process unique.
static HOSTS: AtomicU32 = AtomicU32::new(1);

struct TrayInner {
    bus: Bus,
    options: TrayOptions,
    callbacks: Rc<Callbacks<TrayChange>>,
    /// The items, in registration order.
    items: RefCell<Vec<Rc<ItemInner>>>,
    mode: Cell<Mode>,
    /// The watcher this process serves (not with `host_only`).
    served: RefCell<Option<Served<WatcherInterface>>>,
    emitter: RefCell<Option<SignalEmitter<'static>>>,
    watcher_name: RefCell<Option<OwnedName>>,
    /// The items and hosts registered with the served watcher.
    registered_items: RefCell<Vec<Registered>>,
    registered_hosts: RefCell<Vec<Registered>>,
    foreign: RefCell<Option<Foreign>>,
    host_service: String,
    host_name: RefCell<Option<OwnedName>>,
    name_watch: RefCell<Option<(NameWatch, Subscription)>>,
    kick: Rc<Kick>,
    /// Registrations, one after the other (their order is the list's).
    registrar: Serial,
    /// The changes of the served watcher, in order.
    publisher: Serial,
    _registration: Registration,
    tasks: RefCell<Vec<Task<()>>>,
}

impl TrayInner {
    fn spawn(&self, future: impl std::future::Future<Output = ()> + 'static) {
        let task = spawn_local(future);
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    // The tray's items.

    /// Lists a registered item (once); it appears when its properties load.
    fn add_item(self: &Rc<Self>, id: &str) {
        if self.items.borrow().iter().any(|item| item.service == id) {
            return;
        }
        match ItemInner::new(&self.bus, Rc::downgrade(self), id) {
            Ok(item) => self.items.borrow_mut().push(item),
            Err(error) => log::debug!("the tray item {id:?} is refused: {error}"),
        }
    }

    fn item_ready(self: &Rc<Self>, item: &Rc<ItemInner>) {
        if !self
            .items
            .borrow()
            .iter()
            .any(|other| Rc::ptr_eq(other, item))
        {
            return;
        }
        self.callbacks.emit(&TrayChange::Added(TrayItem {
            inner: item.clone(),
        }));
    }

    /// Drops an item; false when it was not listed.
    fn remove_item(&self, id: &str) -> bool {
        let removed = {
            let mut items = self.items.borrow_mut();
            items
                .iter()
                .position(|item| item.service == id)
                .map(|index| items.remove(index))
        };
        let Some(item) = removed else {
            return false;
        };
        let was_listed = item.ready.get();
        item.stop();
        if was_listed {
            self.callbacks
                .emit(&TrayChange::Removed(TrayItem { inner: item }));
        }
        true
    }

    fn clear_items(&self) {
        let ids: Vec<String> = self
            .items
            .borrow()
            .iter()
            .map(|item| item.service.clone())
            .collect();
        for id in ids {
            self.remove_item(&id);
        }
    }

    // The watcher this process serves.

    fn handle(self: &Rc<Self>, request: Request) {
        let weak = Rc::downgrade(self);
        self.registrar.push(async move {
            let Some(tray) = weak.upgrade() else { return };
            match request {
                Request::RegisterItem {
                    sender,
                    service,
                    reply,
                } => reply.send(tray.register_item(&sender, &service).await),
                Request::RegisterHost { service, reply } => {
                    reply.send(tray.register_host(&service).await)
                }
            }
        });
    }

    /// `RegisterStatusNotifierItem(service)`: the item's id is the bus name
    /// and the object path (module docs).
    async fn register_item(self: &Rc<Self>, sender: &str, service: &str) -> Result<(), String> {
        if self.mode.get() != Mode::Own {
            return Err("this process is not the watcher".to_owned());
        }
        let (bus_name, path) = if service.starts_with('/') {
            (sender.to_owned(), service.to_owned())
        } else if service.contains('/') {
            let (name, path) = service.split_at(service.find('/').unwrap_or(0));
            (name.to_owned(), path.to_owned())
        } else {
            (service.to_owned(), ITEM_PATH.to_owned())
        };
        let id = format!("{bus_name}{path}");
        if parse_item_id(&id).is_none() || bus_name.is_empty() {
            return Err(format!(
                "{service:?} is neither a bus name nor an object path"
            ));
        }
        if self
            .registered_items
            .borrow()
            .iter()
            .any(|item| item.name == id)
        {
            // Known to the watcher; the tray lists it again when it was
            // dropped because its properties could not be read.
            self.add_item(&id);
            return Ok(());
        }
        let weak = Rc::downgrade(self);
        let left_id = id.clone();
        let watch = watch_owner(&self.bus, &bus_name, move || {
            if let Some(tray) = weak.upgrade() {
                tray.unregister_item(&left_id);
            }
        })
        .await
        .map_err(|error| error.to_string())?;
        let Some(watch) = watch else {
            return Err(format!("{bus_name} is not on the bus"));
        };
        if self.mode.get() != Mode::Own
            || self
                .registered_items
                .borrow()
                .iter()
                .any(|item| item.name == id)
        {
            return Ok(());
        }
        self.registered_items.borrow_mut().push(Registered {
            name: id.clone(),
            _left: watch,
        });
        self.publish(Publish::ItemRegistered(id.clone()));
        self.add_item(&id);
        Ok(())
    }

    /// The owner of an item left the bus.
    fn unregister_item(self: &Rc<Self>, id: &str) {
        let removed = {
            let mut items = self.registered_items.borrow_mut();
            items
                .iter()
                .position(|item| item.name == id)
                .map(|index| items.remove(index))
        };
        if removed.is_none() {
            return;
        }
        self.publish(Publish::ItemUnregistered(id.to_owned()));
        self.remove_item(id);
    }

    /// `RegisterStatusNotifierHost(service)`.
    async fn register_host(self: &Rc<Self>, service: &str) -> Result<(), String> {
        if self.mode.get() != Mode::Own {
            return Err("this process is not the watcher".to_owned());
        }
        if zbus::names::BusName::try_from(service).is_err() {
            return Err(format!("{service:?} is not a bus name"));
        }
        if self
            .registered_hosts
            .borrow()
            .iter()
            .any(|host| host.name == service)
        {
            return Ok(());
        }
        let weak = Rc::downgrade(self);
        let left_name = service.to_owned();
        let watch = watch_owner(&self.bus, service, move || {
            if let Some(tray) = weak.upgrade() {
                tray.unregister_host(&left_name);
            }
        })
        .await
        .map_err(|error| error.to_string())?;
        let Some(watch) = watch else {
            return Err(format!("{service} is not on the bus"));
        };
        if self.mode.get() != Mode::Own
            || self
                .registered_hosts
                .borrow()
                .iter()
                .any(|host| host.name == service)
        {
            return Ok(());
        }
        self.registered_hosts.borrow_mut().push(Registered {
            name: service.to_owned(),
            _left: watch,
        });
        self.publish(Publish::HostRegistered);
        Ok(())
    }

    fn unregister_host(&self, name: &str) {
        let removed = {
            let mut hosts = self.registered_hosts.borrow_mut();
            hosts
                .iter()
                .position(|host| host.name == name)
                .map(|index| hosts.remove(index))
        };
        if removed.is_some() {
            self.publish(Publish::HostUnregistered);
        }
    }

    /// Updates the served properties and emits what changed, behind the
    /// changes before it.
    fn publish(&self, change: Publish) {
        let Some(emitter) = self.emitter.borrow().clone() else {
            return;
        };
        let items: Vec<String> = self
            .registered_items
            .borrow()
            .iter()
            .map(|item| item.name.clone())
            .collect();
        let host_registered = !self.registered_hosts.borrow().is_empty();
        let bus = self.bus.clone();
        self.publisher.push(async move {
            let reference = match bus
                .connection()
                .object_server()
                .interface::<_, WatcherInterface>(WATCHER_PATH)
                .await
            {
                Ok(reference) => reference,
                Err(error) => {
                    log::debug!("the watcher interface is gone: {error}");
                    return;
                }
            };
            let (items_changed, host_changed) = {
                let mut interface = reference.get_mut().await;
                let changed = (
                    interface.items != items,
                    interface.host_registered != host_registered,
                );
                interface.items = items;
                interface.host_registered = host_registered;
                changed
            };
            let interface = reference.get().await;
            let mut result = Ok(());
            if items_changed {
                result = result.and(
                    interface
                        .registered_status_notifier_items_changed(&emitter)
                        .await,
                );
            }
            if host_changed {
                result = result.and(
                    interface
                        .is_status_notifier_host_registered_changed(&emitter)
                        .await,
                );
            }
            result = result.and(match &change {
                Publish::ItemRegistered(id) => {
                    WatcherInterface::status_notifier_item_registered(&emitter, id).await
                }
                Publish::ItemUnregistered(id) => {
                    WatcherInterface::status_notifier_item_unregistered(&emitter, id).await
                }
                Publish::HostRegistered => {
                    WatcherInterface::status_notifier_host_registered(&emitter).await
                }
                Publish::HostUnregistered => {
                    WatcherInterface::status_notifier_host_unregistered(&emitter).await
                }
            });
            if let Err(error) = result {
                log::debug!("announcing a watcher change failed: {error}");
            }
        });
    }

    // Which watcher is in use.

    /// Requests the watcher's name; true when this process serves the
    /// watcher now.
    async fn acquire(self: &Rc<Self>) -> bool {
        let name = OwnedName::request(
            &self.bus,
            WATCHER_NAME,
            NameFlags {
                do_not_queue: true,
                ..NameFlags::default()
            },
        )
        .await;
        match name {
            Ok(name) if name.is_owner() => {
                *self.watcher_name.borrow_mut() = Some(name);
                self.mode.set(Mode::Own);
                self.callbacks.emit(&TrayChange::Watcher(true));
                let host = self.host_service.clone();
                if let Err(error) = self.register_host(&host).await {
                    log::warn!("the tray's host cannot register with its watcher: {error}");
                }
                true
            }
            Ok(_) => false,
            Err(error) => {
                log::warn!("requesting {WATCHER_NAME} failed: {error}");
                false
            }
        }
    }

    /// Follows the watcher `owner` (module docs): its signals first, then
    /// its items, then this host registers.
    async fn follow(self: &Rc<Self>, owner: String) {
        self.mode.set(Mode::Foreign);
        let mut signals = Vec::new();
        for member in [
            "StatusNotifierItemRegistered",
            "StatusNotifierItemUnregistered",
        ] {
            let rule = match signal_rule(
                Some(&owner),
                Some(WATCHER_PATH),
                WATCHER_INTERFACE,
                Some(member),
            ) {
                Ok(rule) => rule,
                Err(error) => {
                    log::warn!("watcher signal rule: {error}");
                    return;
                }
            };
            let weak = Rc::downgrade(self);
            let watch = SignalWatch::new(&self.bus, rule, move |message| {
                let Some(tray) = weak.upgrade() else { return };
                let Ok(id) = message.body().deserialize::<String>() else {
                    return;
                };
                let registered = message
                    .header()
                    .member()
                    .is_some_and(|member| member.as_str() == "StatusNotifierItemRegistered");
                if registered {
                    tray.add_item(&id);
                } else {
                    tray.remove_item(&id);
                }
            })
            .await;
            match watch {
                Ok(watch) => signals.push(watch),
                Err(error) => {
                    log::warn!("watching the watcher failed: {error}");
                    return;
                }
            }
        }
        let cache = match PropertyCache::new(&self.bus, &owner, WATCHER_PATH, WATCHER_INTERFACE) {
            Ok(cache) => cache,
            Err(error) => {
                log::warn!("reading the watcher failed: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        let subscription = cache.subscribe(move |_| {
            if let Some(tray) = weak.upgrade() {
                tray.sync_foreign_items();
            }
        });
        *self.foreign.borrow_mut() = Some(Foreign {
            owner,
            cache: cache.clone(),
            _cache_subscription: subscription,
            _signals: signals,
        });
        if let Err(error) = cache.refresh().await {
            log::debug!("reading the watcher's items failed: {error}");
        }
        let host = self.host_service.clone();
        let registered = self
            .bus
            .call(
                WATCHER_NAME,
                WATCHER_PATH,
                WATCHER_INTERFACE,
                "RegisterStatusNotifierHost",
                &(host.as_str(),),
            )
            .await;
        if let Err(error) = registered {
            log::debug!("the tray's host cannot register with the watcher: {error}");
        }
    }

    /// The foreign watcher's list of items, as far as it is known; items
    /// leave through `StatusNotifierItemUnregistered`.
    fn sync_foreign_items(self: &Rc<Self>) {
        let ids = self
            .foreign
            .borrow()
            .as_ref()
            .and_then(|foreign| {
                foreign
                    .cache
                    .get_as::<Vec<String>>("RegisteredStatusNotifierItems")
            })
            .unwrap_or_default();
        for id in ids {
            self.add_item(&id);
        }
    }

    /// The foreign watcher left: its items go with it.
    fn forget_foreign(&self) {
        self.foreign.borrow_mut().take();
        self.mode.set(Mode::Absent);
        self.clear_items();
    }

    /// Brings the tray in line with the owner of the watcher's name.
    async fn reconcile(self: &Rc<Self>) {
        let owner = self
            .name_watch
            .borrow()
            .as_ref()
            .and_then(|(watch, _)| watch.owner());
        let me = self.bus.unique_name();
        if owner.is_some() && owner == me {
            return;
        }
        match (self.mode.get(), owner) {
            (Mode::Own, _) => {}
            (Mode::Foreign, Some(owner)) => {
                let same = self
                    .foreign
                    .borrow()
                    .as_ref()
                    .is_some_and(|foreign| foreign.owner == owner);
                if !same {
                    self.forget_foreign();
                    self.follow(owner).await;
                }
            }
            (Mode::Foreign, None) => {
                self.forget_foreign();
                if !self.options.host_only {
                    self.acquire().await;
                }
            }
            (Mode::Absent, Some(owner)) => self.follow(owner).await,
            (Mode::Absent, None) => {
                if !self.options.host_only {
                    self.acquire().await;
                }
            }
        }
    }
}

/// The system tray host (and watcher when none runs). Cheap to clone;
/// `!Send`.
#[derive(Clone)]
pub struct SystemTray {
    inner: Rc<TrayInner>,
}

impl fmt::Debug for SystemTray {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemTray")
            .field("mode", &self.inner.mode.get())
            .field("items", &self.inner.items.borrow().len())
            .finish_non_exhaustive()
    }
}

impl SystemTray {
    /// Starts the tray on `session` (module docs).
    pub async fn start(session: &Bus, options: TrayOptions) -> Result<SystemTray, Error> {
        let event_loop = EventLoop::current()
            .ok_or_else(|| Error::Gone("the thread's event loop".to_owned()))?;
        let slot: Rc<RefCell<Weak<TrayInner>>> = Rc::new(RefCell::new(Weak::new()));
        let handler_slot = slot.clone();
        let (forward, registration) = forwarder(&event_loop, move |request: Request| {
            let tray = handler_slot.borrow().upgrade();
            if let Some(tray) = tray {
                tray.handle(request);
            }
        })
        .map_err(|error| Error::Bus(zbus::Error::InputOutput(Arc::new(error))))?;
        let host_service = format!(
            "org.kde.StatusNotifierHost-{}-{}",
            std::process::id(),
            HOSTS.fetch_add(1, Ordering::Relaxed)
        );
        let inner = Rc::new(TrayInner {
            bus: session.clone(),
            options: options.clone(),
            callbacks: Callbacks::new(),
            items: RefCell::new(Vec::new()),
            mode: Cell::new(Mode::Absent),
            served: RefCell::new(None),
            emitter: RefCell::new(None),
            watcher_name: RefCell::new(None),
            registered_items: RefCell::new(Vec::new()),
            registered_hosts: RefCell::new(Vec::new()),
            foreign: RefCell::new(None),
            host_service,
            host_name: RefCell::new(None),
            name_watch: RefCell::new(None),
            kick: Rc::new(Kick::default()),
            registrar: Serial::new(),
            publisher: Serial::new(),
            _registration: registration,
            tasks: RefCell::new(Vec::new()),
        });
        *slot.borrow_mut() = Rc::downgrade(&inner);

        if !options.host_only {
            let served = Served::new(
                session,
                WATCHER_PATH,
                WatcherInterface {
                    forward,
                    items: Vec::new(),
                    host_registered: false,
                },
            )
            .await?;
            *inner.emitter.borrow_mut() = Some(served.emitter().clone());
            *inner.served.borrow_mut() = Some(served);
        }
        let host = OwnedName::request(session, &inner.host_service, NameFlags::default()).await?;
        *inner.host_name.borrow_mut() = Some(host);

        // Which watcher: this process's when the name is free.
        let acquired = !options.host_only && inner.acquire().await;
        if !acquired
            && let Some(owner) = name_owner(session, WATCHER_NAME).await?
            && Some(&owner) != session.unique_name().as_ref()
        {
            inner.follow(owner).await;
        }

        // From now on the owner of the name is followed.
        let watch = NameWatch::new(session, WATCHER_NAME)?;
        let weak_kick = Rc::downgrade(&inner.kick);
        let subscription = watch.subscribe(move |_| {
            if let Some(kick) = weak_kick.upgrade() {
                kick.kick();
            }
        });
        *inner.name_watch.borrow_mut() = Some((watch, subscription));
        let weak = Rc::downgrade(&inner);
        let kick = inner.kick.clone();
        inner.spawn(async move {
            loop {
                kick.wait().await;
                let Some(tray) = weak.upgrade() else { return };
                tray.reconcile().await;
            }
        });
        Ok(SystemTray { inner })
    }

    /// The items, in registration order (QML's `SystemTray.items`).
    pub fn items(&self) -> Vec<TrayItem> {
        self.inner
            .items
            .borrow()
            .iter()
            .filter(|item| item.ready.get())
            .map(|item| TrayItem {
                inner: item.clone(),
            })
            .collect()
    }

    /// Whether this process serves the watcher.
    pub fn is_watcher(&self) -> bool {
        self.inner.mode.get() == Mode::Own
    }

    /// Calls `callback` for each change.
    pub fn subscribe(&self, callback: impl FnMut(&TrayChange) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}
