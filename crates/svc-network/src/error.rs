//! HyperTK, no upstream counterpart: the errors of `hypertk-svc-network`.

use std::fmt;

use crate::types::DeviceStateReason;

/// What can go wrong.
#[derive(Clone, Debug)]
pub enum Error {
    /// A D-Bus failure; NetworkManager's error replies keep their names
    /// (`org.freedesktop.NetworkManager.*`, see
    /// [`hypertk_dbus::Error::error_name`]).
    Dbus(hypertk_dbus::Error),
    /// NetworkManager is not on the bus (its name has no owner), or the
    /// service has not loaded its objects yet.
    Unavailable,
    /// An argument checked here before anything is sent: an SSID of 0 or
    /// more than 32 bytes, a WPA passphrase that is not 8 to 63 printable
    /// ASCII characters, a security type this service cannot connect to
    /// without a saved profile (enterprise networks), a profile that is not
    /// a VPN or not an access point profile.
    InvalidArgument(String),
    /// The object (a device, access point or connection, by path or uuid)
    /// does not exist (any more).
    NotFound(String),
    /// A device lacks a capability that is needed (no Wi-Fi device, no
    /// access point mode for the hotspot).
    Unsupported(String),
    /// An activation ended in the device's `Failed` state (the reason from
    /// `Device.StateChanged`).
    ActivationFailed(DeviceStateReason),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Dbus(e) => write!(f, "{e}"),
            Error::Unavailable => f.write_str("NetworkManager is not available"),
            Error::InvalidArgument(what) => write!(f, "invalid argument: {what}"),
            Error::NotFound(what) => write!(f, "not found: {what}"),
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
            Error::ActivationFailed(reason) => write!(f, "activation failed: {reason:?}"),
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
