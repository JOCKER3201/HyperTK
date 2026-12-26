//! HyperTK, no upstream counterpart: the errors of `hypertk-svc-pam`
//! (final; written by the contract phase).
//!
//! These are errors of the API calls. How a conversation ended (a wrong
//! password, an expired account, a PAM failure) is an
//! [`Outcome`](crate::Outcome), not an error.

use std::fmt;
use std::io;

/// An error of a call of this crate.
#[derive(Debug)]
pub enum Error {
    /// libpam could not be opened, or it lacks one of the required
    /// symbols; the text is `dlerror()`'s or names the symbol.
    Library(String),
    /// The request was refused before anything started: an empty service
    /// or user, a NUL byte in a string, a configuration directory with a
    /// libpam that has no `pam_start_confdir`.
    Invalid(String),
    /// [`Conversation::respond`](crate::Conversation::respond) while no
    /// prompt waits for an answer; the answer was dropped (and wiped).
    NoPrompt,
    /// The conversation is over (finished or cancelled).
    Finished,
    /// The worker thread or the event loop's channel could not be created.
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Library(what) => write!(f, "libpam: {what}"),
            Error::Invalid(what) => write!(f, "invalid PAM request: {what}"),
            Error::NoPrompt => write!(f, "no PAM prompt is waiting for an answer"),
            Error::Finished => write!(f, "the PAM conversation is over"),
            Error::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}
