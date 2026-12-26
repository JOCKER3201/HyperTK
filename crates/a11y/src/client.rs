//! HyperTK, no upstream counterpart: the AT-SPI client that follows the
//! focused text of other applications, for the on-screen keyboard. Owner:
//! atspi-focus. Written from the AT-SPI2 D-Bus interfaces (the
//! `org.a11y.atspi.*` and `org.a11y.Bus`/`org.a11y.Status` interface
//! descriptions as the `atspi` 0.29 crate's proxies and tables restate
//! them, Apache-2.0 OR MIT) and from the behaviour of the QML runtime's
//! `AccessibleFocus` (`Modules/Keyboard/AtSpiBridge.qml` and HyperDE's
//! runtime patch; behaviour only, nothing translated).
//!
//! **Connecting** (while enabled):
//!
//! 1. On the session bus the caller gives: when
//!    [`FocusOptions::turn_on_accessibility`], set `org.a11y.Status`
//!    `IsEnabled` to true on `org.a11y.Bus` `/org/a11y/bus` (only when it
//!    is false; the tracker never sets it back to false, which could take
//!    accessibility away from a screen reader started meanwhile). GTK
//!    applications report their focus by themselves; Qt and Chromium-based
//!    applications start their AT-SPI bridges once `IsEnabled` is true.
//! 2. `org.a11y.Bus.GetAddress` → a private connection to the
//!    accessibility bus ([`hypertk_dbus::Bus::connect_address`]).
//! 3. Match rules on the accessibility bus: `org.a11y.atspi.Event.Object`
//!    `StateChanged` with `arg0='focused'` (the bus daemon filters out the
//!    other state changes), `org.a11y.atspi.Event.Object` `TextCaretMoved`,
//!    `org.a11y.atspi.Event.Window` `Deactivate`.
//! 4. `org.a11y.atspi.Registry.RegisterEvent` on `org.a11y.atspi.Registry`
//!    `/org/a11y/atspi/registry` for `object:state-changed:focused`,
//!    `object:text-caret-moved` and `window:deactivate` (applications' event
//!    listeners only send registered events). The tracker is
//!    [`TrackerStatus::Available`] once the first registration succeeded.
//!
//! Disabling (or dropping) sends `DeregisterEvent` for the three, drops the
//! accessibility bus connection and clears the focus (a `FocusLost` when
//! there was one). Replies that arrive for an older connection are dropped.
//!
//! **Without an accessibility bus** (no owner of `org.a11y.Bus` on the
//! session bus, `GetAddress` failing, the address unreachable or not
//! answering the connection within 5 s): the status
//! is [`TrackerStatus::Unavailable`]`(`[`UnavailableReason::NoBus`]`)`;
//! the tracker watches `org.a11y.Bus`'s owner ([`hypertk_dbus::NameWatch`])
//! and connects again when it changes, and retries every
//! [`FocusTracker::RETRY_INTERVAL`] (10 s) while the name has an owner but
//! the connection fails. It never polls otherwise. When the accessibility
//! bus connection closes or `org.a11y.atspi.Registry` loses its owner there,
//! the status becomes `Unavailable(Lost)` and the same applies (also when
//! that happens while the events are being registered).
//!
//! **Focus.** A `StateChanged("focused", 1, ...)` from `sender` at `path`
//! makes that object the candidate; the tracker resolves it with
//! `Accessible.GetRole`, `Accessible.GetState`, `Accessible.GetInterfaces`,
//! `Accessible.GetApplication` → that object's `Accessible.Name`
//! (application) and `Application.ToolkitName` (on the focused object's
//! own sender when `GetApplication` answers an empty bus name), the sender's
//! `org.freedesktop.DBus.GetConnectionUnixProcessID` on the accessibility
//! bus (cached per sender), the object's `Component.GetExtents(SCREEN)`
//! when it has `Component`, and the caret (`Text.CaretOffset`,
//! `Text.GetCharacterExtents(offset, SCREEN)` and `(offset, WINDOW)`) when
//! it has `Text`. A newer focus event supersedes a resolution in progress.
//! The resolved object becomes [`FocusTracker::focus`]; then
//! [`FocusEvent::FocusChanged`], but only when its sender, path,
//! [`FocusRole`] or editability differ from the previous focus (or there
//! was none): a repeated announcement of the same object refreshes it
//! without an event. Objects of this process
//! (the pid is `std::process::id()`, when [`FocusOptions::ignore_own_process`])
//! are ignored: the shell's own fields never show up.
//! `StateChanged("focused", 0)` of the focused object, and
//! `Window.Deactivate` from the focused object's sender, clear it with
//! [`FocusEvent::FocusLost`].
//!
//! **Caret.** `TextCaretMoved` of the focused object refreshes its caret and
//! sends [`FocusEvent::CaretMoved`]. While no object is focused and no focus
//! event (`StateChanged("focused", …)` of any object, a loss as well as a
//! gain) came in the last second, a caret move of an object whose state
//! has `focused` makes it the focused object instead ([`FocusEvent::FocusChanged`]):
//! the tracking may start after the field got the focus.
//!
//! **Editable, password, multi-line** (atspi `Role` and `State` values):
//! `Entry`, `PasswordText`, `Terminal`, `Editbar`, `Autocomplete` and
//! `SpinButton` are editable by role; `Text`, `DocumentText`, `Paragraph`,
//! `Section`, `DocumentWeb`, `DocumentFrame`, `DocumentEmail` and
//! `ComboBox` are editable with the `Editable` state or the `EditableText`
//! interface; nothing else is. `password` is the `PasswordText` role.
//! Multi-line: the `MultiLine` state, else not with `SingleLine`, else by
//! role (`Text`, `DocumentText`, `Paragraph`, `Terminal`, `Section`,
//! `DocumentWeb`, `DocumentFrame`, `DocumentEmail`).
//!
//! Wayland applications that also report to the accessibility bus cannot
//! be told apart from X11 ones; screen coordinates are meaningful only for
//! X11 (Xwayland) applications, so both the screen and the window caret
//! rectangles are given where the application has them.

mod callbacks;
mod resolve;
mod roles;
mod signals;
mod tracker;

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::IRect;
use hypertk_core::{EventLoop, Subscription};
use hypertk_dbus::Bus;

use tracker::Inner;

/// What the focused object is, in the QML runtime's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusRole {
    /// `Entry`.
    Entry,
    /// `PasswordText`.
    PasswordText,
    /// `Terminal`.
    Terminal,
    /// `Text`.
    Text,
    /// `DocumentText`, also `Section`, `DocumentWeb`, `DocumentFrame` and
    /// `DocumentEmail`.
    DocumentText,
    /// `Paragraph`.
    Paragraph,
    /// `SpinButton`.
    SpinButton,
    /// `Editbar`.
    Editbar,
    /// `Autocomplete`.
    Autocomplete,
    /// `ComboBox`.
    ComboBox,
    /// Any other role.
    Other,
}

impl FocusRole {
    /// The QML runtime's name: `"entry"`, `"passwordText"`, `"terminal"`,
    /// `"text"`, `"documentText"`, `"paragraph"`, `"spinButton"`,
    /// `"editbar"`, `"autocomplete"`, `"comboBox"`, `"other"`.
    pub fn as_str(self) -> &'static str {
        match self {
            FocusRole::Entry => "entry",
            FocusRole::PasswordText => "passwordText",
            FocusRole::Terminal => "terminal",
            FocusRole::Text => "text",
            FocusRole::DocumentText => "documentText",
            FocusRole::Paragraph => "paragraph",
            FocusRole::SpinButton => "spinButton",
            FocusRole::Editbar => "editbar",
            FocusRole::Autocomplete => "autocomplete",
            FocusRole::ComboBox => "comboBox",
            FocusRole::Other => "other",
        }
    }
}

/// The caret of the focused object, where the application reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Caret {
    /// `Text.CaretOffset`, in characters.
    pub offset: i32,
    /// `Text.GetCharacterExtents(offset, SCREEN)`; `None` when the call
    /// fails or the application answers a rectangle with a negative size.
    pub screen: Option<IRect>,
    /// `Text.GetCharacterExtents(offset, WINDOW)`, the same way.
    pub window: Option<IRect>,
}

/// The object that has the keyboard focus in another application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusedObject {
    /// The application's unique name on the accessibility bus.
    pub sender: String,
    /// The object's path there.
    pub path: String,
    /// The raw AT-SPI role (`Accessible.GetRole`).
    pub atspi_role: u32,
    /// Its role in the QML runtime's terms.
    pub role: FocusRole,
    /// Whether it is editable text (module docs).
    pub editable: bool,
    /// Whether it is a password entry.
    pub password: bool,
    /// Whether it takes several lines.
    pub multiline: bool,
    /// The application's accessible name (empty when unknown).
    pub application: String,
    /// The application's toolkit as it names itself (`"GTK"`, `"Qt"`, ...;
    /// empty when unknown).
    pub toolkit: String,
    /// The application's process ID, 0 when unknown.
    pub pid: u32,
    /// `Component.GetExtents(SCREEN)`, when it has `Component`.
    pub extents: Option<IRect>,
    /// The caret, when it has `Text`.
    pub caret: Option<Caret>,
}

/// Why the tracker is not available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnavailableReason {
    /// No accessibility bus: `org.a11y.Bus` has no owner, `GetAddress`
    /// failed or the address could not be reached.
    NoBus,
    /// The registry refused every event registration (its error text).
    Refused(String),
    /// The accessibility bus or its registry went away.
    Lost,
}

/// Where the tracker stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TrackerStatus {
    /// Not enabled.
    #[default]
    Disabled,
    /// Enabled, connecting.
    Connecting,
    /// Connected and registered for focus events.
    Available,
    /// Enabled but not connected; it connects again by itself.
    Unavailable(UnavailableReason),
}

/// What happened, on the loop's thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusEvent {
    /// The status changed.
    Status(TrackerStatus),
    /// Another object has the focus (or the focused object's role or
    /// editability changed); [`FocusTracker::focus`] has it. Not sent when
    /// the same object (sender and path) is announced again with the same
    /// role and editability.
    FocusChanged,
    /// The caret moved in the focused object (its caret is refreshed).
    CaretMoved,
    /// The focused object lost the focus, or its window was deactivated.
    FocusLost,
}

/// Options of a [`FocusTracker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FocusOptions {
    /// Set `org.a11y.Status` `IsEnabled` to true when enabled (default
    /// true: Qt and Chromium-based applications report only then).
    pub turn_on_accessibility: bool,
    /// Ignore objects of this process (default true).
    pub ignore_own_process: bool,
}

impl Default for FocusOptions {
    fn default() -> FocusOptions {
        FocusOptions {
            turn_on_accessibility: true,
            ignore_own_process: true,
        }
    }
}

/// Follows the keyboard focus of other applications over AT-SPI. Cheap to
/// clone; `!Send`. Dropping the last clone disables it.
#[derive(Clone)]
pub struct FocusTracker {
    inner: Rc<Inner>,
}

impl fmt::Debug for FocusTracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FocusTracker")
            .field("options", &self.inner.options())
            .finish_non_exhaustive()
    }
}

impl FocusTracker {
    /// How long the tracker waits before connecting again while
    /// `org.a11y.Bus` has an owner but the connection fails.
    pub const RETRY_INTERVAL: Duration = Duration::from_secs(10);

    /// How long after a focus event caret moves of other objects are not
    /// taken for focus gains.
    pub const CARET_FOCUS_QUIET: Duration = Duration::from_secs(1);

    /// A disabled tracker that will use `session` (the session bus, on
    /// `event_loop`'s thread) to find the accessibility bus.
    pub fn new(event_loop: &EventLoop, session: &Bus, options: FocusOptions) -> FocusTracker {
        FocusTracker {
            inner: Inner::new(event_loop, session, options),
        }
    }

    /// Starts (true) or stops (false) tracking; nothing when unchanged.
    pub fn set_enabled(&self, enabled: bool) {
        self.inner.set_enabled(enabled);
    }

    /// Whether tracking is wanted.
    pub fn is_enabled(&self) -> bool {
        self.inner.is_enabled()
    }

    /// The current status.
    pub fn status(&self) -> TrackerStatus {
        self.inner.status()
    }

    /// Whether connected and registered for focus events.
    pub fn is_available(&self) -> bool {
        self.status() == TrackerStatus::Available
    }

    /// The focused object, if one is known.
    pub fn focus(&self) -> Option<FocusedObject> {
        self.inner.focus()
    }

    /// Whether an editable text has the focus.
    pub fn editable_focused(&self) -> bool {
        self.focus().is_some_and(|focus| focus.editable)
    }

    /// Calls `callback` for every event, in order, on the loop's thread.
    pub fn subscribe(&self, callback: impl FnMut(&FocusEvent) + 'static) -> Subscription {
        self.inner.subscribe(callback)
    }
}

/// Reads `org.a11y.Status` `IsEnabled` on `session` (`org.a11y.Bus`,
/// `/org/a11y/bus`). Errors when the bus has no `org.a11y.Bus`.
pub async fn accessibility_enabled(session: &Bus) -> Result<bool, hypertk_dbus::Error> {
    tracker::read_enabled(session).await
}

/// Sets `org.a11y.Status` `IsEnabled` on `session` (`Properties.Set`;
/// applications that watch it start or stop their AT-SPI bridges, and
/// `accesskit_unix` activates or deactivates this process's adapters).
pub async fn set_accessibility_enabled(
    session: &Bus,
    enabled: bool,
) -> Result<(), hypertk_dbus::Error> {
    tracker::write_enabled(session, enabled).await
}
