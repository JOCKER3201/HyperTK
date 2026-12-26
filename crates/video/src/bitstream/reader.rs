// HyperTK, no upstream counterpart: the bit reader of the parsers, written
// from the descriptors of ITU-T H.264 (08/2021) and H.265 (09/2023) section
// 7.2 (u(n), ue(v), se(v), more_rbsp_data()) and the AV1 Bitstream &
// Decoding Process Specification (1.0.0 with Errata 1) section 4.10 (f(n),
// uvlc(), le(n), leb128(), su(n), ns(n)).
//! A big-endian bit reader over one buffer that records every syntax
//! element it reads in an optional [`Trace`].

use std::fmt::Write as _;

use crate::bitstream::Trace;
use crate::error::BitstreamError;

/// `Invalid` naming the element and its value.
pub(crate) fn invalid(name: &str, value: impl std::fmt::Display) -> BitstreamError {
    BitstreamError::Invalid(format!("{name} = {value}"))
}

/// Reads bits from `data`, most significant bit first.
pub(crate) struct BitReader<'a, 't> {
    data: &'a [u8],
    /// Position in bits.
    pos: usize,
    /// Position of the RBSP stop bit (`more_rbsp_data`), computed lazily.
    stop_bit: Option<usize>,
    trace: Option<&'t mut Trace>,
}

impl<'a, 't> BitReader<'a, 't> {
    /// A reader at the start of `data`.
    pub(crate) fn new(data: &'a [u8], trace: Option<&'t mut Trace>) -> BitReader<'a, 't> {
        BitReader {
            data,
            pos: 0,
            stop_bit: None,
            trace,
        }
    }

    /// The position in bits.
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Bits left.
    pub(crate) fn bits_left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.pos)
    }

    /// Moves to bit `pos`; [`BitstreamError::Truncated`] past the end.
    pub(crate) fn seek(&mut self, pos: usize) -> Result<(), BitstreamError> {
        if pos > self.data.len() * 8 {
            return Err(BitstreamError::Truncated);
        }
        self.pos = pos;
        Ok(())
    }

    /// Skips `n` bits.
    pub(crate) fn skip(&mut self, n: usize) -> Result<(), BitstreamError> {
        let target = self.pos.checked_add(n).ok_or(BitstreamError::Truncated)?;
        self.seek(target)
    }

    /// Skips to the next byte boundary (nothing recorded).
    pub(crate) fn align(&mut self) -> Result<(), BitstreamError> {
        let rem = self.pos % 8;
        if rem != 0 {
            self.skip(8 - rem)?;
        }
        Ok(())
    }

    /// Records `name` (with `[i]` per index) = `value`; an empty name
    /// records nothing.
    pub(crate) fn record(&mut self, name: &str, idx: &[u32], value: i64) {
        if name.is_empty() {
            return;
        }
        if let Some(trace) = self.trace.as_deref_mut() {
            let mut full = String::with_capacity(name.len() + 4 * idx.len());
            full.push_str(name);
            for i in idx {
                let _ = write!(full, "[{i}]");
            }
            trace.elements.push((full, value));
        }
    }

    /// `n` bits (at most 64) without recording.
    pub(crate) fn read(&mut self, n: u32) -> Result<u64, BitstreamError> {
        debug_assert!(n <= 64);
        if n == 0 {
            return Ok(0);
        }
        if (n as usize) > self.bits_left() {
            return Err(BitstreamError::Truncated);
        }
        let mut value: u64 = 0;
        let mut left = n;
        while left > 0 {
            let byte = self.data[self.pos / 8];
            let offset = (self.pos % 8) as u32;
            let avail = 8 - offset;
            let take = avail.min(left);
            let bits = (u64::from(byte) >> (avail - take)) & ((1u64 << take) - 1);
            value = (value << take) | bits;
            left -= take;
            self.pos += take as usize;
        }
        Ok(value)
    }

    /// `f(n)` / `u(n)`, `n` at most 32, recorded.
    pub(crate) fn f(&mut self, n: u32, name: &str) -> Result<u32, BitstreamError> {
        self.fi(n, name, &[])
    }

    /// `f(n)` with indices.
    pub(crate) fn fi(&mut self, n: u32, name: &str, idx: &[u32]) -> Result<u32, BitstreamError> {
        let value = self.read(n)? as u32;
        self.record(name, idx, i64::from(value));
        Ok(value)
    }

    /// One bit as a flag.
    pub(crate) fn flag(&mut self, name: &str) -> Result<bool, BitstreamError> {
        Ok(self.f(1, name)? != 0)
    }

    /// One bit with indices.
    pub(crate) fn flag_i(&mut self, name: &str, idx: &[u32]) -> Result<bool, BitstreamError> {
        Ok(self.fi(1, name, idx)? != 0)
    }

    /// The value of an exp-Golomb code (not recorded).
    fn exp_golomb(&mut self) -> Result<u32, BitstreamError> {
        let mut zeros = 0u32;
        loop {
            if self.read(1)? == 1 {
                break;
            }
            zeros += 1;
            if zeros > 31 {
                return Err(BitstreamError::Invalid(
                    "exp-Golomb code longer than 32 bits".into(),
                ));
            }
        }
        let rest = self.read(zeros)?;
        Ok(((1u64 << zeros) - 1 + rest) as u32)
    }

    /// `ue(v)`, recorded.
    pub(crate) fn ue(&mut self, name: &str) -> Result<u32, BitstreamError> {
        self.ue_i(name, &[])
    }

    /// `ue(v)` with indices.
    pub(crate) fn ue_i(&mut self, name: &str, idx: &[u32]) -> Result<u32, BitstreamError> {
        let value = self.exp_golomb()?;
        self.record(name, idx, i64::from(value));
        Ok(value)
    }

    /// `ue(v)` that must not exceed `max`.
    pub(crate) fn ue_max(&mut self, name: &str, max: u32) -> Result<u32, BitstreamError> {
        self.ue_max_i(name, &[], max)
    }

    /// `ue(v)` with indices that must not exceed `max`.
    pub(crate) fn ue_max_i(
        &mut self,
        name: &str,
        idx: &[u32],
        max: u32,
    ) -> Result<u32, BitstreamError> {
        let value = self.ue_i(name, idx)?;
        if value > max {
            return Err(invalid(name, value));
        }
        Ok(value)
    }

    /// `se(v)`, recorded.
    pub(crate) fn se(&mut self, name: &str) -> Result<i32, BitstreamError> {
        self.se_i(name, &[])
    }

    /// `se(v)` with indices.
    pub(crate) fn se_i(&mut self, name: &str, idx: &[u32]) -> Result<i32, BitstreamError> {
        let k = i64::from(self.exp_golomb()?);
        let value = if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) };
        self.record(name, idx, value);
        Ok(value as i32)
    }

    /// `se(v)` in `min..=max`.
    pub(crate) fn se_range(
        &mut self,
        name: &str,
        min: i32,
        max: i32,
    ) -> Result<i32, BitstreamError> {
        self.se_range_i(name, &[], min, max)
    }

    /// `se(v)` with indices in `min..=max`.
    pub(crate) fn se_range_i(
        &mut self,
        name: &str,
        idx: &[u32],
        min: i32,
        max: i32,
    ) -> Result<i32, BitstreamError> {
        let value = self.se_i(name, idx)?;
        if value < min || value > max {
            return Err(invalid(name, value));
        }
        Ok(value)
    }

    /// AV1 `su(n)`.
    pub(crate) fn su(&mut self, n: u32, name: &str) -> Result<i32, BitstreamError> {
        self.su_i(n, name, &[])
    }

    /// AV1 `su(n)` with indices.
    pub(crate) fn su_i(&mut self, n: u32, name: &str, idx: &[u32]) -> Result<i32, BitstreamError> {
        let raw = self.read(n)? as i64;
        let sign = 1i64 << (n - 1);
        let value = if raw & sign != 0 { raw - 2 * sign } else { raw };
        self.record(name, idx, value);
        Ok(value as i32)
    }

    /// AV1 `ns(n)`.
    pub(crate) fn ns(&mut self, n: u32, name: &str) -> Result<u32, BitstreamError> {
        self.ns_i(n, name, &[])
    }

    /// AV1 `ns(n)` with indices.
    pub(crate) fn ns_i(&mut self, n: u32, name: &str, idx: &[u32]) -> Result<u32, BitstreamError> {
        if n <= 1 {
            self.record(name, idx, 0);
            return Ok(0);
        }
        let w = 32 - n.leading_zeros(); // FloorLog2(n) + 1
        let m = (1u64 << w) - u64::from(n);
        let v = self.read(w - 1)?;
        let value = if v < m {
            v
        } else {
            let extra = self.read(1)?;
            (v << 1) - m + extra
        };
        self.record(name, idx, value as i64);
        Ok(value as u32)
    }

    /// AV1 `leb128()`: at most 8 bytes, the value at most 2³² − 1.
    pub(crate) fn leb128(&mut self, name: &str) -> Result<u64, BitstreamError> {
        let mut value = 0u64;
        for i in 0..8 {
            let byte = self.read(8)?;
            value |= (byte & 0x7f) << (7 * i);
            if byte & 0x80 == 0 {
                if value > u64::from(u32::MAX) {
                    return Err(invalid(name, value));
                }
                self.record(name, &[], value as i64);
                return Ok(value);
            }
        }
        Err(BitstreamError::Invalid(format!(
            "{name}: leb128 longer than 8 bytes"
        )))
    }

    /// AV1 `uvlc()`.
    pub(crate) fn uvlc(&mut self, name: &str) -> Result<u32, BitstreamError> {
        let mut zeros = 0u32;
        loop {
            if self.read(1)? == 1 {
                break;
            }
            zeros += 1;
            if zeros > 64 {
                return Err(invalid(name, "uvlc longer than 64 bits"));
            }
        }
        let value = if zeros >= 32 {
            u32::MAX
        } else {
            let rest = self.read(zeros)?;
            ((1u64 << zeros) - 1 + rest) as u32
        };
        self.record(name, &[], i64::from(value));
        Ok(value)
    }

    /// `more_rbsp_data()`: whether data other than the RBSP trailing bits
    /// follows the current position.
    pub(crate) fn more_rbsp_data(&mut self) -> bool {
        let stop =
            *self
                .stop_bit
                .get_or_insert_with(|| match self.data.iter().rposition(|&b| b != 0) {
                    Some(i) => i * 8 + (7 - self.data[i].trailing_zeros() as usize),
                    None => 0,
                });
        self.pos < stop
    }
}

/// Marks a Vulkan Video std structure as plain data that may be zeroed:
/// integers, bit fields and pointers only.
///
/// # Safety
///
/// The all-zero bit pattern must be a valid value of the type.
pub(crate) unsafe trait PlainStd: Copy {}

/// The all-zero value of a std structure (null pointers, zero fields).
pub(crate) fn zeroed<T: PlainStd>() -> T {
    // SAFETY: `PlainStd` promises that all-zero bytes are a valid `T`.
    unsafe { std::mem::zeroed() }
}

macro_rules! plain_std {
    ($($t:ty),* $(,)?) => {
        $(
            // SAFETY: bindgen structures of integers, bit field units and
            // raw pointers; zero is valid for each (null pointers).
            unsafe impl $crate::bitstream::reader::PlainStd for $t {}
        )*
    };
}
pub(crate) use plain_std;

/// `Ceil(Log2(x))` (0 for 0 and 1).
pub(crate) fn ceil_log2(x: u32) -> u32 {
    if x <= 1 {
        0
    } else {
        32 - (x - 1).leading_zeros()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_values() {
        // 1 → 0, 010 → 1, 011 → 2, 00100 → 3, 00111 → 6.
        let data = [0b1010_0110, 0b0100_0011, 0b1000_0000];
        let mut r = BitReader::new(&data, None);
        assert_eq!(r.ue("a").unwrap(), 0);
        assert_eq!(r.ue("b").unwrap(), 1);
        assert_eq!(r.ue("c").unwrap(), 2);
        assert_eq!(r.ue("d").unwrap(), 3);
        assert_eq!(r.ue("e").unwrap(), 6);
        let signed = [0b0100_1100, 0b1000_0000];
        let mut r = BitReader::new(&signed, None);
        assert_eq!(r.se("a").unwrap(), 1); // 010
        assert_eq!(r.se("b").unwrap(), -1); // 011
        assert_eq!(r.se("c").unwrap(), 2); // 00100
    }

    #[test]
    fn long_codes_are_invalid() {
        let data = [0u8; 8];
        let mut r = BitReader::new(&data, None);
        assert!(matches!(r.ue("x"), Err(BitstreamError::Invalid(_))));
        let mut r = BitReader::new(&data[..2], None);
        assert_eq!(r.ue("x"), Err(BitstreamError::Truncated));
    }

    #[test]
    fn av1_descriptors() {
        // leb128: 0xE5 0x8E 0x26 = 624485.
        let data = [0xE5, 0x8E, 0x26];
        let mut r = BitReader::new(&data, None);
        assert_eq!(r.leb128("x").unwrap(), 624_485);
        // su(4): 1111 = -1; ns(5): w = 3, m = 3: 00 → 0, 11 + 1 → 4.
        let data = [0b1111_0011, 0b1000_0000];
        let mut r = BitReader::new(&data, None);
        assert_eq!(r.su(4, "s").unwrap(), -1);
        assert_eq!(r.ns(5, "n").unwrap(), 0);
        assert_eq!(r.ns(5, "n").unwrap(), 4);
    }

    #[test]
    fn more_rbsp_data_stops_at_the_stop_bit() {
        let data = [0b1100_0000];
        let mut r = BitReader::new(&data, None);
        assert!(r.more_rbsp_data());
        r.read(1).unwrap();
        assert!(!r.more_rbsp_data());
        let mut empty = BitReader::new(&[0, 0], None);
        assert!(!empty.more_rbsp_data());
    }

    #[test]
    fn trace_names_with_indices() {
        let mut trace = Trace::new();
        let data = [0xff];
        let mut r = BitReader::new(&data, Some(&mut trace));
        r.fi(2, "x", &[1, 2]).unwrap();
        r.f(1, "").unwrap();
        assert_eq!(trace.elements, vec![("x[1][2]".to_string(), 3)]);
    }

    #[test]
    fn ceil_log2_values() {
        assert_eq!(ceil_log2(0), 0);
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(2), 1);
        assert_eq!(ceil_log2(3), 2);
        assert_eq!(ceil_log2(4), 2);
        assert_eq!(ceil_log2(5), 3);
    }
}
