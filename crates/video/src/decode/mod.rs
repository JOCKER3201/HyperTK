// HyperTK, no upstream counterpart: decoding with Vulkan Video. Owner:
// video-decode-core (this file, device.rs, session.rs, picture.rs, h264.rs);
// video-decode-hevc-av1 owns h265.rs and av1.rs.
//! Decoding: the video device, sessions, output pictures and the three
//! codec decoders behind one [`Decoder`] trait.
//!
//! **Flow.** The player's decoding thread creates a decoder with
//! [`create_decoder`] for the demuxer's track, feeds it packets in decode
//! order ([`Decoder::decode`]) and takes frames in output order
//! ([`Decoder::next_frame`]) as they become ready; at the end of the file
//! [`Decoder::flush`] releases the frames still held for reordering; for a
//! loop or seek [`Decoder::reset`] forgets every picture (the next packet
//! is a keyframe). The frames ([`DecodedFrame`]) go to the main thread,
//! which converts them on the same device's graphics queue.
//!
//! **Output order and timestamps.** H.264: the bumping process of C.4.5.3
//! with the DPB size of `Sps::max_dpb_frames` and
//! `Sps::num_reorder_frames` (a picture is output once more than
//! `num_reorder_frames` pictures wait, at an IDR or MMCO 5 every waiting
//! picture first unless `no_output_of_prior_pics_flag`, and at the end).
//! H.265: C.5.2 with `sps_max_num_reorder_pics`,
//! `SpsMaxLatencyPictures` and `sps_max_dec_pic_buffering` of the highest
//! sub-layer, `pic_output_flag`, and RASL pictures after an IRAP with
//! `NoRaslOutputFlag` 1 (the first picture, after a reset, after an end of
//! sequence) neither decoded nor output, as ffmpeg skips them. AV1: frames
//! with `show_frame`, and `show_existing_frame` showing a slot's frame
//! (its output picture is kept while it is in a slot and may still be
//! shown). Each frame carries the `pts` of the packet that produced its
//! picture (H.264/H.265: the access unit; AV1: the temporal unit with the
//! shown frame, so `show_existing_frame` frames carry their own packet's).
//!
//! **Errors.** A packet that fails to parse, or a picture whose references
//! are missing, is dropped with a warning; the decoder then waits for the
//! next random access point (IDR, IRAP, key frame) and `decode` returns
//! `Ok`; so does a picture whose decode fails with a Vulkan error other
//! than device loss (contract section 6). Fatal errors are returned:
//! device loss, [`DecodeError::Unsupported`] (a parameter set switches to
//! a format the device cannot decode), [`DecodeError::Stalled`].
//!
//! **Colour.** Each frame's [`DecodedFrame::color`] is the active
//! parameter set's / sequence header's description over the track's
//! ([`ColorInfo::or`]); [`DecodedFrame::hdr`] the latest SEI / metadata
//! OBU values over the track's ([`HdrMetadata::or`]).

pub mod av1;
pub mod device;
pub mod h264;
pub mod h265;
pub mod picture;
pub mod session;

pub use device::{DecodeCapabilities, DeviceFeatures, ProfileSupport, VideoDevice, VideoQueue};
pub use picture::{OutputPicture, PlanarFrame, SemaphorePoint, upload_picture};
pub use session::{
    CodecPicture, DecodePicture, DecodeSession, ReferenceInfo, SessionConfig, SessionParameters,
};

use std::time::Duration;

use crate::error::DecodeError;
use crate::types::{Codec, ColorInfo, HdrMetadata, Packet, StreamFormat, TimeBase, TrackInfo};

/// One decoded frame in output order.
#[derive(Debug)]
pub struct DecodedFrame {
    /// The picture.
    pub picture: OutputPicture,
    /// Presentation timestamp in ticks of `time_base`.
    pub pts: i64,
    /// Duration in ticks, when the packet had one.
    pub duration: Option<i64>,
    /// The track's time base.
    pub time_base: TimeBase,
    /// The colour description.
    pub color: ColorInfo,
    /// The HDR metadata.
    pub hdr: HdrMetadata,
    /// Sample aspect ratio: the track's ([`TrackInfo::sample_aspect`]) over
    /// the H.264/H.265 VUI's (1:1 when neither says).
    pub sample_aspect: (u32, u32),
    /// A random access point (IDR, IRAP, key frame).
    pub keyframe: bool,
    /// Pictures decoded before this one since the decoder was created or
    /// reset (for tests: which coded picture this is).
    pub decode_index: u64,
}

/// What a decoder is created for.
#[derive(Clone, PartialEq, Debug)]
pub struct DecoderConfig {
    /// The track (codec, configuration record, time base, container
    /// colour and HDR metadata).
    pub track: TrackInfo,
    /// Output pictures the consumer may hold at once beyond what the codec
    /// holds for reordering (the player's queue; default 4).
    pub extra_pictures: u32,
}

impl DecoderConfig {
    /// For `track`, with 4 extra pictures.
    pub fn new(track: TrackInfo) -> DecoderConfig {
        DecoderConfig {
            track,
            extra_pictures: 4,
        }
    }
}

/// A codec decoder (module docs). `Send`: it lives on the decoding thread.
pub trait Decoder: Send {
    /// The codec.
    fn codec(&self) -> Codec;

    /// The stream format, once the parameter sets or sequence header are
    /// known.
    fn format(&self) -> Option<StreamFormat>;

    /// Decodes one packet (one access unit / temporal unit, decode order).
    fn decode(&mut self, packet: &Packet) -> Result<(), DecodeError>;

    /// The next frame in output order, if one is ready.
    fn next_frame(&mut self) -> Option<DecodedFrame>;

    /// End of stream: every held picture becomes output.
    fn flush(&mut self) -> Result<(), DecodeError>;

    /// Forgets every picture and the reference state (a loop or seek
    /// follows); keeps the session and the parameter sets.
    fn reset(&mut self);

    /// Blocks up to `timeout` until a decode would not wait for an output
    /// picture; whether it would not.
    fn wait_for_capacity(&self, timeout: Duration) -> bool;
}

/// The decoder for `config.track`'s codec: [`h264::H264Decoder`],
/// [`h265::H265Decoder`] or [`av1::Av1Decoder`].
/// [`DecodeError::Unsupported`] for another codec (the reason names the
/// track's codec id), [`DecodeError::NoVideoDecode`] without a decode
/// queue.
pub fn create_decoder(
    device: &VideoDevice,
    config: &DecoderConfig,
) -> Result<Box<dyn Decoder>, DecodeError> {
    let Some(codec) = config.track.codec else {
        return Err(DecodeError::Unsupported(format!(
            "{} video is not supported",
            config.track.codec_id
        )));
    };
    if device.decode_queue().is_none() {
        return Err(DecodeError::NoVideoDecode);
    }
    Ok(match codec {
        Codec::H264 => Box::new(h264::H264Decoder::new(device, config)?),
        Codec::H265 => Box::new(h265::H265Decoder::new(device, config)?),
        Codec::Av1 => Box::new(av1::Av1Decoder::new(device, config)?),
    })
}
