//! HyperTK, no upstream counterpart: the errors of the hardware services
//! (final; written by the contract phase).

use std::fmt;
use std::io;

/// An error of a hardware service.
#[derive(Debug)]
pub enum Error {
    /// A file, device or system call failed.
    Io(io::Error),
    /// The D-Bus call (logind's `SetBrightness`) failed.
    Dbus(hypertk_dbus::Error),
    /// The caller's argument is refused (a value above the maximum, an
    /// unknown device name).
    Invalid(String),
    /// The device or the interface is not there.
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::Dbus(error) => write!(f, "{error}"),
            Error::Invalid(what) => write!(f, "invalid: {what}"),
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            Error::Dbus(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<hypertk_dbus::Error> for Error {
    fn from(error: hypertk_dbus::Error) -> Error {
        Error::Dbus(error)
    }
}
