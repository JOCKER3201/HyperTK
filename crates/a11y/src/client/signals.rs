//! HyperTK, no upstream counterpart: the AT-SPI event signals the tracker
//! listens to, their match rules and their bodies (`org.a11y.atspi.Event.*`
//! as `atspi` 0.29 restates them: the body is `siiva{sv}`, the sender the
//! application's connection, the path the object). Owner: atspi-focus.

use std::collections::HashMap;

use hypertk_dbus::{Error, signal_rule};
use zbus::zvariant::OwnedValue;
use zbus::{MatchRule, Message};

pub(super) const OBJECT_EVENTS: &str = "org.a11y.atspi.Event.Object";
pub(super) const WINDOW_EVENTS: &str = "org.a11y.atspi.Event.Window";

/// The events `Registry.RegisterEvent` is called with.
pub(super) const REGISTERED_EVENTS: [&str; 3] = [
    "object:state-changed:focused",
    "object:text-caret-moved",
    "window:deactivate",
];

/// `StateChanged` with `arg0='focused'`.
pub(super) fn focus_rule() -> Result<MatchRule<'static>, Error> {
    Ok(MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(OBJECT_EVENTS.to_owned())?
        .member("StateChanged".to_owned())?
        .arg(0, "focused".to_owned())?
        .build()
        .to_owned())
}

/// `TextCaretMoved`.
pub(super) fn caret_rule() -> Result<MatchRule<'static>, Error> {
    signal_rule(None, None, OBJECT_EVENTS, Some("TextCaretMoved"))
}

/// `Window.Deactivate`.
pub(super) fn deactivate_rule() -> Result<MatchRule<'static>, Error> {
    signal_rule(None, None, WINDOW_EVENTS, Some("Deactivate"))
}

/// The bus driver's `NameOwnerChanged`.
pub(super) fn owner_rule() -> Result<MatchRule<'static>, Error> {
    signal_rule(
        Some("org.freedesktop.DBus"),
        Some("/org/freedesktop/DBus"),
        "org.freedesktop.DBus",
        Some("NameOwnerChanged"),
    )
}

/// Who sent a signal and from which object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Origin {
    pub(super) sender: String,
    pub(super) path: String,
}

/// The sender and path of a signal.
pub(super) fn origin(message: &Message) -> Option<Origin> {
    let header = message.header();
    Some(Origin {
        sender: header.sender()?.to_string(),
        path: header.path()?.to_string(),
    })
}

type EventBody = (String, i32, i32, OwnedValue, HashMap<String, OwnedValue>);

/// `(kind, detail1, detail2)` of an AT-SPI event body.
pub(super) fn event_details(message: &Message) -> Option<(String, i32, i32)> {
    let (kind, detail1, detail2, _, _): EventBody = message.body().deserialize().ok()?;
    Some((kind, detail1, detail2))
}

/// `(name, old owner, new owner)` of `NameOwnerChanged`.
pub(super) fn owner_change(message: &Message) -> Option<(String, String, String)> {
    message.body().deserialize().ok()
}
