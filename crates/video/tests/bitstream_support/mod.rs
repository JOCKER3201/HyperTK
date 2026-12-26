// HyperTK, no upstream counterpart: helpers of the bitstream parser tests
// (owner: video-bitstream). ffprobe dumps the packets' bytes and the codec
// configuration (independent of the crate's demuxers); ffmpeg's
// `trace_headers` output is grouped by packet and compared element by
// element with the parsers' `Trace`.
// Each test binary includes the module and uses only some of its helpers.
#![allow(dead_code)]

use std::path::Path;
use std::process::Command;

use crate::support::{self, TraceUnit};

/// A stream's codec configuration and packets, as ffprobe dumps them.
pub struct StreamData {
    /// The codec configuration record (`extradata`).
    pub extradata: Vec<u8>,
    /// Every packet of the first video stream, in file order.
    pub packets: Vec<Vec<u8>>,
}

/// Decodes ffprobe's hex dump lines (`00000000: 0164 000c ...  ascii`).
fn hex_dump(lines: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in lines {
        let Some(hex) = line.get(10..).map(|rest| &rest[..rest.len().min(39)]) else {
            continue;
        };
        let digits: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        for pair in digits.chunks(2) {
            if pair.len() == 2
                && let Ok(text) = std::str::from_utf8(pair)
                && let Ok(byte) = u8::from_str_radix(text, 16)
            {
                out.push(byte);
            }
        }
    }
    out
}

/// The `key=` hex dumps of ffprobe's default output: each dump's bytes, in
/// order.
fn dumps(text: &str, key: &str) -> Vec<Vec<u8>> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let header = format!("{key}=");
    while i < lines.len() {
        if lines[i] == header {
            let mut j = i + 1;
            while j < lines.len()
                && lines[j].len() > 10
                && lines[j].as_bytes()[8] == b':'
                && lines[j][..8].bytes().all(|b| b.is_ascii_hexdigit())
            {
                j += 1;
            }
            out.push(hex_dump(&lines[i + 1..j]));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// The first video stream's codec configuration and packets.
pub fn stream_data(path: &Path) -> Result<StreamData, String> {
    let ffprobe = support::find_tool("ffprobe").ok_or("ffprobe is not in PATH")?;
    let mut command = Command::new(&ffprobe);
    command
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_streams",
            "-show_data",
        ])
        .arg(path);
    let (out, _) = support::run(command)?;
    let extradata = dumps(&String::from_utf8_lossy(&out), "extradata")
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut command = Command::new(&ffprobe);
    command
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_packets",
            "-show_data",
        ])
        .arg(path);
    let (out, _) = support::run(command)?;
    let packets = dumps(&String::from_utf8_lossy(&out), "data");
    Ok(StreamData { extradata, packets })
}

/// ffmpeg's trace grouped as the configuration and one unit list per
/// packet.
pub struct TraceGroups {
    /// The units under "Extradata".
    pub extradata: Vec<TraceUnit>,
    /// The units of each packet.
    pub packets: Vec<Vec<TraceUnit>>,
}

/// `trace_headers` of `path`, grouped.
pub fn trace_groups(path: &Path) -> Result<TraceGroups, String> {
    let units = support::trace_headers(path)?;
    let mut groups = TraceGroups {
        extradata: Vec::new(),
        packets: Vec::new(),
    };
    let mut in_extradata = false;
    for unit in units {
        if unit.title == "Extradata" {
            in_extradata = true;
            continue;
        }
        if unit.title.starts_with("Packet:") {
            in_extradata = false;
            groups.packets.push(Vec::new());
            continue;
        }
        if in_extradata {
            groups.extradata.push(unit);
        } else if let Some(packet) = groups.packets.last_mut() {
            packet.push(unit);
        }
    }
    Ok(groups)
}

/// Elements that are not syntax the parsers record: RBSP trailing bits,
/// alignment bits, the start of CABAC slice data, SEI payload extension
/// bits, AV1 trailing and alignment bits.
pub const IGNORED: &[&str] = &[
    "rbsp_stop_one_bit",
    "rbsp_alignment_zero_bit",
    "cabac_alignment_one_bit",
    "alignment_bit_equal_to_one",
    "alignment_bit_equal_to_zero",
    "bit_equal_to_one",
    "bit_equal_to_zero",
    "trailing_one_bit",
    "trailing_zero_bit",
    "zero_bit",
];

/// Unit titles of H.264 whose elements the parser records (NAL units and
/// the SEI payloads it parses).
pub const H264_TITLES: &[&str] = &[
    "Sequence Parameter Set",
    "Picture Parameter Set",
    "Slice Header",
    "Supplemental Enhancement Information",
    "Access Unit Delimiter",
    "End of Sequence",
    "End of Stream",
    "Mastering Display Colour Volume",
    "Content Light Level Information",
    "Recovery Point",
];

/// Unit titles of H.265 whose elements the parser records.
pub const H265_TITLES: &[&str] = &[
    "Video Parameter Set",
    "Sequence Parameter Set",
    "Picture Parameter Set",
    "Slice Segment Header",
    "Prefix Supplemental Enhancement Information",
    "Suffix Supplemental Enhancement Information",
    "Access Unit Delimiter",
    "End of Sequence",
    "End of Bitstream",
    "Mastering Display Colour Volume",
    "Content Light Level Information",
];

/// Unit titles of AV1 whose elements the parser records.
pub const AV1_TITLES: &[&str] = &[
    "OBU header",
    "Sequence Header",
    "Temporal Delimiter",
    "Frame Header",
    "Redundant Frame Header",
    "Tile Group",
    "Frame",
    "HDR CLL Metadata",
    "HDR MDCV Metadata",
    "Padding",
];

/// The elements of the units with a title in `titles`, without
/// [`IGNORED`] names, in order.
pub fn kept(units: &[TraceUnit], titles: &[&str]) -> Vec<(String, i64)> {
    units
        .iter()
        .filter(|u| titles.contains(&u.title.as_str()))
        .flat_map(|u| u.fields.iter().cloned())
        .filter(|(name, _)| !IGNORED.contains(&name.as_str()))
        .collect()
}

/// `elements` without [`IGNORED`] names.
pub fn filtered(elements: &[(String, i64)]) -> Vec<(String, i64)> {
    elements
        .iter()
        .filter(|(name, _)| !IGNORED.contains(&name.as_str()))
        .cloned()
        .collect()
}

/// Compares two element lists; the error shows the first difference with
/// some context.
pub fn compare(
    context: &str,
    mine: &[(String, i64)],
    theirs: &[(String, i64)],
) -> Result<(), String> {
    let first = mine
        .iter()
        .zip(theirs)
        .position(|(a, b)| a != b)
        .or_else(|| (mine.len() != theirs.len()).then(|| mine.len().min(theirs.len())));
    let Some(at) = first else {
        return Ok(());
    };
    let from = at.saturating_sub(4);
    let show = |list: &[(String, i64)]| {
        list.iter()
            .enumerate()
            .skip(from)
            .take(10)
            .map(|(i, (n, v))| format!("    {i}: {n} = {v}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Err(format!(
        "{context}: element {at} differs ({} parsed, {} in trace_headers)\n  parsed:\n{}\n  trace_headers:\n{}",
        mine.len(),
        theirs.len(),
        show(mine),
        show(theirs)
    ))
}

/// The value of the last element called `name` in `fields`.
pub fn last(fields: &[(String, i64)], name: &str) -> Option<i64> {
    fields
        .iter()
        .rev()
        .find(|(n, _)| n == name)
        .map(|&(_, v)| v)
}

/// The value of the first element called `name` in `fields`.
pub fn first(fields: &[(String, i64)], name: &str) -> Option<i64> {
    fields.iter().find(|(n, _)| n == name).map(|&(_, v)| v)
}

/// Every value of `name` in `fields`.
pub fn all(fields: &[(String, i64)], name: &str) -> Vec<i64> {
    fields
        .iter()
        .filter(|(n, _)| n == name)
        .map(|&(_, v)| v)
        .collect()
}

/// Encodes `spec`, or prints why the test is skipped (missing tools or
/// encoder) and returns `None`.
pub fn encode_or_skip(spec: &support::Spec) -> Option<std::path::PathBuf> {
    support::require_tools()?;
    match support::encode(spec) {
        Ok(path) => Some(path),
        Err(e) if e.contains("Unknown encoder") || e.contains("Encoder not found") => {
            support::skip(&format!(
                "{} is not available: {e}",
                spec.encoder.ffmpeg_name()
            ));
            None
        }
        Err(e) => panic!("encoding {}: {e}", spec.file_name()),
    }
}

/// A big-endian bit writer for hand-made units (exp-Golomb included).
#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    /// An empty writer.
    pub fn new() -> BitWriter {
        BitWriter::default()
    }

    /// `n` bits of `value`.
    pub fn u(&mut self, n: u32, value: u64) -> &mut Self {
        for i in (0..n).rev() {
            let bit = (value >> i) & 1;
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if bit == 1 {
                let last = self.bytes.last_mut().expect("a byte");
                *last |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
        self
    }

    /// One flag.
    pub fn flag(&mut self, value: bool) -> &mut Self {
        self.u(1, u64::from(value))
    }

    /// `ue(v)`.
    pub fn ue(&mut self, value: u32) -> &mut Self {
        let v = u64::from(value) + 1;
        let len = 64 - v.leading_zeros();
        self.u(len - 1, 0);
        self.u(len, v)
    }

    /// `se(v)`.
    pub fn se(&mut self, value: i32) -> &mut Self {
        let k = if value > 0 {
            (value as u32) * 2 - 1
        } else {
            value.unsigned_abs() * 2
        };
        self.ue(k)
    }

    /// RBSP trailing bits; the bytes.
    pub fn finish_rbsp(&mut self) -> Vec<u8> {
        self.u(1, 1);
        while !self.bits.is_multiple_of(8) {
            self.u(1, 0);
        }
        self.bytes.clone()
    }

    /// Zero bits to the byte boundary; the bytes.
    pub fn finish(&mut self) -> Vec<u8> {
        while !self.bits.is_multiple_of(8) {
            self.u(1, 0);
        }
        self.bytes.clone()
    }

    /// Bits written.
    pub fn len(&self) -> usize {
        self.bits
    }

    /// Whether nothing was written.
    pub fn is_empty(&self) -> bool {
        self.bits == 0
    }
}

/// Inserts emulation prevention bytes into an RBSP (7.4.1).
pub fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + 8);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}
