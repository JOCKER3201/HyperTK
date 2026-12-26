// HyperTK, no upstream counterpart: bitstream parsers written from ITU-T
// H.264 (08/2021), ITU-T H.265 (09/2023) and the AV1 Bitstream & Decoding
// Process Specification (1.0.0 with Errata 1), and the Vulkan Video std
// headers (vulkan_video_codec_*std*.h, Apache-2.0 OR MIT, through ash).
// Mesa's src/vulkan/runtime/vk_video.c (MIT) shows how drivers read the
// std structures. Owner: video-bitstream.
//! Parsers for H.264, H.265 and AV1, and the std structures of Vulkan Video
//! they fill.
//!
//! - [`h264`], [`h265`]: NAL unit headers, parameter sets (stored by id in a
//!   `ParameterSets`), slice (segment) headers, the SEI messages that matter
//!   (mastering display colour volume, content light level, recovery
//!   point), the configuration records `avcC` and `hvcC`.
//! - [`av1`]: OBUs (low-overhead format), the sequence header, frame headers
//!   with the reference state the spec's parsing process keeps, tile
//!   groups with each tile's position and size, metadata OBUs (HDR CLL,
//!   HDR MDCV), the `av1C` record.
//! - Owners of std structures (`SpsStd`, `PpsStd`, `VpsStd`, `SequenceStd`,
//!   `PictureStd`): plain `Send` data whose `raw()` builds the
//!   `ash::vk::native::StdVideo*` structure with pointers into the owner
//!   ([`crate::types::Std`]); the decoders hand them to Vulkan.
//!
//! **Values.** Struct fields use the specification's syntax element names in
//! snake case; `_minus1`/`_minus8`/`_plus1` elements are stored as the
//! value they code (documented per field), absent elements as their
//! inferred value. Units that refer to a missing parameter set fail with
//! [`BitstreamError::MissingParameterSet`]; out-of-range values with
//! [`BitstreamError::Invalid`]; data that ends early with
//! [`BitstreamError::Truncated`]. Nothing panics on any input.
//!
//! **Tests** compare every parsed syntax element with ffmpeg's
//! `trace_headers` bitstream filter on streams made at test time: the
//! parse entry points take an optional [`Trace`] that records each element
//! as the specification names it, in bitstream order. Where ffmpeg's
//! trace names or groups an element differently, the [`Trace`] follows
//! ffmpeg (so that the lists compare one to one); the exceptions are
//! listed on [`Trace`].
//!
//! **Std structure conventions** (where the Vulkan headers leave room):
//! H.264 scaling lists are handed over resolved with the fall-back rules
//! of table 7-2 (every list present, none "use default"; the PPS's flag set
//! whenever the SPS or the PPS has a matrix); H.265 short-term RPS
//! candidates carry the derived explicit lists as well as the inter
//! prediction syntax, and an SPS with `scaling_list_enabled_flag` but no
//! `scaling_list_data()` points at the default lists; AV1
//! `LoopRestorationSize` is `log2(size) − 5`, CDEF secondary strengths are
//! the coded values (0 to 3), `expectedFrameId` is indexed by reference
//! frame name like `OrderHints` (entry 0 unused), and the film grain
//! structure is zero when `apply_grain` is 0.

pub mod av1;
pub mod h264;
pub mod h265;

mod reader;
mod sei;

use crate::error::BitstreamError;

/// Syntax elements in parse order, named as the specifications (and
/// ffmpeg's `trace_headers`) name them: `seq_parameter_set_id`,
/// `offset_for_ref_frame[0]`, `delta_poc_s0_minus1[1]`, ... Elements read
/// as one value are recorded with the value read (not the derived one).
///
/// Not recorded: RBSP trailing bits, alignment bits (`byte_alignment()`,
/// AV1 trailing bits), the payload of SEI messages other than mastering
/// display colour volume, content light level and (H.264) recovery point,
/// and anything after a slice (segment) header.
///
/// Recorded as ffmpeg's `trace_headers` records them: H.264
/// `gaps_in_frame_num_allowed_flag`; H.265 VUI `matrix_coefficients`
/// (`matrix_coeffs`), `scaling_list_delta_coeff`, reserved fields longer
/// than 32 bits as two elements (24 bits, then the rest); AV1
/// `delta_q_y_dc.delta_coded` / `delta_q_y_dc.delta_q` (and `_u_dc`,
/// `_u_ac`, `_v_dc`, `_v_ac`), `tx_mode` (the `TxMode` that
/// `tx_mode_select` selects), `tile_cols_log2` and `tile_rows_log2`
/// (always, with the resulting value, for the unary increments),
/// `lr_unit_shift` (with 64×64 superblocks: `lr_unit_shift` +
/// `lr_unit_extra_shift`), `subexp_more_bits` (the number of ones) and
/// `gm_params[ref][idx]` (the decoded subexponential value),
/// `tile_size_bytes_minus1`, `delta_frame_id_minus1[i]`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Trace {
    /// `(name, value)` pairs.
    pub elements: Vec<(String, i64)>,
}

impl Trace {
    /// An empty trace.
    pub fn new() -> Trace {
        Trace::default()
    }

    /// Records one element.
    pub fn push(&mut self, name: impl Into<String>, value: i64) {
        self.elements.push((name.into(), value));
    }

    /// The value of the first element called `name`.
    pub fn get(&self, name: &str) -> Option<i64> {
        self.elements
            .iter()
            .find(|(n, _)| n == name)
            .map(|&(_, v)| v)
    }
}

/// The RBSP of a NAL unit payload: emulation prevention bytes
/// (`00 00 03` → `00 00`) removed. `nal` is the NAL unit without start
/// code; the header bytes are kept.
pub fn unescape_rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0usize;
    for &byte in nal {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// Iterates over the NAL units of a length-prefixed sample (MP4, Matroska:
/// each NAL unit preceded by its size in `length_size` bytes, big endian;
/// `length_size` 1, 2 or 4). Yields each NAL unit as stored (header
/// included, emulation prevention bytes kept); a length past the end of
/// `data` yields [`BitstreamError::Truncated`] once and ends the iteration.
pub fn length_prefixed(data: &[u8], length_size: u8) -> LengthPrefixed<'_> {
    LengthPrefixed {
        data,
        length_size,
        done: false,
    }
}

/// The iterator of [`length_prefixed`].
#[derive(Clone, Debug)]
pub struct LengthPrefixed<'a> {
    data: &'a [u8],
    length_size: u8,
    done: bool,
}

impl<'a> Iterator for LengthPrefixed<'a> {
    type Item = Result<&'a [u8], BitstreamError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.done || self.data.is_empty() {
                return None;
            }
            let size = usize::from(self.length_size);
            if !(1..=4).contains(&size) {
                self.done = true;
                return Some(Err(BitstreamError::Invalid(format!(
                    "NAL length size {size}"
                ))));
            }
            if self.data.len() < size {
                self.done = true;
                return Some(Err(BitstreamError::Truncated));
            }
            let length = self.data[..size]
                .iter()
                .fold(0usize, |acc, &b| (acc << 8) | usize::from(b));
            let rest = &self.data[size..];
            if length > rest.len() {
                self.done = true;
                return Some(Err(BitstreamError::Truncated));
            }
            let (nal, tail) = rest.split_at(length);
            self.data = tail;
            if nal.is_empty() {
                continue;
            }
            return Some(Ok(nal));
        }
    }
}

/// Iterates over the NAL units of an Annex B byte stream (start codes
/// `00 00 01` or `00 00 00 01`); trailing zero bytes of a NAL unit are not
/// part of it.
pub fn annex_b(data: &[u8]) -> AnnexB<'_> {
    AnnexB { data }
}

/// The iterator of [`annex_b`].
#[derive(Clone, Debug)]
pub struct AnnexB<'a> {
    data: &'a [u8],
}

impl<'a> Iterator for AnnexB<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        loop {
            let start = find_start_code(self.data)?;
            let rest = &self.data[start + 3..];
            let end = find_start_code(rest).unwrap_or(rest.len());
            self.data = &rest[end..];
            let mut nal = &rest[..end];
            while let [head @ .., 0] = nal {
                nal = head;
            }
            if !nal.is_empty() {
                return Some(nal);
            }
        }
    }
}

/// The offset of the next `00 00 01` in `data`.
fn find_start_code(data: &[u8]) -> Option<usize> {
    data.windows(3).position(|w| w == [0, 0, 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emulation_prevention_is_removed() {
        assert_eq!(
            unescape_rbsp(&[0x67, 0, 0, 3, 1, 0, 0, 3, 0, 3]),
            vec![0x67, 0, 0, 1, 0, 0, 0, 3]
        );
        assert_eq!(unescape_rbsp(&[0, 0, 0, 3]), vec![0, 0, 0]);
        assert_eq!(unescape_rbsp(&[]), Vec::<u8>::new());
    }

    #[test]
    fn length_prefixed_units() {
        let data = [0, 0, 0, 2, 0x65, 0x88, 0, 0, 0, 1, 0x41];
        let units: Vec<_> = length_prefixed(&data, 4).collect();
        assert_eq!(units, vec![Ok(&[0x65, 0x88][..]), Ok(&[0x41][..])]);
        let short = [0, 0, 0, 9, 1];
        let units: Vec<_> = length_prefixed(&short, 4).collect();
        assert_eq!(units, vec![Err(BitstreamError::Truncated)]);
        let units: Vec<_> = length_prefixed(&[1, 0x09, 0, 5, 1], 1).collect();
        assert_eq!(units, vec![Ok(&[0x09][..]), Err(BitstreamError::Truncated)]);
    }

    #[test]
    fn annex_b_units() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 0, 1, 0x65, 3,
        ];
        let units: Vec<_> = annex_b(&data).collect();
        assert_eq!(units, vec![&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3][..]]);
        assert_eq!(annex_b(&[1, 2, 3]).count(), 0);
        assert_eq!(annex_b(&[0, 0, 1]).count(), 0);
    }

    #[test]
    fn trace_lookup() {
        let mut trace = Trace::new();
        trace.push("a", 1);
        trace.push("a", 2);
        assert_eq!(trace.get("a"), Some(1));
        assert_eq!(trace.get("b"), None);
    }
}
