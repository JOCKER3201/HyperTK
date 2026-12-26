//! HyperTK, no upstream counterpart: the notification server, written from
//! the Desktop Notifications Specification 1.2
//! (`org.freedesktop.Notifications` at `/org/freedesktop/Notifications`).
//! Owner: svc-system-notify.
//!
//! - **Name.** [`NotificationServer::start`] serves the interface (zbus's
//!   object server through `hypertk_dbus::Served`, calls forwarded to the
//!   main thread with a `Forwarder`) and requests the name with an
//!   [`OwnedName`](hypertk_dbus::OwnedName) (`allow_replacement` and
//!   `replace_existing` from [`ServerOptions`], queued otherwise). Another
//!   server owns it: [`ServerState::Waiting`] (queued; nothing is taken from
//!   it), and the name comes when that server leaves
//!   ([`ServerState::Active`]). Replaced while active: back to `Waiting`;
//!   the tracked notifications stay until closed.
//! - **Notify**(app_name, replaces_id, app_icon, summary, body, actions,
//!   hints, expire_timeout) → id. Ids count from 1 (never 0; after
//!   `u32::MAX` they wrap, skipping 0 and ids in use). `replaces_id` naming
//!   a tracked notification replaces it in place (same id, same
//!   [`Notification`] handle, [`NotificationEvent::Replaced`],
//!   [`Notification::generation`] bumped); an unknown one gets a new id.
//!   `actions` pairs (key, label); the key `default` is the default action
//!   (tap), not a button. The server never expires notifications itself
//!   (Quickshell's server does not either; the shell's store decides):
//!   [`Notification::expiry`] carries `expire_timeout` (−1 default, 0
//!   never).
//! - **Hints** (all optional): `urgency` (byte 0, 1, 2; default 1),
//!   `category`, `desktop-entry`, `image-data` (`(iiibiiay)`: width, height,
//!   rowstride, has_alpha, bits_per_sample 8, channels 3 or 4, data; also the
//!   deprecated names `image_data` and `icon_data`), `image-path` (also
//!   `image_path`; a `file://` URI or path, or an icon name), `resident`,
//!   `transient`, `x`, `y`, `sound-file`, `sound-name`, `suppress-sound`,
//!   `action-icons`; every other hint is kept raw. The picture's precedence
//!   (the specification's section "Icons and Images"): `image-data`, then
//!   `image-path`, then the deprecated `icon_data`; `app_icon` is
//!   [`Notification::app_icon`], separate. Pixel data converts to a
//!   premultiplied RGBA8 `hypertk_image::Pixmap` (rows by `rowstride`, RGB
//!   gets alpha 255); malformed image data is ignored with a `log::debug!`.
//! - **Body** markup: the server passes the text as received
//!   ([`Notification::body`]); [`crate::markup`] parses the subset.
//! - **CloseNotification(id)**: closes with [`CloseReason::Closed`]. An id
//!   that is not open answers with an empty D-Bus error (one without
//!   arguments), as the specification 1.2 says ("If the notification no
//!   longer exists, an empty D-BUS Error message is sent back"); it names no
//!   error, so the name is HyperTK's:
//!   `org.freedesktop.Notifications.Error.NotFound`.
//!   `NotificationClosed(id, reason)` is emitted for every close (1
//!   expired, 2 dismissed, 3 closed by the call, 4 undefined).
//! - **Actions.** [`Notification::invoke`] emits `ActivationToken(id,
//!   token)` first when a token is given (1.2), then `ActionInvoked(id,
//!   key)`, then closes the notification with [`CloseReason::Dismissed`]
//!   unless it is resident (Quickshell's behaviour, which the shell relies
//!   on).
//! - **GetCapabilities** from [`Capabilities::to_list`];
//!   **GetServerInformation** from [`ServerInfo`] (spec version `1.2`).
//! - Signals are emitted on the loop's executor in the order the calls
//!   happened.

mod support;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hypertk_core::{EventLoop, Registration, Subscription};
use hypertk_dbus::zvariant::{OwnedValue, Value};
use hypertk_dbus::{
    Bus, Error, Forwarder, NameFlags, NameState, OwnedName, Reply, Served, forwarder,
};
use hypertk_image::Pixmap;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

pub(crate) use support::{Callbacks, Serial, value};

/// The bus name.
pub const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
/// The object path.
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// What `GetCapabilities` reports (the specification's names).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Capabilities {
    /// `body`.
    pub body: bool,
    /// `body-markup`.
    pub body_markup: bool,
    /// `body-hyperlinks`.
    pub body_hyperlinks: bool,
    /// `body-images`.
    pub body_images: bool,
    /// `actions`.
    pub actions: bool,
    /// `action-icons`.
    pub action_icons: bool,
    /// `icon-static`.
    pub icon_static: bool,
    /// `icon-multi`.
    pub icon_multi: bool,
    /// `persistence`.
    pub persistence: bool,
    /// `sound`.
    pub sound: bool,
    /// Other capabilities, as written (`x-vendor-...`, `inline-reply`).
    pub extra: Vec<String>,
}

impl Default for Capabilities {
    /// What the QML shell's server announces: body, markup, hyperlinks,
    /// actions, persistence (no body images, no action icons).
    fn default() -> Capabilities {
        Capabilities {
            body: true,
            body_markup: true,
            body_hyperlinks: true,
            body_images: false,
            actions: true,
            action_icons: false,
            icon_static: false,
            icon_multi: false,
            persistence: true,
            sound: false,
            extra: Vec::new(),
        }
    }
}

impl Capabilities {
    /// The list `GetCapabilities` returns, in the order of the fields.
    pub fn to_list(&self) -> Vec<String> {
        let flags = [
            (self.body, "body"),
            (self.body_markup, "body-markup"),
            (self.body_hyperlinks, "body-hyperlinks"),
            (self.body_images, "body-images"),
            (self.actions, "actions"),
            (self.action_icons, "action-icons"),
            (self.icon_static, "icon-static"),
            (self.icon_multi, "icon-multi"),
            (self.persistence, "persistence"),
            (self.sound, "sound"),
        ];
        flags
            .into_iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, name)| name.to_owned())
            .chain(self.extra.iter().cloned())
            .collect()
    }
}

/// What `GetServerInformation` returns.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerInfo {
    /// `name`.
    pub name: String,
    /// `vendor`.
    pub vendor: String,
    /// `version`.
    pub version: String,
    /// `spec_version` (`1.2`).
    pub spec_version: String,
}

/// How the server starts.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerOptions {
    /// `GetServerInformation`.
    pub info: ServerInfo,
    /// `GetCapabilities`.
    pub capabilities: Capabilities,
    /// Let another server take the name over.
    pub allow_replacement: bool,
    /// Take the name from a server that allows replacement.
    pub replace_existing: bool,
}

/// Where the server stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ServerState {
    /// It owns the name and serves notifications.
    Active,
    /// Another server owns the name; this one waits in the queue.
    Waiting,
    /// Stopped ([`NotificationServer::stop`]).
    Stopped,
}

/// `urgency`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub enum Urgency {
    /// 0.
    Low,
    /// 1.
    #[default]
    Normal,
    /// 2.
    Critical,
}

/// Why a notification closed (`NotificationClosed`'s reason).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CloseReason {
    /// 1: it expired.
    Expired,
    /// 2: the user dismissed it.
    Dismissed,
    /// 3: `CloseNotification`.
    Closed,
    /// 4: undefined.
    Undefined,
}

impl CloseReason {
    /// The value on the bus.
    pub fn code(self) -> u32 {
        match self {
            CloseReason::Expired => 1,
            CloseReason::Dismissed => 2,
            CloseReason::Closed => 3,
            CloseReason::Undefined => 4,
        }
    }
}

/// `expire_timeout`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Expiry {
    /// −1: the server's default.
    Default,
    /// 0: never.
    Never,
    /// That many milliseconds.
    After(Duration),
}

/// An action.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Action {
    /// The key (`default` for the default action).
    pub key: String,
    /// The label (an icon name with `action-icons`).
    pub label: String,
}

/// The picture of a notification.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NotificationImage {
    /// Pixel data (`image-data`, `icon_data`).
    Pixmap(Rc<Pixmap>),
    /// A file (`image-path` as a path or `file://` URI, decoded).
    Path(PathBuf),
    /// An icon name (`image-path` that is neither).
    IconName(String),
}

/// The hints of a notification.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Hints {
    /// `urgency`.
    pub urgency: Urgency,
    /// `category`.
    pub category: Option<String>,
    /// `desktop-entry`.
    pub desktop_entry: Option<String>,
    /// The picture, by the precedence of the module docs.
    pub image: Option<NotificationImage>,
    /// `resident`.
    pub resident: bool,
    /// `transient`.
    pub transient: bool,
    /// `x` and `y`, when both are given.
    pub position: Option<(i32, i32)>,
    /// `sound-file`.
    pub sound_file: Option<PathBuf>,
    /// `sound-name`.
    pub sound_name: Option<String>,
    /// `suppress-sound`.
    pub suppress_sound: bool,
    /// `action-icons`.
    pub action_icons: bool,
    /// Every other hint, as received.
    pub other: BTreeMap<String, OwnedValue>,
}

/// What a notification holds, replaced as a whole by a replacement.
struct NotificationData {
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    /// Every action, the default one included.
    actions: Vec<Action>,
    hints: Hints,
    expiry: Expiry,
    sender: String,
    time: Instant,
    generation: u64,
}

struct NotificationInner {
    id: u32,
    data: RefCell<NotificationData>,
    closed: Cell<bool>,
    server: Weak<ServerInner>,
}

/// A tracked notification. A handle: clones are the same notification
/// (also across replacements); its getters give the current values.
/// `!Send`.
#[derive(Clone)]
pub struct Notification {
    inner: Rc<NotificationInner>,
}

impl PartialEq for Notification {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }
}

impl fmt::Debug for Notification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let data = self.inner.data.borrow();
        f.debug_struct("Notification")
            .field("id", &self.inner.id)
            .field("app_name", &data.app_name)
            .field("summary", &data.summary)
            .field("generation", &data.generation)
            .field("closed", &self.inner.closed.get())
            .finish_non_exhaustive()
    }
}

/// The key of the default action.
const DEFAULT_ACTION: &str = "default";

impl Notification {
    /// The id.
    pub fn id(&self) -> u32 {
        self.inner.id
    }

    /// `app_name`.
    pub fn app_name(&self) -> String {
        self.inner.data.borrow().app_name.clone()
    }

    /// `app_icon` (an icon name, path or `file://` URI; `""`: none).
    pub fn app_icon(&self) -> String {
        self.inner.data.borrow().app_icon.clone()
    }

    /// `summary`.
    pub fn summary(&self) -> String {
        self.inner.data.borrow().summary.clone()
    }

    /// `body`, with its markup as received.
    pub fn body(&self) -> String {
        self.inner.data.borrow().body.clone()
    }

    /// The actions but the default one, in order.
    pub fn actions(&self) -> Vec<Action> {
        self.inner
            .data
            .borrow()
            .actions
            .iter()
            .filter(|action| action.key != DEFAULT_ACTION)
            .cloned()
            .collect()
    }

    /// The `default` action.
    pub fn default_action(&self) -> Option<Action> {
        self.inner
            .data
            .borrow()
            .actions
            .iter()
            .find(|action| action.key == DEFAULT_ACTION)
            .cloned()
    }

    /// The hints.
    pub fn hints(&self) -> Hints {
        self.inner.data.borrow().hints.clone()
    }

    /// `expire_timeout`.
    pub fn expiry(&self) -> Expiry {
        self.inner.data.borrow().expiry
    }

    /// The sender's unique bus name.
    pub fn sender(&self) -> String {
        self.inner.data.borrow().sender.clone()
    }

    /// When it arrived or was last replaced.
    pub fn time(&self) -> Instant {
        self.inner.data.borrow().time
    }

    /// Bumped by every replacement (0 at first).
    pub fn generation(&self) -> u64 {
        self.inner.data.borrow().generation
    }

    /// Whether it closed.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }

    /// Invokes an action (module docs); `token` is an xdg-activation token
    /// for the sender's window. Nothing for a closed notification or an
    /// unknown key.
    pub fn invoke(&self, key: &str, token: Option<&str>) {
        if self.is_closed() {
            return;
        }
        let (known, resident) = {
            let data = self.inner.data.borrow();
            (
                data.actions.iter().any(|action| action.key == key),
                data.hints.resident,
            )
        };
        if !known {
            return;
        }
        let Some(server) = self.inner.server.upgrade() else {
            return;
        };
        if let Some(token) = token.filter(|token| !token.is_empty()) {
            server.queue(Signal::ActivationToken(self.inner.id, token.to_owned()));
        }
        server.queue(Signal::ActionInvoked(self.inner.id, key.to_owned()));
        if !resident {
            server.close_notification(self.inner.id, CloseReason::Dismissed);
        }
    }

    /// Closes it as dismissed by the user.
    pub fn dismiss(&self) {
        self.close_with(CloseReason::Dismissed);
    }

    /// Closes it as expired.
    pub fn expire(&self) {
        self.close_with(CloseReason::Expired);
    }

    fn close_with(&self, reason: CloseReason) {
        match self.inner.server.upgrade() {
            Some(server) => {
                server.close_notification(self.inner.id, reason);
            }
            None => self.inner.closed.set(true),
        }
    }
}

/// What the server reports.
#[derive(Clone, Debug, PartialEq)]
pub enum NotificationEvent {
    /// A new notification.
    Added(Notification),
    /// A notification was replaced in place.
    Replaced(Notification),
    /// A notification closed.
    Closed(Notification, CloseReason),
    /// The state changed.
    State(ServerState),
}

// ---------------------------------------------------------------------------
// Parsing what `Notify` receives.

/// `expire_timeout`: −1 (and anything below) the default, 0 never.
fn expiry_from(milliseconds: i32) -> Expiry {
    match milliseconds {
        0 => Expiry::Never,
        timeout if timeout < 0 => Expiry::Default,
        timeout => Expiry::After(Duration::from_millis(u64::from(timeout.unsigned_abs()))),
    }
}

/// The (key, label) pairs of `actions`; a trailing key without a label is
/// dropped.
fn actions_from(list: &[String]) -> Vec<Action> {
    list.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Action {
            key: pair[0].clone(),
            label: pair[1].clone(),
        })
        .collect()
}

/// The path of a `file://` URI (`file:///x/y.png`, `file://localhost/x`),
/// percent-decoded.
fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = if rest.starts_with('/') {
        rest
    } else {
        // The authority (`localhost`) is not part of the path.
        &rest[rest.find('/')?..]
    };
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |digit: u8| char::from(digit).to_digit(16);
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).and_then(|byte| hex(*byte)),
                bytes.get(index + 2).and_then(|byte| hex(*byte)),
            )
        {
            decoded.push((high * 16 + low) as u8);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    Some(PathBuf::from(OsString::from_vec(decoded)))
}

/// `image-path`: a path, a `file://` URI or an icon name.
fn image_from_path(text: &str) -> Option<NotificationImage> {
    if text.is_empty() {
        return None;
    }
    if text.starts_with("file://") {
        return path_from_uri(text).map(NotificationImage::Path);
    }
    if text.starts_with('/') {
        return Some(NotificationImage::Path(PathBuf::from(text)));
    }
    Some(NotificationImage::IconName(text.to_owned()))
}

/// `image-data` (`(iiibiiay)`) as a premultiplied pixmap; `None` for
/// malformed data.
fn image_from_data(value: &Value<'_>) -> Option<Pixmap> {
    let [width, height, rowstride, has_alpha, bits, channels, data] = value::fields(value)? else {
        return None;
    };
    let (width, height, rowstride) = (
        value::int32(width)?,
        value::int32(height)?,
        value::int32(rowstride)?,
    );
    let (bits, channels) = (value::int32(bits)?, value::int32(channels)?);
    let has_alpha = value::boolean(has_alpha)?;
    let data = value::bytes(data)?;
    if bits != 8 || !(3..=4).contains(&channels) || width <= 0 || height <= 0 || rowstride <= 0 {
        return None;
    }
    let (width, height, rowstride, channels) = (
        width as usize,
        height as usize,
        rowstride as usize,
        channels as usize,
    );
    let row_bytes = width.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    // The last row needs no padding.
    let needed = rowstride.checked_mul(height - 1)?.checked_add(row_bytes)?;
    if data.len() < needed {
        return None;
    }
    let alpha = channels == 4 && has_alpha;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in data.chunks(rowstride).take(height) {
        for pixel in row[..row_bytes].chunks_exact(channels) {
            rgba.extend_from_slice(&pixel[..3]);
            rgba.push(if alpha { pixel[3] } else { 255 });
        }
    }
    Some(Pixmap::from_straight_rgba(
        width as u32,
        height as u32,
        rgba,
    ))
}

/// The hints of a `Notify` call.
fn hints_from(raw: HashMap<String, OwnedValue>) -> Hints {
    let mut hints = Hints::default();
    // The picture, by precedence (module docs).
    let mut data: [Option<Pixmap>; 2] = [None, None];
    let mut path: [Option<NotificationImage>; 2] = [None, None];
    let mut icon_data: Option<Pixmap> = None;
    let (mut x, mut y) = (None, None);
    for (key, value) in raw {
        let malformed = |what: &str| log::debug!("notification hint {key}: {what}; ignored");
        match key.as_str() {
            "urgency" => match value::integer(&value) {
                Some(0) => hints.urgency = Urgency::Low,
                Some(1) => hints.urgency = Urgency::Normal,
                Some(2) => hints.urgency = Urgency::Critical,
                _ => malformed("not 0, 1 or 2"),
            },
            "category" => match value::string(&value) {
                Some(text) => hints.category = Some(text),
                None => malformed("not a string"),
            },
            "desktop-entry" => match value::string(&value) {
                Some(text) => hints.desktop_entry = Some(text),
                None => malformed("not a string"),
            },
            "image-data" | "image_data" => match image_from_data(&value) {
                Some(pixmap) => data[usize::from(key == "image_data")] = Some(pixmap),
                None => malformed("malformed image data"),
            },
            "icon_data" => match image_from_data(&value) {
                Some(pixmap) => icon_data = Some(pixmap),
                None => malformed("malformed image data"),
            },
            "image-path" | "image_path" => match value::string(&value) {
                Some(text) => path[usize::from(key == "image_path")] = image_from_path(&text),
                None => malformed("not a string"),
            },
            "resident" => match value::boolean(&value) {
                Some(flag) => hints.resident = flag,
                None => malformed("not a boolean"),
            },
            "transient" => match value::boolean(&value) {
                Some(flag) => hints.transient = flag,
                None => malformed("not a boolean"),
            },
            "suppress-sound" => match value::boolean(&value) {
                Some(flag) => hints.suppress_sound = flag,
                None => malformed("not a boolean"),
            },
            "action-icons" => match value::boolean(&value) {
                Some(flag) => hints.action_icons = flag,
                None => malformed("not a boolean"),
            },
            "x" => match value::int32(&value) {
                Some(number) => x = Some(number),
                None => malformed("not an integer"),
            },
            "y" => match value::int32(&value) {
                Some(number) => y = Some(number),
                None => malformed("not an integer"),
            },
            "sound-file" => match value::string(&value) {
                Some(text) => hints.sound_file = Some(PathBuf::from(text)),
                None => malformed("not a string"),
            },
            "sound-name" => match value::string(&value) {
                Some(text) => hints.sound_name = Some(text),
                None => malformed("not a string"),
            },
            _ => {
                hints.other.insert(key, value);
            }
        }
    }
    hints.position = x.zip(y);
    let [data_dash, data_underscore] = data;
    let [path_dash, path_underscore] = path;
    hints.image = data_dash
        .or(data_underscore)
        .map(|pixmap| NotificationImage::Pixmap(Rc::new(pixmap)))
        .or(path_dash)
        .or(path_underscore)
        .or_else(|| icon_data.map(|pixmap| NotificationImage::Pixmap(Rc::new(pixmap))));
    hints
}

/// The next id: from `*next`, wrapping past `u32::MAX`, never 0 and never
/// one in use; `*next` moves past the id given.
fn next_free_id(next: &mut u32, in_use: impl Fn(u32) -> bool) -> u32 {
    loop {
        let id = *next;
        *next = match id.wrapping_add(1) {
            0 => 1,
            following => following,
        };
        if id != 0 && !in_use(id) {
            return id;
        }
    }
}

// ---------------------------------------------------------------------------
// The interface and the server.

/// The arguments of a `Notify` call.
struct NotifyCall {
    sender: String,
    app_name: String,
    replaces_id: u32,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, OwnedValue>,
    expire_timeout: i32,
}

/// What the interface forwards to the main thread.
enum Request {
    Notify(Box<NotifyCall>, Reply<u32>),
    Close(u32, Reply<bool>),
}

/// What `CloseNotification` answers when it fails (module docs).
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.Notifications.Error")]
enum CloseError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// No open notification has the id: an error without arguments.
    NotFound,
}

/// The served `org.freedesktop.Notifications`.
struct NotificationsInterface {
    forward: Forwarder<Request>,
    capabilities: Vec<String>,
    info: ServerInfo,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationsInterface {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<u32> {
        let sender = header
            .sender()
            .map(|name| name.to_string())
            .unwrap_or_default();
        drop(header);
        let call = NotifyCall {
            sender,
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints,
            expire_timeout,
        };
        Ok(self
            .forward
            .call(|reply| Request::Notify(Box::new(call), reply))
            .await?)
    }

    async fn close_notification(&self, id: u32) -> Result<(), CloseError> {
        match self.forward.call(|reply| Request::Close(id, reply)).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(CloseError::NotFound),
            Err(canceled) => Err(CloseError::ZBus(zbus::Error::Failure(canceled.to_string()))),
        }
    }

    fn get_capabilities(&self) -> Vec<String> {
        self.capabilities.clone()
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        let spec_version = if self.info.spec_version.is_empty() {
            "1.2".to_owned()
        } else {
            self.info.spec_version.clone()
        };
        (
            self.info.name.clone(),
            self.info.vendor.clone(),
            self.info.version.clone(),
            spec_version,
        )
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        activation_token: &str,
    ) -> zbus::Result<()>;
}

/// A signal waiting to be sent.
enum Signal {
    Closed(u32, u32),
    ActionInvoked(u32, String),
    ActivationToken(u32, String),
}

struct ServerInner {
    bus: Bus,
    state: Cell<ServerState>,
    /// The tracked notifications, by id.
    tracked: RefCell<Vec<Notification>>,
    next_id: Cell<u32>,
    callbacks: Rc<Callbacks<NotificationEvent>>,
    /// Sends the signals in the order the calls happened.
    serial: Serial,
    emitter: OnceCell<SignalEmitter<'static>>,
    served: RefCell<Option<Served<NotificationsInterface>>>,
    name: RefCell<Option<OwnedName>>,
    name_subscription: RefCell<Option<Subscription>>,
    registration: RefCell<Option<Registration>>,
}

impl ServerInner {
    fn handle(self: &Rc<Self>, request: Request) {
        match request {
            Request::Notify(call, reply) => reply.send(self.notify(*call)),
            Request::Close(id, reply) => {
                reply.send(self.close_notification(id, CloseReason::Closed));
            }
        }
    }

    fn find(&self, id: u32) -> Option<Notification> {
        self.tracked
            .borrow()
            .iter()
            .find(|notification| notification.inner.id == id)
            .cloned()
    }

    fn allocate_id(&self) -> u32 {
        let mut next = self.next_id.get();
        let id = next_free_id(&mut next, |id| self.find(id).is_some());
        self.next_id.set(next);
        id
    }

    fn notify(self: &Rc<Self>, call: NotifyCall) -> u32 {
        let data = |generation: u64| NotificationData {
            app_name: call.app_name.clone(),
            app_icon: call.app_icon.clone(),
            summary: call.summary.clone(),
            body: call.body.clone(),
            actions: actions_from(&call.actions),
            hints: hints_from(
                call.hints
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.try_clone().ok()?)))
                    .collect(),
            ),
            expiry: expiry_from(call.expire_timeout),
            sender: call.sender.clone(),
            time: Instant::now(),
            generation,
        };
        if call.replaces_id != 0
            && let Some(existing) = self.find(call.replaces_id)
        {
            let generation = existing.generation() + 1;
            *existing.inner.data.borrow_mut() = data(generation);
            let id = existing.inner.id;
            self.callbacks.emit(&NotificationEvent::Replaced(existing));
            return id;
        }
        let id = self.allocate_id();
        let notification = Notification {
            inner: Rc::new(NotificationInner {
                id,
                data: RefCell::new(data(0)),
                closed: Cell::new(false),
                server: Rc::downgrade(self),
            }),
        };
        {
            let mut tracked = self.tracked.borrow_mut();
            let index = tracked.partition_point(|other| other.inner.id < id);
            tracked.insert(index, notification.clone());
        }
        self.callbacks.emit(&NotificationEvent::Added(notification));
        id
    }

    fn close_notification(&self, id: u32, reason: CloseReason) -> bool {
        let removed = {
            let mut tracked = self.tracked.borrow_mut();
            tracked
                .iter()
                .position(|notification| notification.inner.id == id)
                .map(|index| tracked.remove(index))
        };
        let Some(notification) = removed else {
            return false;
        };
        notification.inner.closed.set(true);
        self.queue(Signal::Closed(id, reason.code()));
        self.callbacks
            .emit(&NotificationEvent::Closed(notification, reason));
        true
    }

    /// Queues a signal behind the earlier ones.
    fn queue(&self, signal: Signal) {
        let Some(emitter) = self.emitter.get().cloned() else {
            return;
        };
        // The future keeps the bus alive until the signal went out.
        let bus = self.bus.clone();
        self.serial.push(async move {
            let result = match &signal {
                Signal::Closed(id, reason) => {
                    NotificationsInterface::notification_closed(&emitter, *id, *reason).await
                }
                Signal::ActionInvoked(id, key) => {
                    NotificationsInterface::action_invoked(&emitter, *id, key).await
                }
                Signal::ActivationToken(id, token) => {
                    NotificationsInterface::activation_token(&emitter, *id, token).await
                }
            };
            if let Err(error) = result {
                log::debug!("sending a notification signal failed: {error}");
            }
            drop(bus);
        });
    }

    fn set_state(&self, state: ServerState) {
        if self.state.replace(state) != state {
            self.callbacks.emit(&NotificationEvent::State(state));
        }
    }

    fn name_changed(&self, state: NameState) {
        if self.state.get() == ServerState::Stopped {
            return;
        }
        match state {
            NameState::Owner => self.set_state(ServerState::Active),
            NameState::Queued | NameState::Unavailable => self.set_state(ServerState::Waiting),
            NameState::Released => {}
        }
    }
}

/// The notification server. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct NotificationServer {
    inner: Rc<ServerInner>,
}

impl fmt::Debug for NotificationServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationServer")
            .field("state", &self.inner.state.get())
            .field("tracked", &self.inner.tracked.borrow().len())
            .finish_non_exhaustive()
    }
}

impl NotificationServer {
    /// Serves the interface and requests the name (module docs).
    pub async fn start(session: &Bus, options: ServerOptions) -> Result<NotificationServer, Error> {
        let event_loop = EventLoop::current()
            .ok_or_else(|| Error::Gone("the thread's event loop".to_owned()))?;
        let slot: Rc<RefCell<Weak<ServerInner>>> = Rc::new(RefCell::new(Weak::new()));
        let handler_slot = slot.clone();
        let (forward, registration) = forwarder(&event_loop, move |request: Request| {
            let server = handler_slot.borrow().upgrade();
            if let Some(server) = server {
                server.handle(request);
            }
        })
        .map_err(|error| Error::Bus(zbus::Error::InputOutput(Arc::new(error))))?;
        let interface = NotificationsInterface {
            forward,
            capabilities: options.capabilities.to_list(),
            info: options.info.clone(),
        };
        let served = Served::new(session, NOTIFICATIONS_PATH, interface).await?;
        let name = OwnedName::request(
            session,
            NOTIFICATIONS_NAME,
            NameFlags {
                allow_replacement: options.allow_replacement,
                replace_existing: options.replace_existing,
                do_not_queue: false,
            },
        )
        .await?;
        let state = if name.is_owner() {
            ServerState::Active
        } else {
            ServerState::Waiting
        };
        let emitter = OnceCell::new();
        // Cannot fail: the cell is new.
        let _ = emitter.set(served.emitter().clone());
        let inner = Rc::new(ServerInner {
            bus: session.clone(),
            state: Cell::new(state),
            tracked: RefCell::new(Vec::new()),
            next_id: Cell::new(1),
            callbacks: Callbacks::new(),
            serial: Serial::new(),
            emitter,
            served: RefCell::new(Some(served)),
            name_subscription: RefCell::new(None),
            name: RefCell::new(None),
            registration: RefCell::new(Some(registration)),
        });
        *slot.borrow_mut() = Rc::downgrade(&inner);
        let weak = Rc::downgrade(&inner);
        let subscription = name.subscribe(move |state| {
            if let Some(inner) = weak.upgrade() {
                inner.name_changed(*state);
            }
        });
        *inner.name_subscription.borrow_mut() = Some(subscription);
        *inner.name.borrow_mut() = Some(name);
        Ok(NotificationServer { inner })
    }

    /// The state.
    pub fn state(&self) -> ServerState {
        self.inner.state.get()
    }

    /// The tracked notifications, by id.
    pub fn notifications(&self) -> Vec<Notification> {
        self.inner.tracked.borrow().clone()
    }

    /// One tracked notification.
    pub fn get(&self, id: u32) -> Option<Notification> {
        self.inner.find(id)
    }

    /// Closes a notification; false when the id is not tracked.
    pub fn close(&self, id: u32, reason: CloseReason) -> bool {
        self.inner.close_notification(id, reason)
    }

    /// Releases the name and removes the interface; open notifications
    /// close with [`CloseReason::Undefined`].
    pub async fn stop(&self) -> Result<(), Error> {
        let inner = &self.inner;
        if inner.state.get() == ServerState::Stopped {
            return Ok(());
        }
        // No request is served from now on.
        inner.state.set(ServerState::Stopped);
        inner.registration.borrow_mut().take();
        inner.name_subscription.borrow_mut().take();
        let open = inner.tracked.borrow().clone();
        for notification in open {
            inner.close_notification(notification.inner.id, CloseReason::Undefined);
        }
        inner.serial.flush().await;
        let name = inner.name.borrow_mut().take();
        let served = inner.served.borrow_mut().take();
        let mut result = Ok(());
        if let Some(name) = name
            && let Err(error) = name.release().await
        {
            result = Err(error);
        }
        if let Some(served) = served
            && let Err(error) = served.remove().await
            && result.is_ok()
        {
            result = Err(error);
        }
        inner
            .callbacks
            .emit(&NotificationEvent::State(ServerState::Stopped));
        result
    }

    /// Calls `callback` for each event.
    pub fn subscribe(&self, callback: impl FnMut(&NotificationEvent) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_count_from_one_and_wrap_without_zero_or_used_ids() {
        let mut next = 1;
        assert_eq!(next_free_id(&mut next, |_| false), 1);
        assert_eq!(next_free_id(&mut next, |_| false), 2);
        let mut next = u32::MAX;
        assert_eq!(next_free_id(&mut next, |_| false), u32::MAX);
        // 0 is skipped; 1 and 2 are still tracked.
        assert_eq!(next_free_id(&mut next, |id| id <= 2), 3);
        assert_eq!(next, 4);
    }

    #[test]
    fn expiry_follows_the_specification() {
        assert_eq!(expiry_from(-1), Expiry::Default);
        assert_eq!(expiry_from(i32::MIN), Expiry::Default);
        assert_eq!(expiry_from(0), Expiry::Never);
        assert_eq!(
            expiry_from(1500),
            Expiry::After(Duration::from_millis(1500))
        );
    }

    #[test]
    fn file_uris_become_decoded_paths() {
        assert_eq!(
            path_from_uri("file:///x/y.png"),
            Some(PathBuf::from("/x/y.png"))
        );
        assert_eq!(
            path_from_uri("file://localhost/a%20b/%e2%82%ac.png"),
            Some(PathBuf::from("/a b/\u{20ac}.png"))
        );
        assert_eq!(path_from_uri("file://nopath"), None);
        assert_eq!(path_from_uri("/x/y.png"), None);
    }
}
