// HyperTK, no upstream counterpart: the Matroska and WebM demuxer, written
// from RFC 8794 (EBML), RFC 9559 (Matroska) and the WebM and Matroska codec
// mappings. Owner: video-container.
//! The Matroska/WebM demuxer. See the module documentation of [`super`] for
//! what it reads.

use std::collections::VecDeque;
use std::ops::Range;

use super::Format;
use super::io::{Observed, Source, malformed};
use super::limits::{MAX_CODEC_CONFIG_SIZE, MAX_METADATA_SIZE, MAX_PACKET_SIZE, MAX_TRACKS};
use crate::error::ContainerError;
use crate::types::{
    ChromaLocation, Codec, ColorInfo, ColorPrimaries, ContainerFormat, ContentLightLevel,
    HdrMetadata, MasteringDisplay, MatrixCoefficients, Packet, TimeBase, TrackInfo,
    TransferCharacteristics,
};

// Element IDs (RFC 8794, RFC 9559).
const EBML: u32 = 0x1A45_DFA3;
const EBML_MAX_ID_LENGTH: u32 = 0x42F2;
const EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
const DOC_TYPE: u32 = 0x4282;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_TYPE: u32 = 0x83;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63A2;
const DEFAULT_DURATION: u32 = 0x23_E383;
const VIDEO: u32 = 0xE0;
const PIXEL_WIDTH: u32 = 0xB0;
const PIXEL_HEIGHT: u32 = 0xBA;
const PIXEL_CROP_BOTTOM: u32 = 0x54AA;
const PIXEL_CROP_TOP: u32 = 0x54BB;
const PIXEL_CROP_LEFT: u32 = 0x54CC;
const PIXEL_CROP_RIGHT: u32 = 0x54DD;
const DISPLAY_WIDTH: u32 = 0x54B0;
const DISPLAY_HEIGHT: u32 = 0x54BA;
const DISPLAY_UNIT: u32 = 0x54B2;
const COLOUR: u32 = 0x55B0;
const MATRIX_COEFFICIENTS: u32 = 0x55B1;
const CHROMA_SITING_HORZ: u32 = 0x55B7;
const CHROMA_SITING_VERT: u32 = 0x55B8;
const RANGE: u32 = 0x55B9;
const TRANSFER_CHARACTERISTICS: u32 = 0x55BA;
const PRIMARIES: u32 = 0x55BB;
const MAX_CLL: u32 = 0x55BC;
const MAX_FALL: u32 = 0x55BD;
const MASTERING_METADATA: u32 = 0x55D0;
const PRIMARY_R_X: u32 = 0x55D1;
const PRIMARY_R_Y: u32 = 0x55D2;
const PRIMARY_G_X: u32 = 0x55D3;
const PRIMARY_G_Y: u32 = 0x55D4;
const PRIMARY_B_X: u32 = 0x55D5;
const PRIMARY_B_Y: u32 = 0x55D6;
const WHITE_POINT_X: u32 = 0x55D7;
const WHITE_POINT_Y: u32 = 0x55D8;
const LUMINANCE_MAX: u32 = 0x55D9;
const LUMINANCE_MIN: u32 = 0x55DA;
const CONTENT_ENCODINGS: u32 = 0x6D80;
const CONTENT_ENCODING: u32 = 0x6240;
const CONTENT_ENCODING_TYPE: u32 = 0x5033;
const CONTENT_COMPRESSION: u32 = 0x5034;
const CONTENT_COMP_ALGO: u32 = 0x4254;
const CONTENT_COMP_SETTINGS: u32 = 0x4255;
const CONTENT_ENCRYPTION: u32 = 0x5035;
const CLUSTER: u32 = 0x1F43_B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_DURATION: u32 = 0x9B;
const REFERENCE_BLOCK: u32 = 0xFB;
const CUES: u32 = 0x1C53_BB6B;
const CUE_POINT: u32 = 0xBB;
const CUE_TIME: u32 = 0xB3;
const CUE_TRACK_POSITIONS: u32 = 0xB7;
const CUE_TRACK: u32 = 0xF7;
const CUE_CLUSTER_POSITION: u32 = 0xF1;
const TAGS: u32 = 0x1254_C367;
const CHAPTERS: u32 = 0x1043_A770;
const ATTACHMENTS: u32 = 0x1941_A469;

/// The elements that sit directly in the segment: one of them ends a
/// cluster of unknown size.
fn is_level_one(id: u32) -> bool {
    matches!(
        id,
        SEEK_HEAD | INFO | TRACKS | CUES | CLUSTER | TAGS | CHAPTERS | ATTACHMENTS
    )
}

/// An EBML variable-length integer at the start of a buffer.
enum Vint {
    Value {
        /// The value without the length marker (an ID keeps it).
        value: u64,
        len: usize,
        /// Every value bit is 1: "unknown" as a size.
        unknown: bool,
    },
    /// The buffer ends inside it.
    Short,
    /// A first byte of 0: a length of more than eight bytes.
    Invalid,
}

fn parse_vint(data: &[u8], keep_marker: bool) -> Vint {
    let Some(&first) = data.first() else {
        return Vint::Short;
    };
    if first == 0 {
        return Vint::Invalid;
    }
    let len = first.leading_zeros() as usize + 1;
    if data.len() < len {
        return Vint::Short;
    }
    let mut value = u64::from(first);
    if !keep_marker {
        value &= (1u64 << (8 - len)) - 1;
    }
    for &byte in &data[1..len] {
        value = (value << 8) | u64::from(byte);
    }
    let all_ones = (1u64 << (7 * len)) - 1;
    Vint::Value {
        value,
        len,
        unknown: !keep_marker && value == all_ones,
    }
}

/// An element header read from the file.
struct Element {
    id: u32,
    offset: u64,
    header_len: u64,
    /// `None` for an unknown size.
    size: Option<u64>,
}

impl Element {
    fn data_start(&self) -> u64 {
        self.offset + self.header_len
    }

    /// The offset after the element's data; `None` for an unknown size.
    fn end(&self) -> Result<Option<u64>, ContainerError> {
        match self.size {
            None => Ok(None),
            Some(size) => self
                .data_start()
                .checked_add(size)
                .map(Some)
                .ok_or_else(|| malformed(self.offset, "element size overflows")),
        }
    }
}

/// The element header at `offset`; `None` at the end of the file or when
/// the file ends inside the header.
fn read_element(src: &mut Source, offset: u64) -> Result<Option<Element>, ContainerError> {
    let head = src.read_up_to(offset, 12)?;
    if head.is_empty() {
        return Ok(None);
    }
    let (id, id_len) = match parse_vint(&head, true) {
        Vint::Value { value, len, .. } if len <= 4 => (value as u32, len),
        Vint::Short => return Ok(None),
        _ => return Err(malformed(offset, "invalid element ID")),
    };
    match parse_vint(&head[id_len..], false) {
        Vint::Value {
            value,
            len,
            unknown,
        } => Ok(Some(Element {
            id,
            offset,
            header_len: (id_len + len) as u64,
            size: if unknown { None } else { Some(value) },
        })),
        Vint::Short => Ok(None),
        Vint::Invalid => Err(malformed(offset, "invalid element size")),
    }
}

/// A child of a master element held in memory: `(id, payload, payload
/// file offset)`.
type Child<'a> = (u32, &'a [u8], u64);

/// The children of a master element held in memory.
struct Elems<'a> {
    data: &'a [u8],
    pos: usize,
    base: u64,
}

impl<'a> Elems<'a> {
    fn new(data: &'a [u8], base: u64) -> Elems<'a> {
        Elems { data, pos: 0, base }
    }

    /// `(id, payload, payload file offset)` of the next child.
    fn next(&mut self) -> Result<Option<Child<'a>>, ContainerError> {
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        let here = self.base + self.pos as u64;
        let rest = &self.data[self.pos..];
        let (id, id_len) = match parse_vint(rest, true) {
            Vint::Value { value, len, .. } if len <= 4 => (value as u32, len),
            _ => return Err(malformed(here, "invalid element ID")),
        };
        let (size, size_len) = match parse_vint(&rest[id_len..], false) {
            Vint::Value {
                value,
                len,
                unknown: false,
            } => (value, len),
            Vint::Value { unknown: true, .. } => {
                return Err(malformed(here, "unknown size inside a metadata element"));
            }
            _ => return Err(malformed(here, "invalid element size")),
        };
        let start = id_len + size_len;
        if size > (rest.len() - start) as u64 {
            return Err(malformed(here, "element extends past its parent"));
        }
        let end = start + size as usize;
        self.pos += end;
        Ok(Some((id, &rest[start..end], here + start as u64)))
    }
}

fn uint(data: &[u8], offset: u64) -> Result<u64, ContainerError> {
    if data.len() > 8 {
        return Err(malformed(offset, "integer wider than eight bytes"));
    }
    Ok(data.iter().fold(0, |acc, &b| (acc << 8) | u64::from(b)))
}

fn float(data: &[u8], offset: u64) -> Result<f64, ContainerError> {
    match data.len() {
        0 => Ok(0.0),
        4 => Ok(f64::from(f32::from_be_bytes([
            data[0], data[1], data[2], data[3],
        ]))),
        8 => Ok(f64::from_be_bytes([
            data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
        ])),
        _ => Err(malformed(offset, "float of an invalid width")),
    }
}

fn string(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// A cue point of one track.
#[derive(Clone, Copy)]
struct Cue {
    time: u64,
    track: u64,
    /// Relative to the segment's data.
    cluster: u64,
}

/// A track as `Tracks` describes it, beyond its [`TrackInfo`].
struct MkvTrack {
    number: u64,
    /// `DefaultDuration` in nanoseconds.
    default_duration_ns: Option<u64>,
    /// `DefaultDuration` in ticks (filled when the time scale is known).
    default_duration: Option<i64>,
    /// The bytes header stripping removed from every frame.
    strip: Vec<u8>,
    unsupported: Option<&'static str>,
}

#[derive(Default)]
struct Colour {
    matrix: u64,
    range: u64,
    transfer: u64,
    primaries: u64,
    siting_horz: u64,
    siting_vert: u64,
    max_cll: Option<u64>,
    max_fall: Option<u64>,
    mastering: Option<MasteringDisplay>,
}

fn parse_mastering(data: &[u8], base: u64) -> Result<MasteringDisplay, ContainerError> {
    let mut m = MasteringDisplay {
        primaries: [(0.0, 0.0); 3],
        white_point: (0.0, 0.0),
        max_luminance: 0.0,
        min_luminance: 0.0,
    };
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        let value = float(payload, offset)?;
        match id {
            PRIMARY_R_X => m.primaries[0].0 = value,
            PRIMARY_R_Y => m.primaries[0].1 = value,
            PRIMARY_G_X => m.primaries[1].0 = value,
            PRIMARY_G_Y => m.primaries[1].1 = value,
            PRIMARY_B_X => m.primaries[2].0 = value,
            PRIMARY_B_Y => m.primaries[2].1 = value,
            WHITE_POINT_X => m.white_point.0 = value,
            WHITE_POINT_Y => m.white_point.1 = value,
            LUMINANCE_MAX => m.max_luminance = value,
            LUMINANCE_MIN => m.min_luminance = value,
            _ => {}
        }
    }
    Ok(m)
}

fn parse_colour(data: &[u8], base: u64) -> Result<Colour, ContainerError> {
    let mut c = Colour {
        matrix: 2,
        transfer: 2,
        primaries: 2,
        ..Colour::default()
    };
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        match id {
            MATRIX_COEFFICIENTS => c.matrix = uint(payload, offset)?,
            RANGE => c.range = uint(payload, offset)?,
            TRANSFER_CHARACTERISTICS => c.transfer = uint(payload, offset)?,
            PRIMARIES => c.primaries = uint(payload, offset)?,
            CHROMA_SITING_HORZ => c.siting_horz = uint(payload, offset)?,
            CHROMA_SITING_VERT => c.siting_vert = uint(payload, offset)?,
            MAX_CLL => c.max_cll = Some(uint(payload, offset)?),
            MAX_FALL => c.max_fall = Some(uint(payload, offset)?),
            MASTERING_METADATA => c.mastering = Some(parse_mastering(payload, offset)?),
            _ => {}
        }
    }
    Ok(c)
}

/// The reason a track cannot be read, and the bytes header stripping
/// removed.
fn parse_encodings(
    data: &[u8],
    base: u64,
) -> Result<(Option<&'static str>, Vec<u8>), ContainerError> {
    let mut unsupported = None;
    let mut strip = Vec::new();
    let mut count = 0;
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        if id != CONTENT_ENCODING {
            continue;
        }
        count += 1;
        let mut kind = 0;
        let mut algo = 0;
        let mut settings: &[u8] = &[];
        let mut has_encryption = false;
        let mut c = Elems::new(payload, offset);
        while let Some((id, payload, offset)) = c.next()? {
            match id {
                CONTENT_ENCODING_TYPE => kind = uint(payload, offset)?,
                CONTENT_ENCRYPTION => has_encryption = true,
                CONTENT_COMPRESSION => {
                    let mut k = Elems::new(payload, offset);
                    while let Some((id, payload, offset)) = k.next()? {
                        match id {
                            CONTENT_COMP_ALGO => algo = uint(payload, offset)?,
                            CONTENT_COMP_SETTINGS => settings = payload,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if kind == 1 || has_encryption {
            unsupported = Some("an encrypted track");
        } else if algo == 3 {
            if settings.len() as u64 > MAX_CODEC_CONFIG_SIZE {
                return Err(ContainerError::Limit("stripped header bytes".to_owned()));
            }
            strip = settings.to_vec();
        } else {
            unsupported = Some("a compressed track");
        }
    }
    if count > 1 && unsupported.is_none() {
        unsupported = Some("a track with several content encodings");
    }
    Ok((unsupported, strip))
}

fn codec_of(codec_id: &str) -> Option<Codec> {
    match codec_id {
        "V_MPEG4/ISO/AVC" => Some(Codec::H264),
        "V_MPEGH/ISO/HEVC" => Some(Codec::H265),
        "V_AV1" => Some(Codec::Av1),
        _ => None,
    }
}

fn to_h273(value: u64) -> u8 {
    u8::try_from(value).unwrap_or(2)
}

/// One `TrackEntry`; `None` when it has no number.
fn parse_track_entry(
    data: &[u8],
    base: u64,
) -> Result<Option<(TrackInfo, MkvTrack)>, ContainerError> {
    let mut number = None;
    let mut kind = 0;
    let mut codec_id = String::new();
    let mut config = Vec::new();
    let mut default_duration_ns = None;
    let (mut width, mut height) = (0u64, 0u64);
    let mut display = Display::default();
    let mut colour = None;
    let mut unsupported = None;
    let mut strip = Vec::new();
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        match id {
            TRACK_NUMBER => number = Some(uint(payload, offset)?),
            TRACK_TYPE => kind = uint(payload, offset)?,
            CODEC_ID => codec_id = string(payload),
            CODEC_PRIVATE => {
                if payload.len() as u64 > MAX_CODEC_CONFIG_SIZE {
                    return Err(ContainerError::Limit("CodecPrivate".to_owned()));
                }
                config = payload.to_vec();
            }
            DEFAULT_DURATION => default_duration_ns = Some(uint(payload, offset)?),
            VIDEO => {
                let mut v = Elems::new(payload, offset);
                while let Some((id, payload, offset)) = v.next()? {
                    match id {
                        PIXEL_WIDTH => width = uint(payload, offset)?,
                        PIXEL_HEIGHT => height = uint(payload, offset)?,
                        PIXEL_CROP_BOTTOM => display.crop[0] = uint(payload, offset)?,
                        PIXEL_CROP_TOP => display.crop[1] = uint(payload, offset)?,
                        PIXEL_CROP_LEFT => display.crop[2] = uint(payload, offset)?,
                        PIXEL_CROP_RIGHT => display.crop[3] = uint(payload, offset)?,
                        DISPLAY_WIDTH => display.width = Some(uint(payload, offset)?),
                        DISPLAY_HEIGHT => display.height = Some(uint(payload, offset)?),
                        DISPLAY_UNIT => display.unit = uint(payload, offset)?,
                        COLOUR => colour = Some(parse_colour(payload, offset)?),
                        _ => {}
                    }
                }
            }
            CONTENT_ENCODINGS => (unsupported, strip) = parse_encodings(payload, offset)?,
            _ => {}
        }
    }
    let Some(number) = number else {
        return Ok(None);
    };
    let video = kind == 1;
    let (color, hdr) = match colour {
        Some(c) if video => {
            let chroma_location = match (c.siting_horz, c.siting_vert) {
                (2, 2) => ChromaLocation::Center,
                (1, 1) => ChromaLocation::TopLeft,
                (2, 1) => ChromaLocation::Top,
                _ => ChromaLocation::Left,
            };
            let color = ColorInfo {
                primaries: ColorPrimaries::from_h273(to_h273(c.primaries)),
                transfer: TransferCharacteristics::from_h273(to_h273(c.transfer)),
                matrix: MatrixCoefficients::from_h273(to_h273(c.matrix)),
                full_range: c.range == 2,
                chroma_location,
            };
            let content_light = (c.max_cll.is_some() || c.max_fall.is_some()).then(|| {
                let clamp = |v: Option<u64>| u16::try_from(v.unwrap_or(0)).unwrap_or(u16::MAX);
                ContentLightLevel {
                    max_cll: clamp(c.max_cll),
                    max_fall: clamp(c.max_fall),
                }
            });
            (
                Some(color),
                HdrMetadata {
                    mastering: c.mastering,
                    content_light,
                },
            )
        }
        _ => (None, HdrMetadata::default()),
    };
    let clamp32 = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
    let info = TrackInfo {
        id: number,
        video,
        codec: if video && unsupported.is_none() {
            codec_of(&codec_id)
        } else {
            None
        },
        codec_id,
        codec_config: config,
        width: clamp32(width),
        height: clamp32(height),
        time_base: TimeBase::new(1, 1000),
        duration: None,
        frame_count: None,
        default_frame_duration: None,
        color,
        hdr,
        sample_aspect: if video {
            display.sample_aspect(width, height)
        } else {
            None
        },
    };
    let track = MkvTrack {
        number,
        default_duration_ns,
        default_duration: None,
        strip,
        unsupported: if video { unsupported } else { None },
    };
    Ok(Some((info, track)))
}

/// A track's display elements (RFC 9559, 5.1.4.1.28: `PixelCrop*`,
/// `DisplayWidth`, `DisplayHeight`, `DisplayUnit`).
#[derive(Default)]
struct Display {
    /// Bottom, top, left, right.
    crop: [u64; 4],
    width: Option<u64>,
    height: Option<u64>,
    unit: u64,
}

impl Display {
    /// The sample aspect ratio the display size gives the cropped picture
    /// of `width` × `height` pixels: `DisplayWidth` and `DisplayHeight`
    /// (pixels, centimetres, inches or a display aspect ratio: `DisplayUnit`
    /// 0 to 3) default to the cropped size, so without either one the
    /// pixels are square and there is nothing to say; `DisplayUnit` 4
    /// (unknown) states nothing.
    fn sample_aspect(&self, width: u64, height: u64) -> Option<(u32, u32)> {
        if self.unit > 3 || (self.width.is_none() && self.height.is_none()) {
            return None;
        }
        let [bottom, top, left, right] = self.crop;
        let cropped_width = width.checked_sub(left)?.checked_sub(right)?;
        let cropped_height = height.checked_sub(top)?.checked_sub(bottom)?;
        let display_width = self.width.unwrap_or(cropped_width);
        let display_height = self.height.unwrap_or(cropped_height);
        super::io::reduced_ratio(
            display_width.checked_mul(cropped_height)?,
            display_height.checked_mul(cropped_width)?,
        )
    }
}

/// The `Info` element: `(TimestampScale, Duration in ticks)`.
fn parse_info(data: &[u8], base: u64) -> Result<(u64, Option<f64>), ContainerError> {
    let mut scale = 1_000_000;
    let mut duration = None;
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        match id {
            TIMESTAMP_SCALE => scale = uint(payload, offset)?,
            DURATION => duration = Some(float(payload, offset)?),
            _ => {}
        }
    }
    Ok((scale, duration))
}

fn parse_cues(data: &[u8], base: u64) -> Result<Vec<Cue>, ContainerError> {
    let mut cues = Vec::new();
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        if id != CUE_POINT {
            continue;
        }
        let mut time = 0;
        let mut positions = Vec::new();
        let mut p = Elems::new(payload, offset);
        while let Some((id, payload, offset)) = p.next()? {
            match id {
                CUE_TIME => time = uint(payload, offset)?,
                CUE_TRACK_POSITIONS => {
                    let (mut track, mut cluster) = (0, None);
                    let mut t = Elems::new(payload, offset);
                    while let Some((id, payload, offset)) = t.next()? {
                        match id {
                            CUE_TRACK => track = uint(payload, offset)?,
                            CUE_CLUSTER_POSITION => cluster = Some(uint(payload, offset)?),
                            _ => {}
                        }
                    }
                    if let Some(cluster) = cluster {
                        positions.push((track, cluster));
                    }
                }
                _ => {}
            }
        }
        for (track, cluster) in positions {
            cues.push(Cue {
                time,
                track,
                cluster,
            });
        }
    }
    cues.sort_by_key(|c| c.time);
    Ok(cues)
}

/// `SeekHead`: `(element ID, position relative to the segment)`.
fn parse_seek_head(data: &[u8], base: u64) -> Result<Vec<(u32, u64)>, ContainerError> {
    let mut seeks = Vec::new();
    let mut e = Elems::new(data, base);
    while let Some((id, payload, offset)) = e.next()? {
        if id != SEEK {
            continue;
        }
        let (mut target, mut position) = (None, None);
        let mut s = Elems::new(payload, offset);
        while let Some((id, payload, offset)) = s.next()? {
            match id {
                SEEK_ID => target = Some(uint(payload, offset)?),
                SEEK_POSITION => position = Some(uint(payload, offset)?),
                _ => {}
            }
        }
        if let (Some(target), Some(position)) = (target, position)
            && let Ok(target) = u32::try_from(target)
        {
            seeks.push((target, position));
        }
    }
    Ok(seeks)
}

/// How the frames of a block are laced.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lacing {
    None,
    Xiph,
    FixedSize,
    Ebml,
}

/// The state of the element reader inside a cluster.
#[derive(Clone, Copy, Debug)]
struct Cluster {
    timestamp: i64,
    /// `None` for a cluster of unknown size.
    end: Option<u64>,
}

/// A block of the selected track found by the scanner.
struct Block {
    /// The offset of the `SimpleBlock` or `BlockGroup` element, and the
    /// cluster state there: where scanning resumes to find it again.
    element_offset: u64,
    cluster: Cluster,
    pts: i64,
    key: bool,
    lacing: Lacing,
    /// After the block header (track number, timecode, flags).
    payload_offset: u64,
    payload_size: u64,
    /// `BlockDuration` in ticks.
    duration: Option<i64>,
}

/// The Matroska/WebM demuxer.
pub(super) struct Mkv {
    src: Source,
    format: ContainerFormat,
    segment_start: u64,
    segment_end: u64,
    first_cluster: u64,
    infos: Vec<TrackInfo>,
    tracks: Vec<MkvTrack>,
    cues: Vec<Cue>,
    selected: usize,
    /// The offset of the next element the scanner reads.
    pos: u64,
    cluster: Option<Cluster>,
    pending: VecDeque<Packet>,
    failed: bool,
    observed: Observed,
}

/// Reads a metadata element completely: `Info`, `Tracks`, `Cues`,
/// `SeekHead`.
fn read_metadata(
    src: &mut Source,
    element: &Element,
    what: &str,
) -> Result<Vec<u8>, ContainerError> {
    let size = element
        .size
        .ok_or_else(|| malformed(element.offset, format!("{what} of unknown size")))?;
    src.read_vec(element.data_start(), size, MAX_METADATA_SIZE, what)
}

impl Mkv {
    /// Reads the EBML header and the segment's metadata.
    pub(super) fn open(mut src: Source) -> Result<Mkv, ContainerError> {
        let header = read_element(&mut src, 0)?
            .filter(|e| e.id == EBML)
            .ok_or(ContainerError::NotRecognized)?;
        let body = read_metadata(&mut src, &header, "EBML header")?;
        let mut doc_type = "matroska".to_owned();
        let mut e = Elems::new(&body, header.data_start());
        while let Some((id, payload, offset)) = e.next()? {
            match id {
                DOC_TYPE => doc_type = string(payload),
                EBML_MAX_ID_LENGTH if uint(payload, offset)? > 4 => {
                    return Err(ContainerError::Unsupported(
                        "EBML element IDs of more than four bytes".to_owned(),
                    ));
                }
                EBML_MAX_SIZE_LENGTH if uint(payload, offset)? > 8 => {
                    return Err(ContainerError::Unsupported(
                        "EBML sizes of more than eight bytes".to_owned(),
                    ));
                }
                _ => {}
            }
        }
        let format = match doc_type.as_str() {
            "webm" => ContainerFormat::WebM,
            "matroska" => ContainerFormat::Matroska,
            other => {
                return Err(ContainerError::Unsupported(format!(
                    "the EBML document type {other:?}"
                )));
            }
        };

        // The segment follows the header (other top-level elements are
        // skipped).
        let len = src.len();
        let mut offset = header.end()?.unwrap_or(len);
        let segment = loop {
            let element = read_element(&mut src, offset)?
                .ok_or_else(|| malformed(offset, "no Segment element"))?;
            if element.id == SEGMENT {
                break element;
            }
            offset = element
                .end()?
                .ok_or_else(|| malformed(offset, "no Segment element"))?;
        };
        let segment_start = segment.data_start();
        let segment_end = match segment.end()? {
            Some(end) => end.min(len),
            None => len,
        };

        let mut seeks = Vec::new();
        let mut info = None;
        let mut tracks = None;
        let mut cues = None;
        let mut first_cluster = None;
        let mut pos = segment_start;
        while pos < segment_end {
            let Some(element) = read_element(&mut src, pos)? else {
                break;
            };
            match element.id {
                SEEK_HEAD => {
                    let data = read_metadata(&mut src, &element, "SeekHead")?;
                    seeks.extend(parse_seek_head(&data, element.data_start())?);
                }
                INFO if info.is_none() => {
                    let data = read_metadata(&mut src, &element, "Info")?;
                    info = Some(parse_info(&data, element.data_start())?);
                }
                TRACKS if tracks.is_none() => {
                    tracks = Some(Self::read_tracks(&mut src, &element)?);
                }
                CUES if cues.is_none() => {
                    cues = Self::read_cues(&mut src, &element);
                }
                CLUSTER => {
                    first_cluster = Some(pos);
                    break;
                }
                _ => {}
            }
            match element.end()? {
                Some(end) => pos = end,
                None => break,
            }
        }
        // Metadata behind the clusters, found through the seek head.
        let lookup = |id: u32| {
            seeks
                .iter()
                .find(|&&(target, _)| target == id)
                .and_then(|&(_, position)| segment_start.checked_add(position))
                .filter(|&at| at < segment_end)
        };
        if info.is_none()
            && let Some(at) = lookup(INFO)
            && let Some(element) = read_element(&mut src, at)?.filter(|e| e.id == INFO)
        {
            let data = read_metadata(&mut src, &element, "Info")?;
            info = Some(parse_info(&data, element.data_start())?);
        }
        if tracks.is_none()
            && let Some(at) = lookup(TRACKS)
            && let Some(element) = read_element(&mut src, at)?.filter(|e| e.id == TRACKS)
        {
            tracks = Some(Self::read_tracks(&mut src, &element)?);
        }
        if cues.is_none()
            && let Some(at) = lookup(CUES)
            && let Ok(Some(element)) = read_element(&mut src, at)
            && element.id == CUES
        {
            cues = Self::read_cues(&mut src, &element);
        }
        let mut tracks = tracks.ok_or_else(|| malformed(segment_start, "no Tracks element"))?;

        let (scale, duration) = info.unwrap_or((1_000_000, None));
        let time_base = Self::time_base(scale)?;
        let duration = duration
            .filter(|d| d.is_finite() && *d >= 0.0)
            .map(|d| d.floor().min(i64::MAX as f64) as i64);
        let scale_ns = scale;
        for (info, track) in tracks.0.iter_mut().zip(tracks.1.iter_mut()) {
            info.time_base = time_base;
            info.duration = duration;
            track.default_duration = track
                .default_duration_ns
                .map(|ns| ((ns + scale_ns / 2) / scale_ns).min(i64::MAX as u64) as i64);
            info.default_frame_duration = track.default_duration;
        }
        let (infos, track_data) = tracks;
        Ok(Mkv {
            src,
            format,
            segment_start,
            segment_end,
            first_cluster: first_cluster.unwrap_or(segment_end),
            infos,
            tracks: track_data,
            cues: cues.unwrap_or_default(),
            selected: 0,
            pos: first_cluster.unwrap_or(segment_end),
            cluster: None,
            pending: VecDeque::new(),
            failed: false,
            observed: Observed::default(),
        })
    }

    /// `matroska` or `webm`, from the `DocType`.
    pub(super) fn format(&self) -> ContainerFormat {
        self.format
    }

    /// `TimestampScale` nanoseconds per tick as a reduced fraction of
    /// seconds.
    fn time_base(scale: u64) -> Result<TimeBase, ContainerError> {
        const NANOS: u64 = 1_000_000_000;
        if scale == 0 {
            return Err(malformed(0, "TimestampScale of zero"));
        }
        let (mut a, mut b) = (scale, NANOS);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let num = u32::try_from(scale / a)
            .map_err(|_| ContainerError::Limit("TimestampScale".to_owned()))?;
        Ok(TimeBase::new(num, (NANOS / a) as u32))
    }

    fn read_tracks(
        src: &mut Source,
        element: &Element,
    ) -> Result<(Vec<TrackInfo>, Vec<MkvTrack>), ContainerError> {
        let data = read_metadata(src, element, "Tracks")?;
        let mut infos = Vec::new();
        let mut tracks = Vec::new();
        let mut e = Elems::new(&data, element.data_start());
        while let Some((id, payload, offset)) = e.next()? {
            if id != TRACK_ENTRY {
                continue;
            }
            if infos.len() >= MAX_TRACKS {
                return Err(ContainerError::Limit(format!(
                    "more than {MAX_TRACKS} tracks"
                )));
            }
            if let Some((info, track)) = parse_track_entry(payload, offset)? {
                infos.push(info);
                tracks.push(track);
            }
        }
        Ok((infos, tracks))
    }

    /// Cues are an index: a broken one is not worth failing the file for.
    fn read_cues(src: &mut Source, element: &Element) -> Option<Vec<Cue>> {
        let result = read_metadata(src, element, "Cues")
            .and_then(|data| parse_cues(&data, element.data_start()));
        match result {
            Ok(cues) => Some(cues),
            Err(e) => {
                log::debug!("ignoring the Cues element: {e}");
                None
            }
        }
    }

    fn read_uint(&mut self, element: &Element) -> Result<u64, ContainerError> {
        let size = element
            .size
            .ok_or_else(|| malformed(element.offset, "unknown size on an integer"))?;
        if size > 8 {
            return Err(malformed(element.offset, "integer wider than eight bytes"));
        }
        let mut buf = [0u8; 8];
        self.src
            .read_exact_at(element.data_start(), &mut buf[..size as usize])?;
        uint(&buf[..size as usize], element.offset)
    }

    /// The header of the block whose data starts at `offset`: track number,
    /// timecode, flags, and the header's length.
    fn read_block_header(
        &mut self,
        offset: u64,
        size: u64,
    ) -> Result<(u64, i16, u8, u64), ContainerError> {
        let head = self.src.read_up_to(offset, size.min(12) as usize)?;
        let Vint::Value { value, len, .. } = parse_vint(&head, false) else {
            return Err(malformed(offset, "invalid block header"));
        };
        if head.len() < len + 3 {
            return Err(malformed(offset, "truncated block header"));
        }
        let timecode = i16::from_be_bytes([head[len], head[len + 1]]);
        Ok((value, timecode, head[len + 2], (len + 3) as u64))
    }

    /// The block in `data` (a `SimpleBlock` or a `Block`); `None` when it
    /// belongs to another track.
    fn make_block(
        &mut self,
        element: &Element,
        cluster: Cluster,
        data: Range<u64>,
        key_from_group: Option<bool>,
        duration: Option<u64>,
    ) -> Result<Option<Block>, ContainerError> {
        let size = data.end - data.start;
        let (track, timecode, flags, header_len) = self.read_block_header(data.start, size)?;
        if track != self.tracks[self.selected].number {
            return Ok(None);
        }
        if header_len > size {
            return Err(malformed(data.start, "truncated block header"));
        }
        let lacing = match (flags >> 1) & 3 {
            0 => Lacing::None,
            1 => Lacing::Xiph,
            2 => Lacing::FixedSize,
            _ => Lacing::Ebml,
        };
        Ok(Some(Block {
            element_offset: element.offset,
            cluster,
            pts: cluster.timestamp.saturating_add(i64::from(timecode)),
            key: key_from_group.unwrap_or(flags & 0x80 != 0),
            lacing,
            payload_offset: data.start + header_len,
            payload_size: size - header_len,
            duration: duration.map(|d| i64::try_from(d).unwrap_or(i64::MAX)),
        }))
    }

    /// A `BlockGroup`: its block, duration and references.
    fn parse_group(
        &mut self,
        element: &Element,
        cluster: Cluster,
        end: u64,
    ) -> Result<Option<Block>, ContainerError> {
        let mut block = None;
        let mut duration = None;
        let mut has_reference = false;
        let mut pos = element.data_start();
        while pos < end {
            let child = read_element(&mut self.src, pos)?
                .ok_or_else(|| malformed(pos, "truncated block group"))?;
            let child_end = child
                .end()?
                .ok_or_else(|| malformed(pos, "unknown size inside a block group"))?;
            if child_end > end {
                return Err(malformed(pos, "element extends past its block group"));
            }
            match child.id {
                BLOCK if block.is_none() => block = Some(child.data_start()..child_end),
                BLOCK_DURATION => duration = Some(self.read_uint(&child)?),
                REFERENCE_BLOCK => has_reference = true,
                _ => {}
            }
            pos = child_end;
        }
        let Some(data) = block else {
            return Ok(None);
        };
        self.make_block(element, cluster, data, Some(!has_reference), duration)
    }

    /// The next block of the selected track.
    fn scan_next(&mut self) -> Result<Option<Block>, ContainerError> {
        loop {
            if self.pos >= self.segment_end {
                return Ok(None);
            }
            let Some(element) = read_element(&mut self.src, self.pos)? else {
                return Ok(None);
            };
            let end = element.end()?;
            let Some(mut cluster) = self.cluster else {
                match element.id {
                    CLUSTER => {
                        self.cluster = Some(Cluster {
                            timestamp: 0,
                            end: end.map(|e| e.min(self.segment_end)),
                        });
                        self.pos = element.data_start();
                    }
                    _ => match end {
                        Some(end) => self.pos = end,
                        None => return Ok(None),
                    },
                }
                continue;
            };
            if cluster.end.is_some_and(|e| self.pos >= e) || is_level_one(element.id) {
                self.cluster = None;
                continue;
            }
            if let (Some(end), Some(cluster_end)) = (end, cluster.end)
                && end > cluster_end
            {
                return Err(malformed(
                    element.offset,
                    "element extends past its cluster",
                ));
            }
            match element.id {
                TIMESTAMP => {
                    let value = self.read_uint(&element)?;
                    cluster.timestamp = i64::try_from(value)
                        .map_err(|_| malformed(element.offset, "cluster timestamp out of range"))?;
                    self.cluster = Some(cluster);
                    self.pos = end.unwrap_or(element.data_start());
                }
                SIMPLE_BLOCK | BLOCK_GROUP => {
                    let end =
                        end.ok_or_else(|| malformed(element.offset, "block of unknown size"))?;
                    let block = if element.id == SIMPLE_BLOCK {
                        self.make_block(&element, cluster, element.data_start()..end, None, None)?
                    } else {
                        self.parse_group(&element, cluster, end)?
                    };
                    self.pos = end;
                    if let Some(block) = block {
                        return Ok(Some(block));
                    }
                }
                _ => match end {
                    Some(end) => self.pos = end,
                    None => {
                        return Err(malformed(
                            element.offset,
                            "unknown size on an element that is not a master",
                        ));
                    }
                },
            }
        }
    }

    /// Splits a laced payload into frame ranges.
    fn split_lace(
        lacing: Lacing,
        payload: &[u8],
        offset: u64,
    ) -> Result<Vec<Range<usize>>, ContainerError> {
        let bad = |what: &str| malformed(offset, what);
        let count = usize::from(*payload.first().ok_or_else(|| bad("empty laced block"))?) + 1;
        let mut pos = 1usize;
        let mut sizes: Vec<u64> = Vec::with_capacity(count);
        match lacing {
            Lacing::Xiph => {
                for _ in 0..count - 1 {
                    let mut size = 0u64;
                    loop {
                        let byte = *payload
                            .get(pos)
                            .ok_or_else(|| bad("truncated lace sizes"))?;
                        pos += 1;
                        size += u64::from(byte);
                        if byte != 255 {
                            break;
                        }
                    }
                    sizes.push(size);
                }
            }
            Lacing::Ebml => {
                if count > 1 {
                    let Vint::Value { value, len, .. } = parse_vint(&payload[pos..], false) else {
                        return Err(bad("invalid lace size"));
                    };
                    pos += len;
                    let mut size = value;
                    sizes.push(size);
                    for _ in 1..count - 1 {
                        let Vint::Value { value, len, .. } = parse_vint(&payload[pos..], false)
                        else {
                            return Err(bad("invalid lace size"));
                        };
                        pos += len;
                        let bias = (1i64 << (7 * len - 1)) - 1;
                        let delta = value as i64 - bias;
                        size = u64::try_from(size as i64 + delta)
                            .map_err(|_| bad("negative lace size"))?;
                        sizes.push(size);
                    }
                }
            }
            Lacing::FixedSize => {
                let total = payload.len() - pos;
                if !total.is_multiple_of(count) {
                    return Err(bad("fixed-size lace does not divide the block"));
                }
                sizes.extend(std::iter::repeat_n((total / count) as u64, count - 1));
            }
            Lacing::None => {}
        }
        let known = sizes.iter().fold(0u64, |a, &s| a.saturating_add(s));
        let rest = (payload.len() - pos.min(payload.len())) as u64;
        let last = rest
            .checked_sub(known)
            .ok_or_else(|| bad("lace sizes exceed the block"))?;
        sizes.push(last);
        let mut ranges = Vec::with_capacity(sizes.len());
        let mut at = pos;
        for size in sizes {
            let end = at + size as usize;
            ranges.push(at..end);
            at = end;
        }
        Ok(ranges)
    }

    /// Reads a block's frames into `pending`.
    fn fill_pending(&mut self, block: &Block) -> Result<(), ContainerError> {
        if block.payload_size > MAX_PACKET_SIZE {
            return Err(ContainerError::Limit(format!(
                "packet of {} bytes (the limit is {MAX_PACKET_SIZE})",
                block.payload_size
            )));
        }
        let track = &self.tracks[self.selected];
        let strip = track.strip.clone();
        let default_duration = track.default_duration;
        let id = self.infos[self.selected].id;
        let time_base = self.infos[self.selected].time_base;
        let strip_len = strip.len() as u64;
        if block.payload_size + strip_len > MAX_PACKET_SIZE {
            return Err(ContainerError::Limit(
                "packet with its stripped header".to_owned(),
            ));
        }
        let make = |data: Vec<u8>, index: i64, pos: u64, frames: i64| {
            let duration = if frames == 1 {
                block.duration.or(default_duration)
            } else {
                default_duration.or(block.duration.map(|d| d / frames))
            };
            Packet {
                track: id,
                data,
                pts: block
                    .pts
                    .saturating_add(index.saturating_mul(duration.unwrap_or(0))),
                dts: None,
                duration,
                time_base,
                keyframe: block.key && index == 0,
                pos,
            }
        };
        let fits = block
            .payload_offset
            .checked_add(block.payload_size)
            .is_some_and(|end| end <= self.src.len());
        if !fits {
            return Err(malformed(
                block.payload_offset,
                "block extends past the end of the file",
            ));
        }
        if block.lacing == Lacing::None {
            let mut data = Vec::with_capacity(strip.len() + block.payload_size as usize);
            data.extend_from_slice(&strip);
            data.resize(strip.len() + block.payload_size as usize, 0);
            self.src
                .read_exact_at(block.payload_offset, &mut data[strip.len()..])?;
            self.pending
                .push_back(make(data, 0, block.payload_offset, 1));
            return Ok(());
        }
        let payload = self.src.read_vec(
            block.payload_offset,
            block.payload_size,
            MAX_PACKET_SIZE,
            "laced block",
        )?;
        let ranges = Self::split_lace(block.lacing, &payload, block.payload_offset)?;
        let frames = ranges.len() as i64;
        for (index, range) in ranges.into_iter().enumerate() {
            let mut data = Vec::with_capacity(strip.len() + range.len());
            data.extend_from_slice(&strip);
            data.extend_from_slice(&payload[range.clone()]);
            let pos = block.payload_offset + range.start as u64;
            self.pending
                .push_back(make(data, index as i64, pos, frames));
        }
        Ok(())
    }

    fn read_next(&mut self) -> Result<Option<Packet>, ContainerError> {
        loop {
            if let Some(packet) = self.pending.pop_front() {
                self.observed.record(packet.pts, packet.duration);
                return Ok(Some(packet));
            }
            let Some(block) = self.scan_next()? else {
                self.observed.finish();
                return Ok(None);
            };
            self.fill_pending(&block)?;
        }
    }

    fn restart(&mut self) {
        self.pos = self.first_cluster;
        self.cluster = None;
        self.pending.clear();
        self.failed = false;
    }
}

impl Format for Mkv {
    fn tracks(&self) -> &[TrackInfo] {
        &self.infos
    }

    fn selected_index(&self) -> usize {
        self.selected
    }

    fn select(&mut self, track: u64) -> Result<(), ContainerError> {
        let index = self
            .tracks
            .iter()
            .position(|t| t.number == track)
            .ok_or_else(|| malformed(0, "no track with that number"))?;
        if let Some(reason) = self.tracks[index].unsupported {
            return Err(ContainerError::Unsupported(reason.to_owned()));
        }
        self.selected = index;
        self.observed = Observed::default();
        self.rewind()
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, ContainerError> {
        if self.failed {
            return Ok(None);
        }
        match self.read_next() {
            Ok(packet) => Ok(packet),
            Err(e) => {
                self.failed = true;
                self.pending.clear();
                Err(e)
            }
        }
    }

    fn rewind(&mut self) -> Result<(), ContainerError> {
        self.restart();
        self.observed.reposition(true);
        Ok(())
    }

    fn seek_keyframe(&mut self, pts: i64) -> Result<Option<i64>, ContainerError> {
        // The last cue of the track at or before the target, when it points
        // at a cluster.
        let number = self.tracks[self.selected].number;
        let mut start = self.first_cluster;
        let target = u64::try_from(pts).unwrap_or(0);
        if let Some(cue) = self
            .cues
            .iter()
            .rfind(|c| c.track == number && c.time <= target)
            && let Some(at) = self.segment_start.checked_add(cue.cluster)
            && at < self.segment_end
            && matches!(read_element(&mut self.src, at), Ok(Some(e)) if e.id == CLUSTER)
        {
            start = at;
        }
        self.restart();
        self.pos = start;

        // The cluster state and element of the best keyframe so far.
        let mut best: Option<(u64, Cluster, i64)> = None;
        let mut first: Option<(u64, Cluster, i64)> = None;
        loop {
            let block = match self.scan_next() {
                Ok(block) => block,
                Err(e) => {
                    self.restart();
                    return Err(e);
                }
            };
            let Some(block) = block else { break };
            if !block.key {
                continue;
            }
            let found = (block.element_offset, block.cluster, block.pts);
            first.get_or_insert(found);
            if block.pts > pts {
                break;
            }
            best = Some(found);
        }
        self.restart();
        let Some((offset, cluster, found_pts)) = best.or(first) else {
            self.observed.reposition(true);
            return Ok(None);
        };
        self.pos = offset;
        self.cluster = Some(cluster);
        self.observed.reposition(false);
        Ok(Some(found_pts))
    }

    fn duration(&self) -> Option<i64> {
        self.infos[self.selected]
            .duration
            .or_else(|| self.observed.duration())
    }
}
