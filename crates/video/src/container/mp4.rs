// HyperTK, no upstream counterpart: the ISO base media file format demuxer,
// written from ISO/IEC 14496-12 (boxes, sample tables, movie fragments),
// ISO/IEC 14496-15 (the AVC and HEVC configuration boxes) and the AV1 Codec
// ISO Media File Format Binding. Owner: video-container.
//! The MP4 demuxer: the movie box's tracks and sample tables, and movie
//! fragments. See the module documentation of [`super`] for what it reads.

use std::ops::Range;

use super::Format;
use super::io::{Bytes, Observed, Source, malformed};
use super::limits::{
    MAX_CODEC_CONFIG_SIZE, MAX_DEPTH, MAX_METADATA_SIZE, MAX_PACKET_SIZE, MAX_SAMPLES, MAX_TRACKS,
};
use crate::error::ContainerError;
use crate::types::{
    Codec, ColorInfo, ColorPrimaries, ContentLightLevel, HdrMetadata, MasteringDisplay,
    MatrixCoefficients, Packet, TimeBase, TrackInfo, TransferCharacteristics,
};

/// `sample_is_non_sync_sample` in the sample flags of a fragment.
const NON_SYNC: u32 = 0x0001_0000;

/// One sample of the selected track, in decode order.
#[derive(Clone, Copy, Debug)]
struct Sample {
    /// File offset of the data.
    offset: u64,
    size: u32,
    /// Decode time in ticks, before the edit's shift.
    dts: i64,
    duration: u32,
    /// Composition offset in ticks.
    cts: i32,
    key: bool,
}

/// What `trex` says about a track's fragments.
#[derive(Clone, Copy, Default, Debug)]
struct Trex {
    track_id: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

/// A track as the movie box describes it.
struct Entry {
    /// The first edit's `media_time` (0 without an edit list).
    shift: i64,
    /// The sample table box's payload inside the movie box's.
    stbl: Option<Range<usize>>,
    encrypted: bool,
}

/// A box header read from the file.
struct BoxHeader {
    kind: [u8; 4],
    offset: u64,
    header_len: u64,
    /// The box's size including its header; for a box that reaches past
    /// the end of the file, the file's end.
    end: u64,
    /// Whether the size field reached past the end of the file.
    clamped: bool,
}

impl BoxHeader {
    fn payload_offset(&self) -> u64 {
        self.offset + self.header_len
    }

    fn payload_size(&self) -> u64 {
        self.end - self.payload_offset()
    }
}

/// Reads the box header at `offset`; `None` at the end of the file. A box
/// that reaches past the end of the file is clamped to it and flagged.
fn read_box_header(src: &mut Source, offset: u64) -> Result<Option<BoxHeader>, ContainerError> {
    let len = src.len();
    if offset >= len {
        return Ok(None);
    }
    let head = src.read_up_to(offset, 16)?;
    if head.len() < 8 {
        // Padding after the last box.
        return Ok(None);
    }
    let size32 = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let kind = [head[4], head[5], head[6], head[7]];
    let (header_len, size) = match size32 {
        0 => (8, len - offset),
        1 => {
            if head.len() < 16 {
                return Err(malformed(offset, "truncated box header"));
            }
            let big = u64::from_be_bytes([
                head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
            ]);
            (16, big)
        }
        n => (8, u64::from(n)),
    };
    if size < header_len {
        return Err(malformed(offset, "box smaller than its header"));
    }
    let end = offset.saturating_add(size);
    let clamped = end > len;
    Ok(Some(BoxHeader {
        kind,
        offset,
        header_len,
        end: end.min(len),
        clamped,
    }))
}

/// A box inside a payload held in memory.
struct BoxRef<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
    /// The file offset of the payload.
    payload_offset: u64,
}

/// The boxes of a payload: `Ok(None)` at its end (fewer than eight bytes
/// left are padding).
fn next_box<'a>(b: &mut Bytes<'a>) -> Result<Option<BoxRef<'a>>, ContainerError> {
    if b.remaining() < 8 {
        b.skip(b.remaining())?;
        return Ok(None);
    }
    let start = b.offset();
    let available = b.remaining() as u64;
    let size32 = b.u32()?;
    let kind = b.fourcc()?;
    let (header_len, size) = match size32 {
        0 => (8, available),
        1 => (16, b.u64()?),
        n => (8, u64::from(n)),
    };
    if size < header_len {
        return Err(malformed(start, "box smaller than its header"));
    }
    if size > available {
        return Err(malformed(start, "box extends past its parent"));
    }
    let payload = b.bytes((size - header_len) as usize)?;
    Ok(Some(BoxRef {
        kind,
        payload,
        payload_offset: start + header_len,
    }))
}

/// The `Err` for boxes nested too deeply.
fn check_depth(depth: u32) -> Result<(), ContainerError> {
    if depth > MAX_DEPTH {
        Err(ContainerError::Limit("box nesting".to_owned()))
    } else {
        Ok(())
    }
}

/// The version and flags of a full box.
fn full_box(b: &mut Bytes<'_>) -> Result<(u8, u32), ContainerError> {
    let word = b.u32()?;
    Ok(((word >> 24) as u8, word & 0x00ff_ffff))
}

/// `count` entries of `entry_size` bytes that must be inside the box.
fn checked_count(b: &Bytes<'_>, count: u32, entry_size: usize) -> Result<usize, ContainerError> {
    let count = count as usize;
    match count.checked_mul(entry_size) {
        Some(bytes) if bytes <= b.remaining() => Ok(count),
        _ => Err(b.error("table larger than its box")),
    }
}

fn kind_string(kind: [u8; 4]) -> String {
    kind.iter()
        .map(|&b| {
            if (0x20..0x7f).contains(&b) {
                char::from(b)
            } else {
                '?'
            }
        })
        .collect()
}

/// What the first sample entry of a track says.
#[derive(Default)]
struct EntryInfo {
    kind: [u8; 4],
    width: u32,
    height: u32,
    config: Vec<u8>,
    color: Option<ColorInfo>,
    hdr: HdrMetadata,
    sample_aspect: Option<(u32, u32)>,
    encrypted: bool,
}

/// `colr` of type `nclx`.
fn parse_colr(payload: &[u8], base: u64) -> Result<Option<ColorInfo>, ContainerError> {
    let mut b = Bytes::new(payload, base);
    if &b.fourcc()? != b"nclx" {
        return Ok(None);
    }
    let primaries = b.u16()?;
    let transfer = b.u16()?;
    let matrix = b.u16()?;
    let full_range = b.u8()? & 0x80 != 0;
    let h273 = |v: u16| u8::try_from(v).unwrap_or(2);
    Ok(Some(ColorInfo {
        primaries: ColorPrimaries::from_h273(h273(primaries)),
        transfer: TransferCharacteristics::from_h273(h273(transfer)),
        matrix: MatrixCoefficients::from_h273(h273(matrix)),
        full_range,
        chroma_location: Default::default(),
    }))
}

/// `mdcv`: the primaries come in the order of the H.265 SEI (green, blue,
/// red) in units of 0.00002, the luminances in units of 0.0001 cd/m².
fn parse_mdcv(payload: &[u8], base: u64) -> Result<MasteringDisplay, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let mut gbr = [(0.0, 0.0); 3];
    for primary in &mut gbr {
        let x = f64::from(b.u16()?) / 50_000.0;
        let y = f64::from(b.u16()?) / 50_000.0;
        *primary = (x, y);
    }
    let white_x = f64::from(b.u16()?) / 50_000.0;
    let white_y = f64::from(b.u16()?) / 50_000.0;
    let max = f64::from(b.u32()?) / 10_000.0;
    let min = f64::from(b.u32()?) / 10_000.0;
    Ok(MasteringDisplay {
        primaries: [gbr[2], gbr[0], gbr[1]],
        white_point: (white_x, white_y),
        max_luminance: max,
        min_luminance: min,
    })
}

/// A visual sample entry's payload: its fields, then the boxes.
fn parse_visual_entry(entry: &BoxRef<'_>, info: &mut EntryInfo) -> Result<(), ContainerError> {
    let mut b = Bytes::new(entry.payload, entry.payload_offset);
    b.skip(24)?;
    info.width = u32::from(b.u16()?);
    info.height = u32::from(b.u16()?);
    b.skip(50)?;
    let config_kind: &[u8; 4] = match info.kind {
        [b'a', b'v', b'c', b'1'] | [b'a', b'v', b'c', b'3'] => b"avcC",
        [b'h', b'v', b'c', b'1'] | [b'h', b'e', b'v', b'1'] => b"hvcC",
        [b'a', b'v', b'0', b'1'] => b"av1C",
        _ => b"\0\0\0\0",
    };
    let mut seen_config = false;
    while let Some(child) = next_box(&mut b)? {
        match &child.kind {
            kind if kind == config_kind && !seen_config => {
                if child.payload.len() as u64 > MAX_CODEC_CONFIG_SIZE {
                    return Err(ContainerError::Limit(
                        "codec configuration record".to_owned(),
                    ));
                }
                info.config = child.payload.to_vec();
                seen_config = true;
            }
            b"colr" if info.color.is_none() => {
                info.color = parse_colr(child.payload, child.payload_offset)?;
            }
            b"mdcv" => {
                info.hdr.mastering = Some(parse_mdcv(child.payload, child.payload_offset)?);
            }
            b"clli" => {
                let mut c = Bytes::new(child.payload, child.payload_offset);
                info.hdr.content_light = Some(ContentLightLevel {
                    max_cll: c.u16()?,
                    max_fall: c.u16()?,
                });
            }
            b"pasp" if info.sample_aspect.is_none() => {
                // PixelAspectRatioBox (ISO/IEC 14496-12, 12.1.4): hSpacing
                // and vSpacing, the relative width and height of a pixel.
                let mut c = Bytes::new(child.payload, child.payload_offset);
                let h_spacing = c.u32()?;
                let v_spacing = c.u32()?;
                info.sample_aspect =
                    super::io::reduced_ratio(u64::from(h_spacing), u64::from(v_spacing));
            }
            b"sinf" => info.encrypted = true,
            _ => {}
        }
    }
    Ok(())
}

/// The first sample entry of `stsd`.
fn parse_stsd(payload: &[u8], base: u64, video: bool) -> Result<EntryInfo, ContainerError> {
    let mut b = Bytes::new(payload, base);
    full_box(&mut b)?;
    let count = b.u32()?;
    let mut info = EntryInfo::default();
    if count == 0 {
        return Ok(info);
    }
    let Some(entry) = next_box(&mut b)? else {
        return Ok(info);
    };
    info.kind = entry.kind;
    if &entry.kind == b"encv" {
        info.encrypted = true;
    }
    if video {
        // A visual entry starts with 78 bytes of fields; anything shorter is
        // left without a size.
        if entry.payload.len() >= 78 {
            parse_visual_entry(&entry, &mut info)?;
        }
    }
    Ok(info)
}

fn codec_of(kind: [u8; 4]) -> Option<Codec> {
    match &kind {
        b"avc1" | b"avc3" => Some(Codec::H264),
        b"hvc1" | b"hev1" => Some(Codec::H265),
        b"av01" => Some(Codec::Av1),
        _ => None,
    }
}

/// The sample counts and times of `stts`, `stsz` and `stz2` without the
/// tables themselves: `(frame count, duration, most common delta)`.
fn summarize(stbl: &[u8], base: u64) -> (Option<u64>, Option<i64>, Option<i64>) {
    let mut count = None;
    let mut total: Option<i64> = None;
    let mut common = None;
    let mut b = Bytes::new(stbl, base);
    while let Ok(Some(child)) = next_box(&mut b) {
        match &child.kind {
            b"stsz" => {
                let mut c = Bytes::new(child.payload, child.payload_offset);
                if full_box(&mut c).is_ok() && c.u32().is_ok() {
                    count = c.u32().ok().map(u64::from);
                }
            }
            b"stz2" => {
                let mut c = Bytes::new(child.payload, child.payload_offset);
                if full_box(&mut c).is_ok() && c.u32().is_ok() {
                    count = c.u32().ok().map(u64::from);
                }
            }
            b"stts" => {
                let mut c = Bytes::new(child.payload, child.payload_offset);
                if full_box(&mut c).is_err() {
                    continue;
                }
                let Ok(entries) = c.u32() else { continue };
                let Ok(entries) = checked_count(&c, entries, 8) else {
                    continue;
                };
                let mut sum: i64 = 0;
                let mut runs: Vec<(u32, u64)> = Vec::new();
                for _ in 0..entries {
                    let (Ok(n), Ok(delta)) = (c.u32(), c.u32()) else {
                        break;
                    };
                    sum = sum.saturating_add(i64::from(n) * i64::from(delta));
                    match runs.iter_mut().find(|(d, _)| *d == delta) {
                        Some((_, total)) => *total += u64::from(n),
                        None => runs.push((delta, u64::from(n))),
                    }
                }
                if entries > 0 {
                    total = Some(sum);
                    common = runs
                        .iter()
                        .max_by_key(|(_, n)| *n)
                        .map(|&(delta, _)| i64::from(delta));
                }
            }
            _ => {}
        }
    }
    (count, total, common)
}

/// The media time of the first edit that is not empty.
fn parse_elst(payload: &[u8], base: u64) -> Result<i64, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let (version, _) = full_box(&mut b)?;
    let count = b.u32()?;
    let entry_size = if version == 1 { 20 } else { 12 };
    let count = checked_count(&b, count, entry_size)?;
    for _ in 0..count {
        let media_time = if version == 1 {
            b.u64()?;
            let t = b.i64()?;
            b.skip(4)?;
            t
        } else {
            b.u32()?;
            let t = i64::from(b.i32()?);
            b.skip(4)?;
            t
        };
        if media_time != -1 {
            return Ok(media_time.max(0));
        }
    }
    Ok(0)
}

fn parse_mdhd(payload: &[u8], base: u64) -> Result<u32, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let (version, _) = full_box(&mut b)?;
    b.skip(if version == 1 { 16 } else { 8 })?;
    b.u32()
}

fn parse_tkhd(payload: &[u8], base: u64) -> Result<u32, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let (version, _) = full_box(&mut b)?;
    b.skip(if version == 1 { 16 } else { 8 })?;
    b.u32()
}

fn parse_hdlr(payload: &[u8], base: u64) -> Result<[u8; 4], ContainerError> {
    let mut b = Bytes::new(payload, base);
    full_box(&mut b)?;
    b.skip(4)?;
    b.fourcc()
}

/// One track box.
fn parse_trak(
    payload: &[u8],
    base: u64,
    moov_base: u64,
    fragmented: bool,
    depth: u32,
) -> Result<(TrackInfo, Entry), ContainerError> {
    check_depth(depth)?;
    let mut track_id = None;
    let mut shift = 0;
    let mut mdia: Option<(&[u8], u64)> = None;
    let mut b = Bytes::new(payload, base);
    while let Some(child) = next_box(&mut b)? {
        match &child.kind {
            b"tkhd" => track_id = Some(parse_tkhd(child.payload, child.payload_offset)?),
            b"edts" => {
                let mut e = Bytes::new(child.payload, child.payload_offset);
                while let Some(edit) = next_box(&mut e)? {
                    if &edit.kind == b"elst" {
                        shift = parse_elst(edit.payload, edit.payload_offset)?;
                    }
                }
            }
            b"mdia" => mdia = Some((child.payload, child.payload_offset)),
            _ => {}
        }
    }
    let track_id = track_id.ok_or_else(|| malformed(base, "track without a header box"))?;
    let (mdia, mdia_base) = mdia.ok_or_else(|| malformed(base, "track without a media box"))?;
    check_depth(depth + 1)?;

    let mut timescale = None;
    let mut handler = None;
    let mut minf: Option<(&[u8], u64)> = None;
    let mut b = Bytes::new(mdia, mdia_base);
    while let Some(child) = next_box(&mut b)? {
        match &child.kind {
            b"mdhd" => timescale = Some(parse_mdhd(child.payload, child.payload_offset)?),
            b"hdlr" => handler = Some(parse_hdlr(child.payload, child.payload_offset)?),
            b"minf" => minf = Some((child.payload, child.payload_offset)),
            _ => {}
        }
    }
    let timescale = timescale
        .filter(|&t| t > 0)
        .ok_or_else(|| malformed(mdia_base, "track without a time scale"))?;
    let video = handler.as_ref() == Some(b"vide");

    // The sample table box, and the first sample entry inside it.
    let mut stbl: Option<(&[u8], u64)> = None;
    if let Some((minf, minf_base)) = minf {
        check_depth(depth + 2)?;
        let mut b = Bytes::new(minf, minf_base);
        while let Some(child) = next_box(&mut b)? {
            if &child.kind == b"stbl" {
                stbl = Some((child.payload, child.payload_offset));
            }
        }
    }
    let mut entry = EntryInfo::default();
    let mut stbl_range = None;
    let mut summary = (None, None, None);
    if let Some((stbl, stbl_base)) = stbl {
        check_depth(depth + 3)?;
        let start = (stbl_base - moov_base) as usize;
        stbl_range = Some(start..start + stbl.len());
        let mut b = Bytes::new(stbl, stbl_base);
        while let Some(child) = next_box(&mut b)? {
            if &child.kind == b"stsd" {
                match parse_stsd(child.payload, child.payload_offset, video) {
                    Ok(parsed) => entry = parsed,
                    // A broken description of a track that is not video is
                    // not the file's problem.
                    Err(e) if video => return Err(e),
                    Err(_) => {}
                }
            }
        }
        summary = summarize(stbl, stbl_base);
    }
    let (count, duration, common) = summary;
    let frame_count = match count {
        Some(0) if fragmented => None,
        other => other,
    };
    let encrypted = video && entry.encrypted;
    let codec = if encrypted {
        None
    } else {
        codec_of(entry.kind)
    };
    let info = TrackInfo {
        id: u64::from(track_id),
        video,
        codec: if video { codec } else { None },
        codec_id: if entry.kind == [0; 4] {
            String::new()
        } else {
            kind_string(entry.kind)
        },
        codec_config: entry.config,
        width: entry.width,
        height: entry.height,
        time_base: TimeBase::new(1, timescale),
        duration,
        frame_count,
        default_frame_duration: common,
        color: entry.color,
        hdr: entry.hdr,
        sample_aspect: if video { entry.sample_aspect } else { None },
    };
    Ok((
        info,
        Entry {
            shift,
            stbl: stbl_range,
            encrypted,
        },
    ))
}

/// The tables of one track's sample table box.
#[derive(Default)]
struct Tables {
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i32)>,
    stss: Option<Vec<u32>>,
    stsc: Vec<(u32, u32)>,
    uniform_size: u32,
    sample_count: u32,
    sizes: Vec<u32>,
    chunk_offsets: Vec<u64>,
}

fn parse_tables(stbl: &[u8], base: u64, file_len: u64) -> Result<Tables, ContainerError> {
    let mut tables = Tables::default();
    let mut b = Bytes::new(stbl, base);
    let mut have_sizes = false;
    while let Some(child) = next_box(&mut b)? {
        let mut c = Bytes::new(child.payload, child.payload_offset);
        match &child.kind {
            b"stts" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 8)?;
                tables.stts = (0..n)
                    .map(|_| Ok((c.u32()?, c.u32()?)))
                    .collect::<Result<_, ContainerError>>()?;
            }
            b"ctts" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 8)?;
                tables.ctts = (0..n)
                    .map(|_| Ok((c.u32()?, c.i32()?)))
                    .collect::<Result<_, ContainerError>>()?;
            }
            b"stss" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 4)?;
                tables.stss = Some(
                    (0..n)
                        .map(|_| c.u32())
                        .collect::<Result<_, ContainerError>>()?,
                );
            }
            b"stsc" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 12)?;
                let mut previous = 0;
                for _ in 0..n {
                    let first = c.u32()?;
                    let per_chunk = c.u32()?;
                    c.u32()?;
                    if first == 0 || first <= previous {
                        return Err(c.error("chunk runs out of order"));
                    }
                    previous = first;
                    tables.stsc.push((first, per_chunk));
                }
            }
            b"stsz" => {
                full_box(&mut c)?;
                tables.uniform_size = c.u32()?;
                tables.sample_count = c.u32()?;
                if tables.uniform_size == 0 {
                    let n = checked_count(&c, tables.sample_count, 4)?;
                    tables.sizes = (0..n)
                        .map(|_| c.u32())
                        .collect::<Result<_, ContainerError>>()?;
                }
                have_sizes = true;
            }
            b"stz2" => {
                full_box(&mut c)?;
                c.skip(3)?;
                let field = c.u8()?;
                tables.sample_count = c.u32()?;
                tables.uniform_size = 0;
                let n = tables.sample_count as usize;
                let bytes = match field {
                    4 => n.div_ceil(2),
                    8 => n,
                    16 => n.saturating_mul(2),
                    _ => return Err(c.error("invalid compact sample size field")),
                };
                if bytes > c.remaining() {
                    return Err(c.error("table larger than its box"));
                }
                let raw = c.bytes(bytes)?;
                tables.sizes = (0..n)
                    .map(|i| match field {
                        4 => {
                            let byte = raw[i / 2];
                            u32::from(if i % 2 == 0 { byte >> 4 } else { byte & 15 })
                        }
                        8 => u32::from(raw[i]),
                        _ => u32::from(u16::from_be_bytes([raw[2 * i], raw[2 * i + 1]])),
                    })
                    .collect();
                have_sizes = true;
            }
            b"stco" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 4)?;
                tables.chunk_offsets =
                    (0..n)
                        .map(|_| c.u32().map(u64::from))
                        .collect::<Result<_, ContainerError>>()?;
            }
            b"co64" => {
                full_box(&mut c)?;
                let n = c.u32()?;
                let n = checked_count(&c, n, 8)?;
                tables.chunk_offsets = (0..n)
                    .map(|_| c.u64())
                    .collect::<Result<_, ContainerError>>()?;
            }
            _ => {}
        }
    }
    if !have_sizes {
        tables.sample_count = 0;
    }
    if u64::from(tables.sample_count) > MAX_SAMPLES {
        return Err(ContainerError::Limit(format!(
            "{} samples (the limit is {MAX_SAMPLES})",
            tables.sample_count
        )));
    }
    // A uniform size backs its count with file bytes.
    if tables.uniform_size > 0 && u64::from(tables.sample_count) > file_len {
        return Err(malformed(base, "more samples than the file has bytes"));
    }
    Ok(tables)
}

/// The sample list of a track from its tables.
fn build_samples(tables: &Tables, base: u64) -> Result<Vec<Sample>, ContainerError> {
    let count = tables.sample_count as usize;
    let mut samples = Vec::with_capacity(count);
    let mut index = 0usize;
    let mut run = 0usize;
    'chunks: for (chunk, &chunk_offset) in tables.chunk_offsets.iter().enumerate() {
        let chunk_number = chunk as u64 + 1;
        while run + 1 < tables.stsc.len() && u64::from(tables.stsc[run + 1].0) <= chunk_number {
            run += 1;
        }
        let per_chunk = tables.stsc.get(run).map_or(0, |&(_, n)| n);
        let mut offset = chunk_offset;
        for _ in 0..per_chunk {
            if index >= count {
                break 'chunks;
            }
            let size = if tables.uniform_size > 0 {
                tables.uniform_size
            } else {
                tables.sizes[index]
            };
            samples.push(Sample {
                offset,
                size,
                dts: 0,
                duration: 0,
                cts: 0,
                key: true,
            });
            offset = offset
                .checked_add(u64::from(size))
                .ok_or_else(|| malformed(base, "sample offset overflows"))?;
            index += 1;
        }
    }

    // Times: the samples that `stts` does not cover are dropped.
    let mut covered = 0usize;
    let mut dts: i64 = 0;
    'times: for &(n, delta) in &tables.stts {
        for _ in 0..n {
            if covered >= samples.len() {
                break 'times;
            }
            let sample = &mut samples[covered];
            sample.dts = dts;
            sample.duration = delta;
            dts = dts.saturating_add(i64::from(delta));
            covered += 1;
        }
    }
    samples.truncate(covered);

    let mut at = 0usize;
    'offsets: for &(n, offset) in &tables.ctts {
        for _ in 0..n {
            if at >= samples.len() {
                break 'offsets;
            }
            samples[at].cts = offset;
            at += 1;
        }
    }

    if let Some(sync) = &tables.stss {
        for sample in &mut samples {
            sample.key = false;
        }
        for &number in sync {
            if number >= 1
                && let Some(sample) = samples.get_mut(number as usize - 1)
            {
                sample.key = true;
            }
        }
    }
    Ok(samples)
}

/// What a `tfhd` says.
#[derive(Default)]
struct Tfhd {
    track_id: u32,
    flags: u32,
    base_data_offset: Option<u64>,
    default_duration: Option<u32>,
    default_size: Option<u32>,
    default_flags: Option<u32>,
}

fn parse_tfhd(payload: &[u8], base: u64) -> Result<Tfhd, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let (_, flags) = full_box(&mut b)?;
    let mut tfhd = Tfhd {
        track_id: b.u32()?,
        flags,
        ..Tfhd::default()
    };
    if flags & 0x1 != 0 {
        tfhd.base_data_offset = Some(b.u64()?);
    }
    if flags & 0x2 != 0 {
        b.u32()?;
    }
    if flags & 0x8 != 0 {
        tfhd.default_duration = Some(b.u32()?);
    }
    if flags & 0x10 != 0 {
        tfhd.default_size = Some(b.u32()?);
    }
    if flags & 0x20 != 0 {
        tfhd.default_flags = Some(b.u32()?);
    }
    Ok(tfhd)
}

fn parse_tfdt(payload: &[u8], base: u64) -> Result<i64, ContainerError> {
    let mut b = Bytes::new(payload, base);
    let (version, _) = full_box(&mut b)?;
    let time = if version == 1 {
        b.u64()?
    } else {
        u64::from(b.u32()?)
    };
    i64::try_from(time).map_err(|_| b.error("decode time out of range"))
}

/// The context a movie fragment is read in.
struct FragmentContext {
    track_id: u32,
    trex: Trex,
    file_len: u64,
}

/// Reads one `moof`: appends the selected track's samples to `out`.
/// `next_dts` is the selected track's running decode time.
fn parse_moof(
    ctx: &FragmentContext,
    moof_offset: u64,
    payload: &[u8],
    payload_offset: u64,
    out: &mut Vec<Sample>,
    next_dts: &mut i64,
) -> Result<(), ContainerError> {
    let mut previous_end = moof_offset;
    let mut first = true;
    let mut b = Bytes::new(payload, payload_offset);
    while let Some(child) = next_box(&mut b)? {
        if &child.kind != b"traf" {
            continue;
        }
        parse_traf(
            ctx,
            moof_offset,
            first,
            &mut previous_end,
            &child,
            out,
            next_dts,
        )?;
        first = false;
    }
    Ok(())
}

fn parse_traf(
    ctx: &FragmentContext,
    moof_offset: u64,
    first: bool,
    previous_end: &mut u64,
    traf: &BoxRef<'_>,
    out: &mut Vec<Sample>,
    next_dts: &mut i64,
) -> Result<(), ContainerError> {
    // The header and the decode time come before the runs.
    let mut tfhd = None;
    let mut tfdt = None;
    let mut b = Bytes::new(traf.payload, traf.payload_offset);
    while let Some(child) = next_box(&mut b)? {
        match &child.kind {
            b"tfhd" if tfhd.is_none() => {
                tfhd = Some(parse_tfhd(child.payload, child.payload_offset)?);
            }
            b"tfdt" if tfdt.is_none() => {
                tfdt = Some(parse_tfdt(child.payload, child.payload_offset)?);
            }
            _ => {}
        }
    }
    let tfhd =
        tfhd.ok_or_else(|| malformed(traf.payload_offset, "track fragment without a header"))?;
    let selected = tfhd.track_id == ctx.track_id;
    let base = match tfhd.base_data_offset {
        Some(explicit) => explicit,
        None if tfhd.flags & 0x2_0000 != 0 || first => moof_offset,
        None => *previous_end,
    };
    if selected && let Some(time) = tfdt {
        *next_dts = time;
    }
    let default_duration = tfhd.default_duration.unwrap_or(ctx.trex.duration);
    let default_size = tfhd.default_size.unwrap_or(ctx.trex.size);
    let default_flags = tfhd.default_flags.unwrap_or(ctx.trex.flags);

    let mut cursor = base;
    let mut b = Bytes::new(traf.payload, traf.payload_offset);
    while let Some(child) = next_box(&mut b)? {
        if &child.kind != b"trun" {
            continue;
        }
        let mut r = Bytes::new(child.payload, child.payload_offset);
        let (_, flags) = full_box(&mut r)?;
        let count = r.u32()?;
        let data_offset = if flags & 0x1 != 0 {
            Some(i64::from(r.i32()?))
        } else {
            None
        };
        let first_flags = if flags & 0x4 != 0 {
            Some(r.u32()?)
        } else {
            None
        };
        let entry_size = 4 * [0x100, 0x200, 0x400, 0x800]
            .iter()
            .filter(|&&bit| flags & bit != 0)
            .count();
        if entry_size > 0 {
            checked_count(&r, count, entry_size)?;
        } else if u64::from(count) > MAX_SAMPLES.min(ctx.file_len) {
            return Err(ContainerError::Limit(format!(
                "{count} samples in one run (the limit is {MAX_SAMPLES})"
            )));
        }
        if selected && out.len() as u64 + u64::from(count) > MAX_SAMPLES {
            return Err(ContainerError::Limit(format!(
                "more than {MAX_SAMPLES} samples"
            )));
        }
        let mut offset = match data_offset {
            Some(delta) => base
                .checked_add_signed(delta)
                .ok_or_else(|| r.error("data offset out of range"))?,
            None => cursor,
        };
        for i in 0..count {
            let duration = if flags & 0x100 != 0 {
                r.u32()?
            } else {
                default_duration
            };
            let size = if flags & 0x200 != 0 {
                r.u32()?
            } else {
                default_size
            };
            let sample_flags = if flags & 0x400 != 0 {
                r.u32()?
            } else if i == 0
                && let Some(first_flags) = first_flags
            {
                first_flags
            } else {
                default_flags
            };
            let cts = if flags & 0x800 != 0 { r.i32()? } else { 0 };
            if selected {
                out.push(Sample {
                    offset,
                    size,
                    dts: *next_dts,
                    duration,
                    cts,
                    key: sample_flags & NON_SYNC == 0,
                });
                *next_dts = next_dts.saturating_add(i64::from(duration));
            }
            offset = offset.saturating_add(u64::from(size));
        }
        cursor = offset;
    }
    *previous_end = cursor;
    Ok(())
}

/// The ISO base media file demuxer.
pub(super) struct Mp4 {
    src: Source,
    /// The movie box's payload; the sample tables are parsed from it on
    /// `select`.
    moov: Vec<u8>,
    moov_offset: u64,
    infos: Vec<TrackInfo>,
    entries: Vec<Entry>,
    trex: Vec<Trex>,
    fragmented: bool,
    selected: usize,
    samples: Vec<Sample>,
    cursor: usize,
    /// Where the next top-level box of the fragment scan starts.
    fragment_pos: u64,
    fragments_done: bool,
    /// The selected track's running decode time across fragments.
    next_dts: i64,
    /// A read failed: `next_packet` returns `Ok(None)` until the next
    /// reposition.
    failed: bool,
    observed: Observed,
}

impl Mp4 {
    /// Reads the file's boxes up to the first `moov` and parses its tracks.
    pub(super) fn open(mut src: Source) -> Result<Mp4, ContainerError> {
        let mut offset = 0;
        let mut found = None;
        while let Some(header) = read_box_header(&mut src, offset)? {
            if &header.kind == b"moov" {
                if header.clamped {
                    return Err(malformed(
                        header.offset,
                        "movie box extends past the end of the file",
                    ));
                }
                found = Some(header);
                break;
            }
            offset = header.end;
        }
        let header = found.ok_or_else(|| malformed(offset, "no movie box"))?;
        let moov = src.read_vec(
            header.payload_offset(),
            header.payload_size(),
            MAX_METADATA_SIZE,
            "movie box",
        )?;
        let moov_offset = header.payload_offset();

        let mut infos = Vec::new();
        let mut entries = Vec::new();
        let mut trex = Vec::new();
        let mut traks: Vec<(Range<usize>, u64)> = Vec::new();
        let mut fragmented = false;
        let mut b = Bytes::new(&moov, moov_offset);
        while let Some(child) = next_box(&mut b)? {
            match &child.kind {
                b"trak" => {
                    if traks.len() >= MAX_TRACKS {
                        return Err(ContainerError::Limit(format!(
                            "more than {MAX_TRACKS} tracks"
                        )));
                    }
                    let start = (child.payload_offset - moov_offset) as usize;
                    traks.push((start..start + child.payload.len(), child.payload_offset));
                }
                b"mvex" => {
                    fragmented = true;
                    let mut e = Bytes::new(child.payload, child.payload_offset);
                    while let Some(item) = next_box(&mut e)? {
                        if &item.kind == b"trex" {
                            let mut t = Bytes::new(item.payload, item.payload_offset);
                            full_box(&mut t)?;
                            let track_id = t.u32()?;
                            t.u32()?;
                            trex.push(Trex {
                                track_id,
                                duration: t.u32()?,
                                size: t.u32()?,
                                flags: t.u32()?,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        for (range, base) in traks {
            let (info, entry) = parse_trak(&moov[range], base, moov_offset, fragmented, 2)?;
            infos.push(info);
            entries.push(entry);
        }
        Ok(Mp4 {
            src,
            moov,
            moov_offset,
            infos,
            entries,
            trex,
            fragmented,
            selected: 0,
            samples: Vec::new(),
            cursor: 0,
            fragment_pos: 0,
            fragments_done: true,
            next_dts: 0,
            failed: false,
            observed: Observed::default(),
        })
    }

    /// Reads the next `moof` of the file; `false` at the end of the file.
    fn read_fragment(&mut self) -> Result<bool, ContainerError> {
        loop {
            let Some(header) = read_box_header(&mut self.src, self.fragment_pos)? else {
                self.fragments_done = true;
                return Ok(false);
            };
            self.fragment_pos = header.end;
            if &header.kind != b"moof" {
                continue;
            }
            if header.clamped {
                self.fragments_done = true;
                return Err(malformed(
                    header.offset,
                    "fragment extends past the end of the file",
                ));
            }
            let payload = self.src.read_vec(
                header.payload_offset(),
                header.payload_size(),
                MAX_METADATA_SIZE,
                "movie fragment",
            )?;
            let track_id = u32::try_from(self.infos[self.selected].id).unwrap_or(0);
            let ctx = FragmentContext {
                track_id,
                trex: self
                    .trex
                    .iter()
                    .find(|t| t.track_id == track_id)
                    .copied()
                    .unwrap_or_default(),
                file_len: self.src.len(),
            };
            let before = self.samples.len();
            parse_moof(
                &ctx,
                header.offset,
                &payload,
                header.payload_offset(),
                &mut self.samples,
                &mut self.next_dts,
            )?;
            let added = (self.samples.len() - before) as u64;
            let info = &mut self.infos[self.selected];
            info.frame_count = Some(info.frame_count.unwrap_or(0) + added);
            return Ok(true);
        }
    }

    fn pts(&self, sample: &Sample) -> i64 {
        let shift = self.entries[self.selected].shift;
        sample
            .dts
            .saturating_add(i64::from(sample.cts))
            .saturating_sub(shift)
    }

    fn read_next(&mut self) -> Result<Option<Packet>, ContainerError> {
        loop {
            if let Some(&sample) = self.samples.get(self.cursor) {
                if u64::from(sample.size) > MAX_PACKET_SIZE {
                    return Err(ContainerError::Limit(format!(
                        "packet of {} bytes (the limit is {MAX_PACKET_SIZE})",
                        sample.size
                    )));
                }
                // The range is checked against the file before the buffer
                // exists: a corrupt size must not allocate.
                let fits = sample
                    .offset
                    .checked_add(u64::from(sample.size))
                    .is_some_and(|end| end <= self.src.len());
                if !fits {
                    return Err(malformed(
                        sample.offset,
                        format!(
                            "sample of {} bytes extends past the end of the file",
                            sample.size
                        ),
                    ));
                }
                let mut data = vec![0; sample.size as usize];
                self.src.read_exact_at(sample.offset, &mut data)?;
                self.cursor += 1;
                let shift = self.entries[self.selected].shift;
                let pts = self.pts(&sample);
                let duration = Some(i64::from(sample.duration));
                self.observed.record(pts, duration);
                return Ok(Some(Packet {
                    track: self.infos[self.selected].id,
                    data,
                    pts,
                    dts: Some(sample.dts.saturating_sub(shift)),
                    duration,
                    time_base: self.infos[self.selected].time_base,
                    keyframe: sample.key,
                    pos: sample.offset,
                }));
            }
            if self.fragments_done || !self.read_fragment()? {
                self.observed.finish();
                return Ok(None);
            }
        }
    }
}

impl Format for Mp4 {
    fn tracks(&self) -> &[TrackInfo] {
        &self.infos
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn select(&mut self, track: u64) -> Result<(), ContainerError> {
        let index = self
            .infos
            .iter()
            .position(|t| t.id == track)
            .ok_or_else(|| malformed(0, "no track with that id"))?;
        if self.entries[index].encrypted {
            return Err(ContainerError::Unsupported("an encrypted track".to_owned()));
        }
        self.selected = index;
        self.samples = Vec::new();
        self.cursor = 0;
        self.failed = false;
        self.next_dts = 0;
        self.observed = Observed::default();
        self.observed.reposition(true);
        if let Some(range) = self.entries[index].stbl.clone() {
            let base = self.moov_offset + range.start as u64;
            let tables = parse_tables(&self.moov[range.clone()], base, self.src.len())?;
            self.samples = build_samples(&tables, base)?;
        }
        if let Some(last) = self.samples.last() {
            self.next_dts = last.dts.saturating_add(i64::from(last.duration));
        }
        let table_count = self.samples.len() as u64;
        self.infos[index].frame_count = if table_count == 0 && self.fragmented {
            None
        } else {
            Some(table_count)
        };
        self.fragment_pos = 0;
        self.fragments_done = !self.fragmented;
        if self.fragmented && self.samples.is_empty() {
            // The first fragment with samples of the track.
            while self.samples.is_empty() && !self.fragments_done {
                if !self.read_fragment()? {
                    break;
                }
            }
        }
        Ok(())
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, ContainerError> {
        if self.failed {
            return Ok(None);
        }
        match self.read_next() {
            Ok(packet) => Ok(packet),
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }

    fn rewind(&mut self) -> Result<(), ContainerError> {
        self.cursor = 0;
        self.failed = false;
        self.observed.reposition(true);
        Ok(())
    }

    fn seek_keyframe(&mut self, pts: i64) -> Result<Option<i64>, ContainerError> {
        while !self.fragments_done {
            self.read_fragment()?;
        }
        self.failed = false;
        let mut best: Option<usize> = None;
        let mut first: Option<usize> = None;
        for (index, sample) in self.samples.iter().enumerate() {
            if !sample.key {
                continue;
            }
            first.get_or_insert(index);
            if self.pts(sample) > pts {
                break;
            }
            best = Some(index);
        }
        let Some(index) = best.or(first) else {
            self.cursor = 0;
            self.observed.reposition(true);
            return Ok(None);
        };
        self.cursor = index;
        self.observed.reposition(index == 0);
        Ok(Some(self.pts(&self.samples[index])))
    }

    fn duration(&self) -> Option<i64> {
        self.infos[self.selected]
            .duration
            .or_else(|| self.observed.duration())
    }
}
