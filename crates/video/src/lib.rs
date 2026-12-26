// HyperTK, no upstream counterpart.
//! HyperTK's video player on Vulkan Video: the wallpaper and screensaver
//! videos of hyper-shell (ARCHITECTURE.md section 15). libmpv and FFmpeg are
//! GPL/LGPL; everything here is written from the specifications, Mesa (MIT)
//! and mpvbackground (MIT).
//!
//! The public interface is fixed in `docs/api/hypertk-video.md`; the doc
//! comments of the stubs, module documentation included, are part of that
//! contract.
//!
//! - [`types`], [`error`]: shared data (tracks, packets, time bases, colour
//!   descriptions, HDR metadata, [`Std`]) and the error types.
//! - [`container`]: demuxers for MP4 (ISO BMFF, plain and fragmented) and
//!   Matroska/WebM, written from ISO/IEC 14496-12 and RFC 8794/9559.
//! - [`bitstream`]: H.264, H.265 and AV1 parsers (parameter sets, slice and
//!   frame headers, the HDR SEI and metadata OBUs) that fill Vulkan Video's
//!   std structures.
//! - [`decode`]: the video device (a second logical device on the Vulkan
//!   context's physical device, with a video decode queue), sessions, the
//!   decoded picture buffer, synchronisation and the H.264, H.265 and AV1
//!   decoders.
//! - [`player`]: muted, looping playback on its own clock with frame
//!   pacing, frames as a scene texture ([`hypertk_scene::LiveTexture`]) or
//!   on a subsurface, HDR passthrough or tone mapping with peak detection,
//!   and mpvbackground's notices.
//!
//! Threads: demuxing and decoding run on one worker thread per
//! [`player::Player`]; the player itself, its outputs and the conversion
//! submissions live on the main thread (`!Send`). [`decode::VideoDevice`]
//! is `Send + Sync`.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod bitstream;
pub mod container;
pub mod decode;
pub mod error;
pub mod player;
pub mod types;

pub use error::{BitstreamError, ContainerError, DecodeError, Error};
pub use types::{
    ChromaFormat, ChromaLocation, Codec, ColorInfo, ColorPrimaries, ContainerFormat,
    ContentLightLevel, HdrMetadata, MasteringDisplay, MatrixCoefficients, Packet, Std,
    StreamFormat, TimeBase, TrackInfo, TransferCharacteristics,
};

pub use container::Demuxer;
pub use decode::{DecodeCapabilities, DecodedFrame, Decoder, VideoDevice};
pub use player::{
    DisplayColor, FillMode, HdrMode, HdrSettings, Notice, OutputPath, Player, PlayerEvent,
    PlayerOptions, PlayerState, Role, StreamInfo, SurfaceOutput, SurfaceOutputOptions, ToneMapping,
    VideoContext, WaylandOutputs, probe,
};
