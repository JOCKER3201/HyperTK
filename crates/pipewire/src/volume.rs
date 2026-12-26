//! HyperTK, no upstream counterpart: PipeWire's volume curve and channel
//! helpers for the audio model. Owner: pipewire-audio.
//!
//! PipeWire's `channelVolumes` are linear amplitude factors (`props.h`:
//! "0.0 is silence, 1.0 is without attenuation"). Volume controls show the
//! cubic root of that ("cubic" scale: WirePlumber's mixer API and `wpctl`
//! use it by default; Quickshell's `PwNodeAudio.volumes` are
//! `cbrt(linear)`, MPD measured the same curve), so a slider at 50 % sets
//! a linear factor of 0.125.

use crate::spa::AudioChannel;

/// The linear factor of a slider value: `max(value, 0)³`.
pub fn cubic_to_linear(value: f32) -> f32 {
    // `max` also maps NaN to 0.
    let value = value.max(0.0);
    value * value * value
}

/// The slider value of a linear factor: `cbrt(max(linear, 0))`.
pub fn linear_to_cubic(linear: f32) -> f32 {
    linear.max(0.0).cbrt()
}

/// The mean of the values (0 for none): Quickshell's `volume`.
pub fn average(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f32>() / values.len() as f32
}

/// The channel values for a new average (Quickshell's
/// `setAverageVolume`): every value scaled by `target / average(current)`,
/// or all set to `target` when the current average is 0; negative targets
/// count as 0. An empty `current` gives an empty result.
pub fn scale_to_average(current: &[f32], target: f32) -> Vec<f32> {
    let target = target.max(0.0);
    let mean = average(current);
    if mean > 0.0 {
        let factor = target / mean;
        current.iter().map(|value| value * factor).collect()
    } else {
        vec![target; current.len()]
    }
}

/// The channel positions assumed for `count` channels when a node sends no
/// `channelMap` (the layouts Quickshell assumes, SPA's default positions):
/// 1 `Mono`; 2 FL FR; 3 FL FR LFE; 4 FL FR RL RR; 5 FL FR FC SL SR; 6 FL FR
/// FC LFE SL SR; 7 FL FR FC RL RR SL SR; 8 FL FR FC LFE RL RR SL SR; other
/// counts `Unknown` for every channel.
pub fn default_channel_map(count: usize) -> Vec<AudioChannel> {
    use AudioChannel::{
        FrontCenter as FC, FrontLeft as FL, FrontRight as FR, LowFrequency as LFE, Mono,
        RearLeft as RL, RearRight as RR, SideLeft as SL, SideRight as SR,
    };
    match count {
        1 => vec![Mono],
        2 => vec![FL, FR],
        3 => vec![FL, FR, LFE],
        4 => vec![FL, FR, RL, RR],
        5 => vec![FL, FR, FC, SL, SR],
        6 => vec![FL, FR, FC, LFE, SL, SR],
        7 => vec![FL, FR, FC, RL, RR, SL, SR],
        8 => vec![FL, FR, FC, LFE, RL, RR, SL, SR],
        _ => vec![AudioChannel::Unknown; count],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_curve_matches_the_documented_values() {
        // props.h: linear factors; wpctl / Quickshell: cubic root.
        assert_eq!(cubic_to_linear(0.5), 0.125);
        assert_eq!(linear_to_cubic(0.125), 0.5);
        assert_eq!(cubic_to_linear(1.0), 1.0);
        assert_eq!(linear_to_cubic(1.0), 1.0);
        assert_eq!(cubic_to_linear(0.0), 0.0);
        assert_eq!(linear_to_cubic(0.0), 0.0);
        // Above 1 (amplification) stays on the same curve.
        assert_eq!(cubic_to_linear(2.0), 8.0);
        assert_eq!(linear_to_cubic(8.0), 2.0);
    }

    #[test]
    fn negative_and_nan_inputs_count_as_zero() {
        assert_eq!(cubic_to_linear(-0.5), 0.0);
        assert_eq!(linear_to_cubic(-0.125), 0.0);
        assert_eq!(cubic_to_linear(f32::NAN), 0.0);
        assert_eq!(linear_to_cubic(f32::NAN), 0.0);
    }

    #[test]
    fn round_trip_is_close() {
        for step in 0..=150 {
            let value = step as f32 / 100.0;
            let back = linear_to_cubic(cubic_to_linear(value));
            assert!((back - value).abs() < 1e-5, "{value} -> {back}");
        }
    }

    #[test]
    fn average_of_values() {
        assert_eq!(average(&[0.5, 0.25]), 0.375);
        assert_eq!(average(&[]), 0.0);
        assert_eq!(average(&[0.7]), 0.7);
    }

    #[test]
    fn scale_to_average_keeps_the_balance() {
        assert_eq!(scale_to_average(&[0.5, 0.25], 0.75), vec![1.0, 0.5]);
        assert_eq!(scale_to_average(&[0.0, 0.0], 0.3), vec![0.3, 0.3]);
        assert_eq!(scale_to_average(&[0.5, 0.25], -1.0), vec![0.0, 0.0]);
        assert_eq!(scale_to_average(&[], 0.5), Vec::<f32>::new());
        assert_eq!(scale_to_average(&[0.4, 0.4], 0.2), vec![0.2, 0.2]);
    }

    #[test]
    fn default_maps_follow_spa_positions() {
        use AudioChannel::*;
        assert_eq!(default_channel_map(0), Vec::<AudioChannel>::new());
        assert_eq!(default_channel_map(1), vec![Mono]);
        assert_eq!(default_channel_map(2), vec![FrontLeft, FrontRight]);
        assert_eq!(
            default_channel_map(3),
            vec![FrontLeft, FrontRight, LowFrequency]
        );
        assert_eq!(
            default_channel_map(4),
            vec![FrontLeft, FrontRight, RearLeft, RearRight]
        );
        assert_eq!(
            default_channel_map(5),
            vec![FrontLeft, FrontRight, FrontCenter, SideLeft, SideRight]
        );
        assert_eq!(
            default_channel_map(6),
            vec![
                FrontLeft,
                FrontRight,
                FrontCenter,
                LowFrequency,
                SideLeft,
                SideRight
            ]
        );
        assert_eq!(
            default_channel_map(7),
            vec![
                FrontLeft,
                FrontRight,
                FrontCenter,
                RearLeft,
                RearRight,
                SideLeft,
                SideRight
            ]
        );
        assert_eq!(
            default_channel_map(8),
            vec![
                FrontLeft,
                FrontRight,
                FrontCenter,
                LowFrequency,
                RearLeft,
                RearRight,
                SideLeft,
                SideRight
            ]
        );
        assert_eq!(default_channel_map(9), vec![Unknown; 9]);
    }
}
