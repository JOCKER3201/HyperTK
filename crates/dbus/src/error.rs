//! HyperTK, no upstream counterpart: the errors of the D-Bus helpers.

use std::fmt;
use std::io;

/// An error of a D-Bus operation.
#[derive(Clone, Debug)]
pub enum Error {
    /// The peer answered with an error reply: its D-Bus error name
    /// (`org.freedesktop.DBus.Error.ServiceUnknown`, ...) and message.
    Method {
        /// The error name.
        name: String,
        /// The error message, when the reply had one.
        message: Option<String>,
    },
    /// A method call got no reply in time
    /// ([`DEFAULT_METHOD_TIMEOUT`](crate::DEFAULT_METHOD_TIMEOUT) unless the
    /// connection says otherwise).
    Timeout,
    /// A value had another type than the caller expected.
    Type {
        /// What was read (a property, a reply, a signal argument).
        what: String,
        /// The expected D-Bus signature.
        expected: String,
        /// The signature found.
        found: String,
    },
    /// A bus name, object path, interface or member name is invalid.
    InvalidName(String),
    /// The handle's object, interface or bus connection is gone.
    Gone(String),
    /// Any other failure of the transport, the protocol or marshalling.
    Bus(zbus::Error),
}

impl Error {
    /// The D-Bus error name of an error reply.
    pub fn error_name(&self) -> Option<&str> {
        match self {
            Error::Method { name, .. } => Some(name),
            _ => None,
        }
    }

    /// Whether the reply was `org.freedesktop.DBus.Error.ServiceUnknown` or
    /// `NameHasNoOwner` (nobody owns the destination).
    pub fn is_no_owner(&self) -> bool {
        matches!(
            self.error_name(),
            Some(
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            )
        )
    }

    /// Whether the reply was `UnknownMethod`, `UnknownObject`,
    /// `UnknownInterface` or `UnknownProperty` (the peer lacks what was
    /// asked for).
    pub fn is_unknown(&self) -> bool {
        matches!(
            self.error_name(),
            Some(
                "org.freedesktop.DBus.Error.UnknownMethod"
                    | "org.freedesktop.DBus.Error.UnknownObject"
                    | "org.freedesktop.DBus.Error.UnknownInterface"
                    | "org.freedesktop.DBus.Error.UnknownProperty"
            )
        )
    }

    /// A [`Error::Type`] for `what`.
    pub fn wrong_type(what: &str, expected: &str, found: &str) -> Error {
        Error::Type {
            what: what.to_owned(),
            expected: expected.to_owned(),
            found: found.to_owned(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Method {
                name,
                message: Some(message),
            } => write!(f, "{name}: {message}"),
            Error::Method {
                name,
                message: None,
            } => write!(f, "{name}"),
            Error::Timeout => write!(f, "the D-Bus call timed out"),
            Error::Type {
                what,
                expected,
                found,
            } => write!(f, "{what}: expected type {expected}, found {found}"),
            Error::InvalidName(message) => write!(f, "invalid D-Bus name: {message}"),
            Error::Gone(what) => write!(f, "{what} is gone"),
            Error::Bus(error) => write!(f, "D-Bus: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bus(error) => Some(error),
            _ => None,
        }
    }
}

impl From<zbus::Error> for Error {
    fn from(error: zbus::Error) -> Error {
        match error {
            zbus::Error::MethodError(name, message, _) => Error::Method {
                name: name.to_string(),
                message,
            },
            zbus::Error::FDO(error) => Error::from(*error),
            zbus::Error::InputOutput(io) if io.kind() == io::ErrorKind::TimedOut => Error::Timeout,
            zbus::Error::Names(error) => Error::InvalidName(error.to_string()),
            other => Error::Bus(other),
        }
    }
}

impl From<zbus::fdo::Error> for Error {
    fn from(error: zbus::fdo::Error) -> Error {
        use zbus::DBusError;
        match error {
            zbus::fdo::Error::ZBus(error) => Error::from(error),
            other => Error::Method {
                name: other.name().to_string(),
                message: other.description().map(str::to_owned),
            },
        }
    }
}

impl From<zbus::zvariant::Error> for Error {
    fn from(error: zbus::zvariant::Error) -> Error {
        Error::Bus(zbus::Error::Variant(error))
    }
}

impl From<zbus::names::Error> for Error {
    fn from(error: zbus::names::Error) -> Error {
        Error::InvalidName(error.to_string())
    }
}

impl From<Error> for zbus::fdo::Error {
    /// For interface code that forwards a failure as its reply: method
    /// errors keep their name, everything else becomes `Failed`.
    fn from(error: Error) -> zbus::fdo::Error {
        match error {
            Error::Timeout => zbus::fdo::Error::TimedOut("the call timed out".into()),
            Error::Bus(error) => zbus::fdo::Error::ZBus(error),
            other => zbus::fdo::Error::Failed(other.to_string()),
        }
    }
}
