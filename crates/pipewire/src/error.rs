//! HyperTK, no upstream counterpart: the errors of `hypertk-pipewire`.
//! Owner: pipewire-protocol.

use std::fmt;
use std::sync::Arc;

use crate::pod::PodError;

/// What can go wrong.
#[derive(Clone, Debug)]
pub enum Error {
    /// A system call failed (connecting, reading, writing).
    Io(Arc<std::io::Error>),
    /// No socket could be connected (every candidate of
    /// [`socket_candidates`](crate::socket_candidates) failed; the last
    /// error).
    NoDaemon(Arc<std::io::Error>),
    /// The daemon sent something this client cannot parse (a short message,
    /// a body that is not the expected POD, an unknown opcode for a known
    /// proxy, more fds than announced).
    Protocol(String),
    /// A POD could not be parsed.
    Pod(PodError),
    /// The daemon answered with `core.error(id, seq, res, message)`; `res`
    /// is a negative errno.
    Remote {
        /// The id of the object the error is about.
        id: u32,
        /// The sequence number of the request that failed.
        seq: i32,
        /// The negative errno.
        res: i32,
        /// The daemon's message.
        message: String,
    },
    /// The connection is closed (the daemon went away or
    /// [`Core::disconnect`](crate::Core::disconnect)).
    Disconnected,
    /// No global or bound object with this id, or a global of another type
    /// than the one asked for.
    NotFound(u32),
    /// The audio model has no "default" metadata to write to (yet).
    NoMetadata,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::NoDaemon(e) => write!(f, "no PipeWire daemon: {e}"),
            Error::Protocol(what) => write!(f, "PipeWire protocol error: {what}"),
            Error::Pod(e) => write!(f, "{e}"),
            Error::Remote {
                id,
                seq,
                res,
                message,
            } => {
                write!(
                    f,
                    "PipeWire error on object {id} (seq {seq}, res {res}): {message}"
                )
            }
            Error::Disconnected => f.write_str("disconnected from PipeWire"),
            Error::NotFound(id) => write!(f, "no PipeWire object {id}"),
            Error::NoMetadata => f.write_str("no default metadata"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(Arc::new(e))
    }
}

impl From<PodError> for Error {
    fn from(e: PodError) -> Error {
        Error::Pod(e)
    }
}
