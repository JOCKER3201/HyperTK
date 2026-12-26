//! HyperTK, no upstream counterpart: gzip (RFC 1952) and DEFLATE (RFC 1951)
//! decompression with a limit on the output, written from the two RFCs.
//!
//! SVGZ icons and images are decompressed here before `usvg` sees them:
//! `usvg`'s own decompression reads to the end, so a small hostile file
//! (DEFLATE reaches about 1000:1) would allocate gigabytes.

use std::fmt;

/// Why a gzip member could not be decompressed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InflateError {
    /// More output than the limit allows.
    TooLarge,
    /// Not a gzip member, or corrupt data.
    Corrupt(&'static str),
}

impl fmt::Display for InflateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InflateError::TooLarge => f.write_str("too large"),
            InflateError::Corrupt(what) => write!(f, "corrupt gzip data: {what}"),
        }
    }
}

type Result<T> = std::result::Result<T, InflateError>;

/// The decompressed contents of the first gzip member of `data`, at most
/// `limit` bytes; the trailer's CRC-32 and length are checked.
pub(crate) fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    const FHCRC: u8 = 0x02;
    const FEXTRA: u8 = 0x04;
    const FNAME: u8 = 0x08;
    const FCOMMENT: u8 = 0x10;
    let header = data
        .get(..10)
        .ok_or(InflateError::Corrupt("short header"))?;
    if header[0] != 0x1F || header[1] != 0x8B || header[2] != 8 {
        return Err(InflateError::Corrupt("not a gzip member"));
    }
    let flags = header[3];
    let mut at = 10;
    if flags & FEXTRA != 0 {
        let length = data
            .get(at..at + 2)
            .ok_or(InflateError::Corrupt("short header"))?;
        at += 2 + usize::from(u16::from_le_bytes([length[0], length[1]]));
    }
    for flag in [FNAME, FCOMMENT] {
        if flags & flag != 0 {
            let end = data
                .get(at..)
                .and_then(|rest| rest.iter().position(|&byte| byte == 0))
                .ok_or(InflateError::Corrupt("short header"))?;
            at += end + 1;
        }
    }
    if flags & FHCRC != 0 {
        at += 2;
    }
    let body = data
        .get(at..)
        .ok_or(InflateError::Corrupt("short header"))?;
    let (output, used) = inflate(body, limit)?;
    let trailer = body
        .get(used..used + 8)
        .ok_or(InflateError::Corrupt("short trailer"))?;
    let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if crc != crc32(&output) || size != output.len() as u32 {
        return Err(InflateError::Corrupt("checksum mismatch"));
    }
    Ok(output)
}

/// CRC-32 of ISO 3309 (RFC 1952, section 8).
fn crc32(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (n, entry) in table.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *entry = c;
        }
        table
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc = table[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Reads bits least significant first (RFC 1951, section 3.1.1).
struct Bits<'a> {
    data: &'a [u8],
    /// The next byte to load.
    at: usize,
    buffer: u64,
    count: u32,
}

impl Bits<'_> {
    /// `n` (at most 32) bits as a number.
    fn take(&mut self, n: u32) -> Result<u32> {
        while self.count < n {
            let byte = *self
                .data
                .get(self.at)
                .ok_or(InflateError::Corrupt("unexpected end of data"))?;
            self.at += 1;
            self.buffer |= u64::from(byte) << self.count;
            self.count += 8;
        }
        let value = (self.buffer & ((1u64 << n) - 1)) as u32;
        self.buffer >>= n;
        self.count -= n;
        Ok(value)
    }

    /// Drops the bits left in the current byte (before a stored block).
    fn align(&mut self) {
        let drop = self.count % 8;
        self.buffer >>= drop;
        self.count -= drop;
    }

    /// The bytes consumed, after aligning to a byte.
    fn consumed(&self) -> usize {
        self.at - (self.count / 8) as usize
    }
}

/// A canonical Huffman code (RFC 1951, section 3.2.2): the number of codes
/// of each length and the symbols ordered by code.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    /// The code of these code lengths (0: the symbol is unused). An
    /// over-subscribed set is corrupt; an incomplete one is accepted (a code
    /// that is not assigned fails when it is met).
    fn new(lengths: &[u8]) -> Result<Huffman> {
        let mut counts = [0u16; 16];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        counts[0] = 0;
        let mut left: i32 = 1;
        for &count in &counts[1..] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err(InflateError::Corrupt("over-subscribed Huffman code"));
            }
        }
        let mut offsets = [0u16; 16];
        for length in 1..15 {
            offsets[length + 1] = offsets[length] + counts[length];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let slot = &mut offsets[usize::from(length)];
                symbols[usize::from(*slot)] = symbol as u16;
                *slot += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    /// The next symbol, read a bit at a time.
    fn decode(&self, bits: &mut Bits<'_>) -> Result<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &count in &self.counts[1..] {
            code |= bits.take(1)? as i32;
            let count = i32::from(count);
            if code - first < count {
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(InflateError::Corrupt("invalid Huffman code"))
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// The order the code length code lengths come in (section 3.2.7).
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Decompresses one DEFLATE stream; returns the output and the number of
/// input bytes it used (up to the byte that holds its last bit).
pub(crate) fn inflate(data: &[u8], limit: usize) -> Result<(Vec<u8>, usize)> {
    let mut bits = Bits {
        data,
        at: 0,
        buffer: 0,
        count: 0,
    };
    let mut out = Vec::new();
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => stored(&mut bits, &mut out, limit)?,
            1 => {
                let (literals, distances) = fixed_codes();
                codes(&mut bits, &mut out, limit, &literals, &distances)?;
            }
            2 => {
                let (literals, distances) = dynamic_codes(&mut bits)?;
                codes(&mut bits, &mut out, limit, &literals, &distances)?;
            }
            _ => return Err(InflateError::Corrupt("invalid block type")),
        }
        if last {
            break;
        }
    }
    bits.align();
    Ok((out, bits.consumed()))
}

fn stored(bits: &mut Bits<'_>, out: &mut Vec<u8>, limit: usize) -> Result<()> {
    bits.align();
    let length = bits.take(16)?;
    let complement = bits.take(16)?;
    if length != !complement & 0xFFFF {
        return Err(InflateError::Corrupt("stored block length"));
    }
    let length = length as usize;
    if out.len() + length > limit {
        return Err(InflateError::TooLarge);
    }
    // After aligning and reading 32 bits the buffer is empty: copy bytes.
    debug_assert_eq!(bits.count, 0);
    let bytes = bits
        .data
        .get(bits.at..bits.at + length)
        .ok_or(InflateError::Corrupt("unexpected end of data"))?;
    out.extend_from_slice(bytes);
    bits.at += length;
    Ok(())
}

fn fixed_codes() -> (Huffman, Huffman) {
    let mut lengths = [0u8; 288];
    lengths[..144].fill(8);
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    lengths[280..].fill(8);
    let literals = Huffman::new(&lengths).expect("the fixed literal code is complete");
    let distances = Huffman::new(&[5; 30]).expect("the fixed distance code is valid");
    (literals, distances)
}

fn dynamic_codes(bits: &mut Bits<'_>) -> Result<(Huffman, Huffman)> {
    let literal_count = bits.take(5)? as usize + 257;
    let distance_count = bits.take(5)? as usize + 1;
    let code_length_count = bits.take(4)? as usize + 4;
    if literal_count > 286 || distance_count > 30 {
        return Err(InflateError::Corrupt("too many codes"));
    }
    let mut code_lengths = [0u8; 19];
    for &index in &CODE_LENGTH_ORDER[..code_length_count] {
        code_lengths[index] = bits.take(3)? as u8;
    }
    let code_length_code = Huffman::new(&code_lengths)?;
    let mut lengths = vec![0u8; literal_count + distance_count];
    let mut index = 0;
    while index < lengths.len() {
        let symbol = code_length_code.decode(bits)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let previous = *index
                    .checked_sub(1)
                    .and_then(|at| lengths.get(at))
                    .ok_or(InflateError::Corrupt("repeat without a length"))?;
                (previous, 3 + bits.take(2)? as usize)
            }
            17 => (0, 3 + bits.take(3)? as usize),
            _ => (0, 11 + bits.take(7)? as usize),
        };
        let end = index + repeat;
        if end > lengths.len() {
            return Err(InflateError::Corrupt("too many code lengths"));
        }
        lengths[index..end].fill(value);
        index = end;
    }
    if lengths[256] == 0 {
        return Err(InflateError::Corrupt("no end-of-block code"));
    }
    let literals = Huffman::new(&lengths[..literal_count])?;
    let distances = Huffman::new(&lengths[literal_count..])?;
    Ok((literals, distances))
}

fn codes(
    bits: &mut Bits<'_>,
    out: &mut Vec<u8>,
    limit: usize,
    literals: &Huffman,
    distances: &Huffman,
) -> Result<()> {
    loop {
        let symbol = usize::from(literals.decode(bits)?);
        match symbol {
            0..=255 => {
                if out.len() >= limit {
                    return Err(InflateError::TooLarge);
                }
                out.push(symbol as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let code = symbol - 257;
                let length = usize::from(LENGTH_BASE[code])
                    + bits.take(u32::from(LENGTH_EXTRA[code]))? as usize;
                let code = usize::from(distances.decode(bits)?);
                if code >= 30 {
                    return Err(InflateError::Corrupt("invalid distance code"));
                }
                let distance = usize::from(DISTANCE_BASE[code])
                    + bits.take(u32::from(DISTANCE_EXTRA[code]))? as usize;
                if distance > out.len() {
                    return Err(InflateError::Corrupt("distance too far back"));
                }
                if out.len() + length > limit {
                    return Err(InflateError::TooLarge);
                }
                let start = out.len() - distance;
                for offset in 0..length {
                    let byte = out[start + offset];
                    out.push(byte);
                }
            }
            _ => return Err(InflateError::Corrupt("invalid literal/length code")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `printf 'hello hello hello hello\n' | gzip -9 -n` (the system's
    /// gzip): one block of fixed Huffman codes with a back reference.
    const HELLO_GZ: [u8; 29] = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x03, 0xcb, 0x48, 0xcd, 0xc9, 0xc9,
        0x57, 0xc8, 0x40, 0x27, 0xb9, 0x00, 0x00, 0x88, 0x59, 0x0b, 0x18, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn fixed_codes_with_a_back_reference() {
        assert_eq!(
            gunzip(&HELLO_GZ, 1024).unwrap(),
            b"hello hello hello hello\n"
        );
        assert_eq!(gunzip(&HELLO_GZ, 10), Err(InflateError::TooLarge));
    }

    #[test]
    fn crc_of_the_check_string() {
        // The check value of CRC-32/ISO-HDLC (the gzip CRC) for "123456789";
        // the same value as `printf 123456789 | gzip -c | tail -c 8 | head -c 4`
        // (little endian) with the system's gzip.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn stored_and_limits() {
        // One stored block "abc" (RFC 1951, 3.2.4) in a gzip member.
        let mut member = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255, 1, 3, 0, 0xfc, 0xff];
        member.extend_from_slice(b"abc");
        member.extend_from_slice(&crc32(b"abc").to_le_bytes());
        member.extend_from_slice(&3u32.to_le_bytes());
        assert_eq!(gunzip(&member, 3).unwrap(), b"abc");
        assert_eq!(gunzip(&member, 2), Err(InflateError::TooLarge));
        let mut bad = member.clone();
        let last = bad.len() - 5;
        bad[last] ^= 1;
        assert!(matches!(gunzip(&bad, 3), Err(InflateError::Corrupt(_))));
        assert!(matches!(
            gunzip(b"\x1f\x8b", 3),
            Err(InflateError::Corrupt(_))
        ));
    }

    #[test]
    fn a_reserved_block_type_is_corrupt() {
        assert!(matches!(
            inflate(&[0b111], 10),
            Err(InflateError::Corrupt(_))
        ));
    }
}
