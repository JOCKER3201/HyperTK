//! HyperTK, no upstream counterpart: errors of the Vulkan layer.

use std::fmt;
use std::io;

use ash::vk;

/// An error of the Vulkan layer.
#[derive(Debug)]
pub enum Error {
    /// The Vulkan loader could not be opened.
    Loader(String),
    /// A Vulkan call failed.
    Vulkan(vk::Result),
    /// No physical device fits (Vulkan 1.3, the required extensions, the
    /// requested DRM node).
    NoSuitableDevice(String),
    /// A required extension or feature is missing.
    Missing(String),
    /// A format, modifier or usage the device does not support.
    Unsupported(String),
    /// A system call failed (DRM ioctls, sync files).
    Io(io::Error),
}

/// `Result` with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Loader(m) => write!(f, "cannot load Vulkan: {m}"),
            Error::Vulkan(r) => write!(f, "Vulkan error: {r}"),
            Error::NoSuitableDevice(m) => write!(f, "no suitable Vulkan device: {m}"),
            Error::Missing(m) => write!(f, "missing Vulkan support: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Vulkan(r) => Some(r),
            _ => None,
        }
    }
}

impl From<vk::Result> for Error {
    fn from(r: vk::Result) -> Error {
        Error::Vulkan(r)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}
