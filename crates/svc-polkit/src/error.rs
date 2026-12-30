//! HyperTK, no upstream counterpart: the errors of `hypertk-svc-polkit`.

use std::fmt;
use std::sync::Arc;

/// What can go wrong.
#[derive(Clone, Debug)]
pub enum Error {
    /// A D-Bus failure; polkit's error replies keep their names
    /// (`org.freedesktop.PolicyKit1.Error.Failed`, `...Cancelled`,
    /// `...NotSupported`, `...NotAuthorized`).
    Dbus(hypertk_dbus::Error),
    /// No session id: none given, logind does not know this process's
    /// session and `XDG_SESSION_ID` is unset.
    NoSession,
    /// polkitd is not on the bus.
    Unavailable,
    /// The identity cannot be authenticated by the helper (not a
    /// `unix-user`, or its uid has no user name).
    UnsupportedIdentity(String),
    /// The helper could not be started or talked to (`io::Error`).
    Helper(Arc<std::io::Error>),
    /// The request is over (succeeded, failed for good or cancelled).
    Finished,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Dbus(e) => write!(f, "{e}"),
            Error::NoSession => f.write_str("no session id for the polkit agent"),
            Error::Unavailable => f.write_str("polkit is not available"),
            Error::UnsupportedIdentity(what) => write!(f, "unsupported identity: {what}"),
            Error::Helper(e) => write!(f, "polkit agent helper: {e}"),
            Error::Finished => f.write_str("the authentication is over"),
        }
    }
}

impl std::error::Error for Error {}

impl From<hypertk_dbus::Error> for Error {
    fn from(e: hypertk_dbus::Error) -> Error {
        Error::Dbus(e)
    }
}

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Error {
        Error::Dbus(e.into())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Helper(Arc::new(e))
    }
}
