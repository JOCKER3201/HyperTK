//! HyperTK, no upstream counterpart: the errors of the Wayland services
//! (final; written by the contract phase).

use std::fmt;
use std::io;

use hypertk_protocols::BindError;

/// An error of a Wayland service.
#[derive(Debug)]
pub enum Error {
    /// The compositor lacks a global (or a version) the request needs, or a
    /// format or device cannot be used; the message names it.
    Unsupported(String),
    /// Binding a global failed.
    Bind(BindError),
    /// The caller's argument is refused before anything is sent (a CTM
    /// component the compositor would answer with a protocol error, a gamma
    /// ramp of the wrong size, an empty MIME type list).
    Invalid(String),
    /// The compositor refused or ended the request (`failed` of a gamma
    /// control or a capture frame, a cancelled data source, a finished
    /// manager).
    Failed(String),
    /// The object, its global or the connection is gone.
    Gone,
    /// A system call failed (memfd, pipes, reading an offer).
    Io(io::Error),
    /// Vulkan failed (capture buffers).
    Vulkan(hyperwm_vulkan::Error),
    /// The renderer failed (importing a captured frame).
    Render(hypertk_render::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(what) => write!(f, "unsupported: {what}"),
            Error::Bind(error) => write!(f, "{error}"),
            Error::Invalid(what) => write!(f, "invalid: {what}"),
            Error::Failed(what) => write!(f, "the compositor refused: {what}"),
            Error::Gone => write!(f, "the object is gone"),
            Error::Io(error) => write!(f, "{error}"),
            Error::Vulkan(error) => write!(f, "{error}"),
            Error::Render(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Bind(error) => Some(error),
            Error::Io(error) => Some(error),
            Error::Vulkan(error) => Some(error),
            Error::Render(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BindError> for Error {
    fn from(error: BindError) -> Error {
        Error::Bind(error)
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<hyperwm_vulkan::Error> for Error {
    fn from(error: hyperwm_vulkan::Error) -> Error {
        Error::Vulkan(error)
    }
}

impl From<hypertk_render::Error> for Error {
    fn from(error: hypertk_render::Error) -> Error {
        Error::Render(error)
    }
}
