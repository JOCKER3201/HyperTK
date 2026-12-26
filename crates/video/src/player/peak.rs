// HyperTK, no upstream counterpart: dynamic peak detection by a compute
// pass, an own design (block averages, exponential smoothing, scene-change
// reset). Owner: video-player.
//! Peak detection: each decoded HDR frame's brightness, measured on the GPU
//! before its first conversion, smoothed over frames, and used as the
//! source peak of the tone curve when [`crate::player::HdrSettings::peak_detection`]
//! is on.
//!
//! **Measurement** (one compute dispatch per decoded frame, sampling the
//! picture through the converter's Y′CbCr sampler): each pixel's linear
//! luminance in cd/m² (PQ EOTF of R′G′B′, HLG through the OOTF at 1000
//! cd/m²; Y with the content primaries' coefficients, BT.2020: 0.2627,
//! 0.6780, 0.0593); the mean of each 8×8 block of the visible picture
//! (blocks at the right and bottom edges average the pixels they have);
//! `frame_peak` = the largest block mean, `frame_average` = the mean of
//! every pixel.
//!
//! **Smoothing** (two dispatches after the measurement, state in a device
//! buffer that the conversion reads and that is never read back during
//! playback: 256 invocations each reduce every 256th block mean to a
//! partial largest mean and total, then one invocation combines them and
//! updates the state): after a reset (a
//! new stream, a loop, `Converter::reset_peak`) both values are taken as
//! measured; afterwards, when `|log2(max(frame_average, 1) / max(average,
//! 1))| > 1` (the frame average doubled or halved: a scene change) both
//! are taken as measured again, else `peak += (frame_peak − peak) / 20`
//! and `average += (frame_average − average) / 20`. The tone curve's
//! source peak is `clamp(peak, 1, 10000)`.

/// Block size of the measurement, in luma samples.
pub const BLOCK_SIZE: u32 = 8;
/// Frames of the exponential smoothing.
pub const SMOOTHING_FRAMES: f32 = 20.0;
/// log2 of the frame-average ratio beyond which a scene change resets the
/// smoothing.
pub const SCENE_CHANGE_LOG2: f32 = 1.0;

/// The detector's state, in cd/m².
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PeakState {
    /// The last measured frame's largest 8×8 block mean.
    pub frame_peak: f32,
    /// The last measured frame's mean.
    pub frame_average: f32,
    /// The smoothed peak.
    pub peak: f32,
    /// The smoothed average.
    pub average: f32,
    /// Frames measured since the last reset.
    pub frames: u32,
}
