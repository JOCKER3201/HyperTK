// HyperTK, no upstream counterpart: SEI message syntax shared by H.264 and
// H.265, written from ITU-T H.264 (08/2021) 7.3.2.3.1 and D.1 (sei_message,
// recovery point, mastering display colour volume, content light level)
// and ITU-T H.265 (09/2023) 7.3.5 and D.2.
//! The `sei_message()` loop and the HDR payloads both codecs share.

use crate::bitstream::reader::BitReader;
use crate::error::BitstreamError;
use crate::types::{ContentLightLevel, HdrMetadata, MasteringDisplay};

/// A payload the parsers keep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Payload {
    /// Payload type 137.
    Mdcv {
        x: [u16; 3],
        y: [u16; 3],
        white: (u16, u16),
        max: u32,
        min: u32,
    },
    /// Payload type 144.
    Cll { max_cll: u16, max_fall: u16 },
    /// Payload type 6 (H.264 only).
    RecoveryPoint {
        recovery_frame_cnt: u32,
        exact_match_flag: bool,
        broken_link_flag: bool,
    },
    /// Anything else.
    Other(u32),
}

/// Reads one `ff_byte`-extended value (payload type or size).
fn extended_byte(r: &mut BitReader<'_, '_>, last_name: &str) -> Result<u32, BitstreamError> {
    let mut value = 0u32;
    loop {
        let byte = r.read(8)? as u32;
        if byte == 0xFF {
            r.record("ff_byte", &[], 255);
            value = value
                .checked_add(255)
                .ok_or_else(|| BitstreamError::Invalid("SEI value too large".into()))?;
        } else {
            r.record(last_name, &[], i64::from(byte));
            return Ok(value + byte);
        }
    }
}

/// Parses the SEI messages of an SEI RBSP (the reader after the NAL unit
/// header). `recovery_point` parses payload type 6 (H.264's syntax).
pub(crate) fn parse_messages(
    r: &mut BitReader<'_, '_>,
    recovery_point: bool,
) -> Result<Vec<Payload>, BitstreamError> {
    let mut messages = Vec::new();
    while r.more_rbsp_data() {
        let payload_type = extended_byte(r, "last_payload_type_byte")?;
        let payload_size = extended_byte(r, "last_payload_size_byte")? as usize;
        let start = r.position();
        let end = payload_size
            .checked_mul(8)
            .and_then(|bits| start.checked_add(bits))
            .ok_or(BitstreamError::Truncated)?;
        if end > r.position() + r.bits_left() {
            return Err(BitstreamError::Truncated);
        }
        let payload = match payload_type {
            137 => {
                let mut x = [0u16; 3];
                let mut y = [0u16; 3];
                for c in 0..3 {
                    x[c] = r.fi(16, "display_primaries_x", &[c as u32])? as u16;
                    y[c] = r.fi(16, "display_primaries_y", &[c as u32])? as u16;
                }
                let wx = r.f(16, "white_point_x")? as u16;
                let wy = r.f(16, "white_point_y")? as u16;
                let max = r.f(32, "max_display_mastering_luminance")?;
                let min = r.f(32, "min_display_mastering_luminance")?;
                Payload::Mdcv {
                    x,
                    y,
                    white: (wx, wy),
                    max,
                    min,
                }
            }
            144 => {
                let max_cll = r.f(16, "max_content_light_level")? as u16;
                let max_fall = r.f(16, "max_pic_average_light_level")? as u16;
                Payload::Cll { max_cll, max_fall }
            }
            6 if recovery_point => {
                let recovery_frame_cnt = r.ue("recovery_frame_cnt")?;
                let exact_match_flag = r.flag("exact_match_flag")?;
                let broken_link_flag = r.flag("broken_link_flag")?;
                r.f(2, "changing_slice_group_idc")?;
                Payload::RecoveryPoint {
                    recovery_frame_cnt,
                    exact_match_flag,
                    broken_link_flag,
                }
            }
            other => Payload::Other(other),
        };
        if r.position() > end {
            return Err(BitstreamError::Invalid(format!(
                "SEI payload {payload_type} larger than its payloadSize {payload_size}"
            )));
        }
        r.seek(end)?;
        messages.push(payload);
    }
    Ok(messages)
}

/// The HDR metadata of MDCV/CLL payloads (the first of each): primaries
/// reordered to red (largest x), green (largest y of the rest), blue;
/// chromaticities in 0.00002 units, luminances in 0.0001 cd/m².
pub(crate) fn hdr_metadata(payloads: impl Iterator<Item = Payload>) -> HdrMetadata {
    let mut hdr = HdrMetadata::default();
    for payload in payloads {
        match payload {
            Payload::Mdcv {
                x,
                y,
                white,
                max,
                min,
            } if hdr.mastering.is_none() => {
                let red = (0..3)
                    .max_by_key(|&i| (x[i], std::cmp::Reverse(i)))
                    .unwrap_or(0);
                let green = (0..3)
                    .filter(|&i| i != red)
                    .max_by_key(|&i| (y[i], std::cmp::Reverse(i)))
                    .unwrap_or(1);
                let blue = 3 - red - green;
                let xy = |i: usize| (f64::from(x[i]) * 0.00002, f64::from(y[i]) * 0.00002);
                hdr.mastering = Some(MasteringDisplay {
                    primaries: [xy(red), xy(green), xy(blue)],
                    white_point: (f64::from(white.0) * 0.00002, f64::from(white.1) * 0.00002),
                    max_luminance: f64::from(max) * 0.0001,
                    min_luminance: f64::from(min) * 0.0001,
                });
            }
            Payload::Cll { max_cll, max_fall } if hdr.content_light.is_none() => {
                hdr.content_light = Some(ContentLightLevel { max_cll, max_fall });
            }
            _ => {}
        }
    }
    hdr
}
