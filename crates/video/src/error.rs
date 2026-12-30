// HyperTK, no upstream counterpart.
//! The crate's error types, one per part plus the player's [`Error`].
//!
//! Final in the contract phase (architect-owned): every part returns its
//! own type, and the player's wraps them, without a part depending on
//! another's stub. Input from files is never a reason to panic (docs/API.md
//! section 2).

use std::fmt;
use std::io;

use hyperwm_vulkan::vk;

/// A failure of the demuxers (`container`).
#[derive(Debug)]
pub enum ContainerError {
    /// Reading the file failed.
    Io(io::Error),
    /// Neither ISO BMFF nor EBML (Matroska/WebM): "not a video file".
    NotRecognized,
    /// The structure is broken at `offset` (a size past its parent, a
    /// truncated table, an impossible value); `what` says which.
    Malformed {
        /// Byte offset of the box or element.
        offset: u64,
        /// What is wrong, for logs and notices.
        what: String,
    },
    /// A limit of the demuxers was exceeded (nesting depth, table entries,
    /// packet size: `container::limits`).
    Limit(String),
    /// Valid but not supported: encrypted tracks, compressed Matroska
    /// content other than header stripping, ...
    Unsupported(String),
    /// The file has no video track.
    NoVideoTrack,
}

impl fmt::Display for ContainerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContainerError::Io(e) => write!(f, "{e}"),
            ContainerError::NotRecognized => f.write_str("not a video file"),
            ContainerError::Malformed { offset, what } => {
                write!(f, "broken file at byte {offset}: {what}")
            }
            ContainerError::Limit(what) => write!(f, "file exceeds a limit: {what}"),
            ContainerError::Unsupported(what) => write!(f, "{what} is not supported"),
            ContainerError::NoVideoTrack => f.write_str("the file has no video track"),
        }
    }
}

impl std::error::Error for ContainerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ContainerError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ContainerError {
    fn from(e: io::Error) -> ContainerError {
        ContainerError::Io(e)
    }
}

/// A failure of the bitstream parsers (`bitstream`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BitstreamError {
    /// The data ended inside a syntax structure.
    Truncated,
    /// A syntax element has a value the specification forbids; the string
    /// names the element (spec name) and the value.
    Invalid(String),
    /// Valid but outside what the decoders support (a profile, interlacing,
    /// large-scale tiles, ...).
    Unsupported(String),
    /// A unit refers to a parameter set (or sequence header) that was not
    /// received.
    MissingParameterSet {
        /// "SPS", "PPS", "VPS" or "sequence header".
        kind: &'static str,
        /// Its id.
        id: u32,
    },
}

impl fmt::Display for BitstreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BitstreamError::Truncated => f.write_str("truncated bitstream"),
            BitstreamError::Invalid(what) => write!(f, "invalid bitstream: {what}"),
            BitstreamError::Unsupported(what) => write!(f, "{what} is not supported"),
            BitstreamError::MissingParameterSet { kind, id } => {
                write!(f, "missing {kind} {id}")
            }
        }
    }
}

impl std::error::Error for BitstreamError {}

/// A failure of decoding (`decode`).
#[derive(Debug)]
pub enum DecodeError {
    /// A Vulkan call failed.
    Vulkan(hyperwm_vulkan::Error),
    /// The device has no queue family with `VK_QUEUE_VIDEO_DECODE_BIT_KHR`
    /// or lacks the video extensions.
    NoVideoDecode,
    /// The device cannot decode this stream; the string is the notice's
    /// reason ("the graphics hardware cannot decode H.265 Main 10").
    Unsupported(String),
    /// The stream could not be parsed.
    Bitstream(BitstreamError),
    /// No output picture became free within the wait bound (the consumer
    /// holds every picture).
    Stalled,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Vulkan(e) => write!(f, "{e}"),
            DecodeError::NoVideoDecode => {
                f.write_str("the graphics hardware has no Vulkan video decoder")
            }
            DecodeError::Unsupported(reason) => f.write_str(reason),
            DecodeError::Bitstream(e) => write!(f, "{e}"),
            DecodeError::Stalled => f.write_str("no free output picture"),
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DecodeError::Vulkan(e) => Some(e),
            DecodeError::Bitstream(e) => Some(e),
            _ => None,
        }
    }
}

impl From<hyperwm_vulkan::Error> for DecodeError {
    fn from(e: hyperwm_vulkan::Error) -> DecodeError {
        DecodeError::Vulkan(e)
    }
}

impl From<vk::Result> for DecodeError {
    fn from(r: vk::Result) -> DecodeError {
        DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(r))
    }
}

impl From<BitstreamError> for DecodeError {
    fn from(e: BitstreamError) -> DecodeError {
        DecodeError::Bitstream(e)
    }
}

/// A failure of the player (`player`).
#[derive(Debug)]
pub enum Error {
    /// The container.
    Container(ContainerError),
    /// The bitstream.
    Bitstream(BitstreamError),
    /// Decoding.
    Decode(DecodeError),
    /// A Vulkan call of the player (conversion, outputs).
    Vulkan(hyperwm_vulkan::Error),
    /// The subsurface output's presentation.
    Present(hypertk_present::Error),
    /// The scene output's textures.
    Render(hypertk_render::Error),
    /// A system call or the Wayland connection.
    Io(io::Error),
    /// Something the compositor, the device or the stream does not offer
    /// (no `wl_subcompositor`, no sync-file export, ...).
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Container(e) => write!(f, "{e}"),
            Error::Bitstream(e) => write!(f, "{e}"),
            Error::Decode(e) => write!(f, "{e}"),
            Error::Vulkan(e) => write!(f, "{e}"),
            Error::Present(e) => write!(f, "{e}"),
            Error::Render(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Unsupported(what) => write!(f, "{what} is not supported"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Container(e) => Some(e),
            Error::Bitstream(e) => Some(e),
            Error::Decode(e) => Some(e),
            Error::Vulkan(e) => Some(e),
            Error::Present(e) => Some(e),
            Error::Render(e) => Some(e),
            Error::Io(e) => Some(e),
            Error::Unsupported(_) => None,
        }
    }
}

impl From<ContainerError> for Error {
    fn from(e: ContainerError) -> Error {
        Error::Container(e)
    }
}

impl From<BitstreamError> for Error {
    fn from(e: BitstreamError) -> Error {
        Error::Bitstream(e)
    }
}

impl From<DecodeError> for Error {
    fn from(e: DecodeError) -> Error {
        Error::Decode(e)
    }
}

impl From<hyperwm_vulkan::Error> for Error {
    fn from(e: hyperwm_vulkan::Error) -> Error {
        Error::Vulkan(e)
    }
}

impl From<vk::Result> for Error {
    fn from(r: vk::Result) -> Error {
        Error::Vulkan(hyperwm_vulkan::Error::Vk(r))
    }
}

impl From<hypertk_present::Error> for Error {
    fn from(e: hypertk_present::Error) -> Error {
        Error::Present(e)
    }
}

impl From<hypertk_render::Error> for Error {
    fn from(e: hypertk_render::Error) -> Error {
        Error::Render(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}
