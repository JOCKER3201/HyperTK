//! HyperTK, no upstream counterpart: the errors of `hypertk-svc-bluetooth`.

use std::fmt;

/// What can go wrong.
#[derive(Clone, Debug)]
pub enum Error {
    /// A D-Bus failure; BlueZ's error replies keep their names
    /// (`org.bluez.Error.Failed`, `...InProgress`, `...AlreadyConnected`,
    /// `...AuthenticationFailed`, ...; see
    /// [`hypertk_dbus::Error::error_name`]).
    Dbus(hypertk_dbus::Error),
    /// bluetoothd is not on the bus or not loaded yet.
    Unavailable,
    /// No adapter or device at that path.
    NotFound(String),
    /// An argument checked here (a PIN outside 1 to 16 characters, a
    /// passkey above 999999).
    InvalidArgument(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Dbus(e) => write!(f, "{e}"),
            Error::Unavailable => f.write_str("BlueZ is not available"),
            Error::NotFound(what) => write!(f, "not found: {what}"),
            Error::InvalidArgument(what) => write!(f, "invalid argument: {what}"),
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
