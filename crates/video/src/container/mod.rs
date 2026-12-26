// HyperTK, no upstream counterpart: demuxers for MP4 and Matroska/WebM,
// written from ISO/IEC 14496-12 (ISO base media file format), ISO/IEC
// 14496-15 (the AVC and HEVC sample entries), the AV1 Codec ISO Media File
// Format Binding, RFC 8794 (EBML) and RFC 9559 (Matroska) with the WebM
// and Matroska codec mappings. Owner: video-container.
//! Demuxers: a file's tracks and the selected video track's packets in
//! decode order.
//!
//! **Detection** ([`Demuxer::open`]): the first bytes decide. EBML magic
//! `1A 45 DF A3` → Matroska, `DocType` `webm` → [`ContainerFormat::WebM`],
//! `matroska` → [`ContainerFormat::Matroska`], anything else
//! [`ContainerError::Unsupported`]. A box type at bytes 4..8 among `ftyp`,
//! `styp`, `moov`, `moof`, `mdat`, `free`, `skip`, `wide`, `sidx`, `pdin`
//! → MP4. Otherwise [`ContainerError::NotRecognized`].
//!
//! **MP4.** Boxes: `ftyp`, `moov` (`mvhd`, `trak` with `tkhd`, `edts`/`elst`,
//! `mdia` with `mdhd`, `hdlr`, `minf`/`stbl`: `stsd` with the visual sample
//! entries `avc1`/`avc3` (`avcC`), `hvc1`/`hev1` (`hvcC`), `av01` (`av1C`)
//! and their `colr` (`nclx`; `rICC`/`prof` ignored), `mdcv`, `clli`,
//! `pasp` ([`TrackInfo::sample_aspect`]); `stts`, `ctts` (versions 0 and 1), `stss`, `stsc`, `stsz`/`stz2`,
//! `stco`/`co64`), `mvex`/`trex`; fragments: `moof` (`mfhd`, `traf` with
//! `tfhd` (base data offset, default-base-is-moof, defaults), `tfdt`, `trun`
//! (data offset, first sample flags, per-sample duration, size, flags,
//! composition offset)); `mfra`/`tfra` are not read (a scan of the `moof`s
//! gives the same keyframes exactly); `uuid`, `udta`, `meta` and unknown
//! boxes skipped; 64-bit `largesize` and size 0 ("to the end of
//! the file") handled. Encrypted sample entries (`encv`, a `sinf` box) are
//! listed with `codec: None` and fail [`Demuxer::select`] with
//! [`ContainerError::Unsupported`]. Timestamps: decode time from `stts`
//! (fragments: `tfdt`, else the previous fragment's end), `pts = dts +
//! composition offset − media_time` of the first edit whose `media_time`
//! is not −1 (an empty first edit only delays the start and is ignored);
//! `dts` is shifted the same way — exactly as ffprobe lists them. Keyframes:
//! `stss` (no `stss`: every sample), fragments: the sample flags'
//! `sample_is_non_sync_sample` bit (first-sample flags, then the `trun`
//! flags, then `tfhd`/`trex` defaults). `pos` is the sample's file offset.
//! Sample order: sample (decode) order of the selected track, which is file
//! order across its chunks whenever the chunk offsets increase. Only the
//! first sample entry of a track is read (samples that use another entry
//! are returned all the same). Fragments are read one `moof` at a time as
//! packets are requested; [`TrackInfo::frame_count`] of the selected track
//! counts the samples the tables and the fragments read so far announce
//! (`None` while a fragmented file's tables are empty and no fragment was
//! read). Any track can be selected, not only video; the packets of an
//! audio track are as the tables list them.
//!
//! **Matroska/WebM.** EBML header (`EBMLMaxIDLength` ≤ 4,
//! `EBMLMaxSizeLength` ≤ 8, `DocType`), `Segment` with `SeekHead`, `Info`
//! (`TimestampScale`, default 1 000 000; `Duration`), `Tracks`/`TrackEntry`
//! (`TrackNumber`, `TrackType`, `CodecID`, `CodecPrivate`, `DefaultDuration`,
//! `ContentEncodings`: header stripping (`ContentCompAlgo` 3) is undone on
//! every frame, other compression and any encryption make the track
//! unsupported: it is listed with `codec: None`, as an encrypted MP4 track
//! is, and [`Demuxer::select`] fails; `Video`: `PixelWidth`, `PixelHeight`, `Colour` with
//! `MatrixCoefficients`, `Range` (1 limited, 2 full), `TransferCharacteristics`,
//! `Primaries`, `ChromaSitingHorz`/`Vert`, `MaxCLL`, `MaxFALL` and
//! `MasteringMetadata`; `DisplayWidth`, `DisplayHeight`, `DisplayUnit` and
//! the `PixelCrop` elements give [`TrackInfo::sample_aspect`]), `Cluster`
//! (`Timestamp`, `SimpleBlock`, `BlockGroup` with `Block`, `BlockDuration`,
//! `ReferenceBlock`), `Cues` (`CuePoint`,
//! `CueTime`, `CueTrackPositions`, `CueClusterPosition`) for seeking. Lacing
//! (Xiph, fixed-size, EBML) splits a block into one packet per frame, the
//! frames after the first timed by the track's `DefaultDuration` (all of a
//! block's frames share its `pts` when the track has none). Elements
//! of unknown size (live streams: `Segment`, `Cluster`) end at the first
//! element that cannot be their child. Void, CRC-32, Tags, Chapters,
//! Attachments and unknown elements are skipped. Packets: `pts` = cluster
//! timestamp + block offset (ticks of `TimestampScale`), `dts` `None`,
//! `duration` from `BlockDuration`, else `DefaultDuration` (converted to
//! ticks), else `None`; `pos` is the frame data's file offset; only the
//! selected track's blocks are returned. (ffprobe's `pos` for Matroska is
//! the start of the block's payload, the track number's first byte: the
//! frame's own offset is the header's length further: four bytes for a
//! block of a track below 128 without lacing.)
//!
//! **Robustness.** Malformed input never panics and never allocates more
//! than the file can back: every size is checked against its parent and
//! the file length before anything is read or allocated, tables are read
//! with their entry counts checked against their box sizes (a count that
//! has no entries to back it is bounded by the file's length), and the
//! [`limits`] bound nesting, table sizes and packets. Only the known
//! containers are entered (the deepest chain of either format is nine levels
//! deep, below [`limits::MAX_DEPTH`]), so unknown or recursive nesting is
//! skipped by its size, never descended into. A broken structure
//! is [`ContainerError::Malformed`] with its offset; a broken sample after
//! valid ones ends the stream (`next_packet` returns the error once, then
//! `Ok(None)`).
//!
//! **Seeking.** [`Demuxer::rewind`] goes back to the first packet in
//! decode order (the player's loop); [`Demuxer::seek_keyframe`] to the last
//! keyframe (in decode order) whose `pts` ≤ the target (MP4: the sample
//! tables or, fragmented, a scan of all the `moof`s; Matroska: the last
//! `Cues` entry of the track before the target, then a scan of the blocks
//! from its cluster, or from the first cluster without `Cues` or when the
//! entry does not point at a cluster). `Send`, blocking I/O: it runs on the
//! player's decoding thread.
//!
//! **Duration.** [`Demuxer::duration`] is the track's header duration, else
//! (once a pass from the first packet to the end was read) the presentation
//! duration the packets span: the highest `pts` + duration minus the lowest
//! `pts`, which with reordered frames is not the last packet's. A seek does
//! not start such a pass, [`Demuxer::rewind`] does.

mod io;
mod mkv;
mod mp4;

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use crate::error::ContainerError;
use crate::types::{ContainerFormat, Packet, TrackInfo};

/// The bounds the demuxers enforce ([`ContainerError::Limit`] beyond them).
pub mod limits {
    /// Deepest box nesting (MP4) and element nesting (EBML).
    pub const MAX_DEPTH: u32 = 16;
    /// Largest metadata structure read into memory (`moov`, a `moof`, the
    /// Matroska `Tracks`, `Cues` or `SeekHead`).
    pub const MAX_METADATA_SIZE: u64 = 128 << 20;
    /// Largest codec configuration record (`avcC`, `hvcC`, `av1C`,
    /// `CodecPrivate`).
    pub const MAX_CODEC_CONFIG_SIZE: u64 = 1 << 20;
    /// Largest packet.
    pub const MAX_PACKET_SIZE: u64 = 64 << 20;
    /// Most samples per track (sample tables and fragments together).
    pub const MAX_SAMPLES: u64 = 1 << 24;
    /// Most tracks per file.
    pub const MAX_TRACKS: usize = 64;
}

/// A byte source the demuxers read: a file or, in tests, a cursor.
pub trait ReadSeek: Read + Seek + Send {}

impl<T: Read + Seek + Send> ReadSeek for T {}

/// The container a file's first bytes announce: [`ContainerFormat::Mp4`]
/// or, for EBML, [`ContainerFormat::Matroska`] (WebM is known only after
/// the `DocType`); `None` for anything else. Needs at most 12 bytes.
pub fn sniff(header: &[u8]) -> Option<ContainerFormat> {
    if header.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some(ContainerFormat::Matroska);
    }
    let kind = header.get(4..8)?;
    const BOXES: [&[u8; 4]; 10] = [
        b"ftyp", b"styp", b"moov", b"moof", b"mdat", b"free", b"skip", b"wide", b"sidx", b"pdin",
    ];
    BOXES
        .iter()
        .any(|b| kind == b.as_slice())
        .then_some(ContainerFormat::Mp4)
}

/// What both container readers implement.
trait Format: Send {
    fn tracks(&self) -> &[TrackInfo];
    /// The index of the selected track in [`Format::tracks`].
    fn selected_index(&self) -> usize;
    fn select(&mut self, track: u64) -> Result<(), ContainerError>;
    fn next_packet(&mut self) -> Result<Option<Packet>, ContainerError>;
    fn rewind(&mut self) -> Result<(), ContainerError>;
    fn seek_keyframe(&mut self, pts: i64) -> Result<Option<i64>, ContainerError>;
    fn duration(&self) -> Option<i64>;
}

/// The index of the first video track with a codec the crate decodes, else
/// of the first video track.
fn video_track_index(tracks: &[TrackInfo]) -> Option<usize> {
    tracks
        .iter()
        .position(|t| t.video && t.codec.is_some())
        .or_else(|| tracks.iter().position(|t| t.video))
}

/// An open file with one selected track. `Send`.
pub struct Demuxer {
    format: ContainerFormat,
    inner: Box<dyn Format>,
}

impl Demuxer {
    /// Opens `path` and reads its headers (MP4: up to the first `moov`, and
    /// the first `moof` when the `moov` has no samples; Matroska: the EBML
    /// header, `Info`, `Tracks` and, through the `SeekHead`, `Cues`). Selects
    /// [`Demuxer::video_track`]; [`ContainerError::NoVideoTrack`] when there
    /// is none.
    pub fn open(path: &Path) -> Result<Demuxer, ContainerError> {
        let file = File::open(path)?;
        Demuxer::from_reader(Box::new(file))
    }

    /// As [`Demuxer::open`], from any byte source.
    pub fn from_reader(reader: Box<dyn ReadSeek>) -> Result<Demuxer, ContainerError> {
        let mut source = io::Source::new(reader)?;
        let head = source.read_up_to(0, 12)?;
        let (format, mut inner): (ContainerFormat, Box<dyn Format>) = match sniff(&head) {
            None => return Err(ContainerError::NotRecognized),
            Some(ContainerFormat::Mp4) => (ContainerFormat::Mp4, Box::new(mp4::Mp4::open(source)?)),
            Some(_) => {
                let mkv = mkv::Mkv::open(source)?;
                (mkv.format(), Box::new(mkv))
            }
        };
        let index = video_track_index(inner.tracks()).ok_or(ContainerError::NoVideoTrack)?;
        let id = inner.tracks()[index].id;
        inner.select(id)?;
        Ok(Demuxer { format, inner })
    }

    /// The container.
    pub fn format(&self) -> ContainerFormat {
        self.format
    }

    /// Every track, in file order (video and others; at most
    /// [`limits::MAX_TRACKS`]).
    pub fn tracks(&self) -> &[TrackInfo] {
        self.inner.tracks()
    }

    /// The first video track with a codec the crate decodes, else the first
    /// video track.
    pub fn video_track(&self) -> Option<&TrackInfo> {
        let tracks = self.inner.tracks();
        video_track_index(tracks).map(|i| &tracks[i])
    }

    /// The selected track's id.
    pub fn selected(&self) -> u64 {
        self.selected_track().id
    }

    /// The selected track.
    pub fn selected_track(&self) -> &TrackInfo {
        &self.inner.tracks()[self.inner.selected_index()]
    }

    /// Selects a track and rewinds to its first packet.
    /// [`ContainerError::Unsupported`] for an encrypted or compressed track
    /// (the selection stays as it was), [`ContainerError::Malformed`] for an
    /// id the file does not have.
    pub fn select(&mut self, track: u64) -> Result<(), ContainerError> {
        self.inner.select(track)
    }

    /// The selected track's next packet in decode order; `Ok(None)` at the
    /// end (and on every call after it).
    pub fn next_packet(&mut self) -> Result<Option<Packet>, ContainerError> {
        self.inner.next_packet()
    }

    /// Back to the selected track's first packet.
    pub fn rewind(&mut self) -> Result<(), ContainerError> {
        self.inner.rewind()
    }

    /// Moves to the last keyframe with `pts` ≤ `pts` (the first keyframe
    /// when there is none before it) and returns its `pts`; `Ok(None)` when
    /// the track has no keyframe (the reading position is then the first
    /// packet).
    pub fn seek_keyframe(&mut self, pts: i64) -> Result<Option<i64>, ContainerError> {
        self.inner.seek_keyframe(pts)
    }

    /// The selected track's presentation duration in ticks as far as known:
    /// [`TrackInfo::duration`] when the headers give it; otherwise, once a
    /// pass from the first packet to the end was read, the span of the
    /// packets: the highest `pts` + duration − the lowest `pts`.
    pub fn duration(&self) -> Option<i64> {
        self.inner.duration()
    }
}
