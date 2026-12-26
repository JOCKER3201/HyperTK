// HyperTK, no upstream counterpart: writers of small MP4 and Matroska files
// byte by byte, for the cases ffmpeg does not produce. Owner:
// video-container.
//! Synthetic files. They are written from ISO/IEC 14496-12 and RFC 8794 /
//! RFC 9559, independently of the demuxers, so that the expected values of
//! a test are the numbers the test put into the file.

#![allow(dead_code)]

/// An ISO box with a 32-bit size.
pub fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(&(payload.len() as u32 + 8).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

/// An ISO box with a 64-bit `largesize`.
pub fn boxed_large(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(&(payload.len() as u64 + 16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// An ISO box with `size` 0: it reaches to the end of the file.
pub fn boxed_to_end(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

/// A full box: version, 24-bit flags, payload.
pub fn full(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![version];
    body.extend_from_slice(&flags.to_be_bytes()[1..]);
    body.extend_from_slice(payload);
    boxed(kind, &body)
}

pub fn be16(v: u16) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

pub fn be32(v: u32) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

pub fn be64(v: u64) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

/// Concatenates byte strings.
pub fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// A visual sample entry of type `kind` with `children` boxes.
pub fn visual_entry(kind: &[u8; 4], width: u16, height: u16, children: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![0; 6];
    body.extend(be16(1)); // data_reference_index
    body.extend([0; 16]);
    body.extend(be16(width));
    body.extend(be16(height));
    body.extend(be32(0x0048_0000));
    body.extend(be32(0x0048_0000));
    body.extend(be32(0));
    body.extend(be16(1));
    body.extend([0; 32]);
    body.extend(be16(0x18));
    body.extend((-1i16).to_be_bytes());
    for child in children {
        body.extend_from_slice(child);
    }
    boxed(kind, &body)
}

/// A `colr` box of type `nclx`.
pub fn colr(primaries: u16, transfer: u16, matrix: u16, full_range: bool) -> Vec<u8> {
    let mut body = b"nclx".to_vec();
    body.extend(be16(primaries));
    body.extend(be16(transfer));
    body.extend(be16(matrix));
    body.push(if full_range { 0x80 } else { 0 });
    boxed(b"colr", &body)
}

/// How a track's `stsz` or `stz2` is written.
#[derive(Clone, Debug)]
pub enum Sizes {
    /// `stsz` with one entry per sample.
    Table,
    /// `stsz` with a uniform sample size (every sample must have it).
    Uniform,
    /// `stz2` with this field size (4, 8 or 16).
    Compact(u8),
}

/// A track of a synthetic MP4.
#[derive(Clone, Debug)]
pub struct Mp4Track {
    pub id: u32,
    pub timescale: u32,
    pub handler: [u8; 4],
    /// The whole sample entry box.
    pub entry: Vec<u8>,
    pub samples: Vec<Vec<u8>>,
    /// The number of samples of each chunk, in order.
    pub chunks: Vec<u32>,
    pub durations: Vec<u32>,
    /// Composition offsets (`ctts`) with their version.
    pub composition: Option<(u8, Vec<i32>)>,
    /// 1-based sync sample numbers (`stss`); none: every sample is a sync
    /// sample.
    pub sync: Option<Vec<u32>>,
    /// `elst` entries `(segment_duration, media_time)`; version 0 unless a
    /// value needs 64 bits.
    pub edits: Vec<(u64, i64)>,
    pub sizes: Sizes,
    /// `co64` instead of `stco`.
    pub wide_offsets: bool,
}

impl Mp4Track {
    /// A video track whose samples are `samples`, one chunk, durations
    /// `duration` each.
    pub fn video(
        id: u32,
        timescale: u32,
        entry: Vec<u8>,
        samples: Vec<Vec<u8>>,
        duration: u32,
    ) -> Mp4Track {
        let n = samples.len();
        Mp4Track {
            id,
            timescale,
            handler: *b"vide",
            entry,
            chunks: vec![n as u32],
            durations: vec![duration; n],
            samples,
            composition: None,
            sync: None,
            edits: Vec::new(),
            sizes: Sizes::Table,
            wide_offsets: false,
        }
    }

    fn stbl(&self, offsets: &[u64]) -> Vec<u8> {
        let mut parts = vec![full(b"stsd", 0, 0, &cat(&[&be32(1), &self.entry]))];
        // stts: runs of equal durations.
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for &d in &self.durations {
            match runs.last_mut() {
                Some((n, delta)) if *delta == d => *n += 1,
                _ => runs.push((1, d)),
            }
        }
        let mut stts = be32(runs.len() as u32);
        for (n, d) in &runs {
            stts.extend(be32(*n));
            stts.extend(be32(*d));
        }
        parts.push(full(b"stts", 0, 0, &stts));
        if let Some((version, offsets)) = &self.composition {
            let mut runs: Vec<(u32, i32)> = Vec::new();
            for &c in offsets {
                match runs.last_mut() {
                    Some((n, o)) if *o == c => *n += 1,
                    _ => runs.push((1, c)),
                }
            }
            let mut ctts = be32(runs.len() as u32);
            for (n, o) in &runs {
                ctts.extend(be32(*n));
                ctts.extend(o.to_be_bytes());
            }
            parts.push(full(b"ctts", *version, 0, &ctts));
        }
        if let Some(sync) = &self.sync {
            let mut stss = be32(sync.len() as u32);
            for &s in sync {
                stss.extend(be32(s));
            }
            parts.push(full(b"stss", 0, 0, &stss));
        }
        // stsc: a run starts where the samples per chunk change.
        let mut stsc_entries: Vec<(u32, u32)> = Vec::new();
        for (index, &n) in self.chunks.iter().enumerate() {
            if stsc_entries.last().is_none_or(|&(_, last)| last != n) {
                stsc_entries.push((index as u32 + 1, n));
            }
        }
        let mut stsc = be32(stsc_entries.len() as u32);
        for (first, n) in &stsc_entries {
            stsc.extend(be32(*first));
            stsc.extend(be32(*n));
            stsc.extend(be32(1));
        }
        parts.push(full(b"stsc", 0, 0, &stsc));
        let count = self.samples.len() as u32;
        match &self.sizes {
            Sizes::Table => {
                let mut body = cat(&[&be32(0), &be32(count)]);
                for s in &self.samples {
                    body.extend(be32(s.len() as u32));
                }
                parts.push(full(b"stsz", 0, 0, &body));
            }
            Sizes::Uniform => {
                let size = self.samples.first().map_or(0, Vec::len) as u32;
                assert!(self.samples.iter().all(|s| s.len() as u32 == size));
                parts.push(full(b"stsz", 0, 0, &cat(&[&be32(size), &be32(count)])));
            }
            Sizes::Compact(field) => {
                let mut body = vec![0, 0, 0, *field];
                body.extend(be32(count));
                match field {
                    4 => {
                        for pair in self.samples.chunks(2) {
                            let hi = pair[0].len() as u8;
                            let lo = pair.get(1).map_or(0, |s| s.len() as u8);
                            assert!(hi < 16 && lo < 16);
                            body.push(hi << 4 | lo);
                        }
                    }
                    8 => body.extend(self.samples.iter().map(|s| s.len() as u8)),
                    _ => {
                        for s in &self.samples {
                            body.extend(be16(s.len() as u16));
                        }
                    }
                }
                parts.push(full(b"stz2", 0, 0, &body));
            }
        }
        if self.wide_offsets {
            let mut body = be32(offsets.len() as u32);
            for &o in offsets {
                body.extend(be64(o));
            }
            parts.push(full(b"co64", 0, 0, &body));
        } else {
            let mut body = be32(offsets.len() as u32);
            for &o in offsets {
                body.extend(be32(o as u32));
            }
            parts.push(full(b"stco", 0, 0, &body));
        }
        boxed(b"stbl", &parts.concat())
    }

    fn trak(&self, offsets: &[u64]) -> Vec<u8> {
        let mut tkhd = vec![0; 8];
        tkhd.extend(be32(self.id));
        tkhd.extend([0; 68]);
        let mut parts = vec![full(b"tkhd", 0, 3, &tkhd)];
        if !self.edits.is_empty() {
            let wide = self
                .edits
                .iter()
                .any(|&(d, t)| d > u64::from(u32::MAX) || t > i64::from(i32::MAX));
            let mut elst = be32(self.edits.len() as u32);
            for &(duration, media_time) in &self.edits {
                if wide {
                    elst.extend(be64(duration));
                    elst.extend(media_time.to_be_bytes());
                } else {
                    elst.extend(be32(duration as u32));
                    elst.extend((media_time as i32).to_be_bytes());
                }
                elst.extend(be16(1));
                elst.extend(be16(0));
            }
            parts.push(boxed(b"edts", &full(b"elst", u8::from(wide), 0, &elst)));
        }
        let mut mdhd = vec![0; 8];
        mdhd.extend(be32(self.timescale));
        mdhd.extend(be32(self.durations.iter().sum()));
        mdhd.extend([0x55, 0xc4, 0, 0]);
        let mut hdlr = vec![0; 4];
        hdlr.extend(self.handler);
        hdlr.extend([0; 12]);
        hdlr.push(0);
        let minf = boxed(b"minf", &self.stbl(offsets));
        parts.push(boxed(
            b"mdia",
            &cat(&[
                &full(b"mdhd", 0, 0, &mdhd),
                &full(b"hdlr", 0, 0, &hdlr),
                &minf,
            ]),
        ));
        boxed(b"trak", &parts.concat())
    }
}

/// `ftyp`.
pub fn ftyp() -> Vec<u8> {
    boxed(b"ftyp", &cat(&[b"isom", &be32(0), b"isomiso2mp41"]))
}

/// A progressive MP4: `ftyp`, `moov`, `mdat`. Returns the file and, per
/// track, the `(offset, size)` of each sample.
pub fn mp4(tracks: &[Mp4Track]) -> (Vec<u8>, Vec<Vec<(u64, usize)>>) {
    // Chunk offsets are written with a fixed width, so the movie box has
    // the same size with placeholder offsets.
    let placeholder: Vec<Vec<u64>> = tracks.iter().map(|t| vec![0; t.chunks.len()]).collect();
    let moov_of = |offsets: &[Vec<u64>]| {
        let mut body = full(
            b"mvhd",
            0,
            0,
            &cat(&[&[0; 8], &be32(1000), &be32(0), &[0; 80]]),
        );
        for (track, offsets) in tracks.iter().zip(offsets) {
            body.extend(track.trak(offsets));
        }
        boxed(b"moov", &body)
    };
    let ftyp = ftyp();
    let moov_len = moov_of(&placeholder).len();
    let data_start = (ftyp.len() + moov_len + 8) as u64;
    let mut mdat = Vec::new();
    let mut chunk_offsets = Vec::new();
    let mut sample_places = Vec::new();
    for track in tracks {
        let mut offsets = Vec::new();
        let mut places = Vec::new();
        let mut index = 0;
        for &n in &track.chunks {
            offsets.push(data_start + mdat.len() as u64);
            for _ in 0..n {
                let sample = &track.samples[index];
                places.push((data_start + mdat.len() as u64, sample.len()));
                mdat.extend_from_slice(sample);
                index += 1;
            }
        }
        assert_eq!(index, track.samples.len(), "chunks cover the samples");
        chunk_offsets.push(offsets);
        sample_places.push(places);
    }
    let moov = moov_of(&chunk_offsets);
    assert_eq!(moov.len(), moov_len);
    (cat(&[&ftyp, &moov, &boxed(b"mdat", &mdat)]), sample_places)
}

/// `moov` of a fragmented file: `mvex` with a `trex` per track and
/// empty sample tables.
pub fn fragmented_moov(tracks: &[Mp4Track], trex: &[(u32, u32, u32, u32)]) -> Vec<u8> {
    let mut body = full(
        b"mvhd",
        0,
        0,
        &cat(&[&[0; 8], &be32(1000), &be32(0), &[0; 80]]),
    );
    for track in tracks {
        let mut empty = track.clone();
        empty.samples.clear();
        empty.chunks.clear();
        empty.durations.clear();
        empty.composition = None;
        empty.sync = None;
        body.extend(empty.trak(&[]));
    }
    let mut mvex = Vec::new();
    for &(track_id, duration, size, flags) in trex {
        mvex.extend(full(
            b"trex",
            0,
            0,
            &cat(&[
                &be32(track_id),
                &be32(1),
                &be32(duration),
                &be32(size),
                &be32(flags),
            ]),
        ));
    }
    body.extend(boxed(b"mvex", &mvex));
    boxed(b"moov", &body)
}

/// `tfhd`: the track and the optional fields in the order of their flags.
pub fn tfhd(track_id: u32, flags: u32, fields: &[u8]) -> Vec<u8> {
    full(b"tfhd", 0, flags, &cat(&[&be32(track_id), fields]))
}

/// `tfdt` version 1.
pub fn tfdt(time: u64) -> Vec<u8> {
    full(b"tfdt", 1, 0, &be64(time))
}

/// `trun` with the given flags; `fields` is everything after the sample
/// count (data offset, first sample flags, then the sample entries).
pub fn trun(version: u8, flags: u32, count: u32, fields: &[u8]) -> Vec<u8> {
    full(b"trun", version, flags, &cat(&[&be32(count), fields]))
}

/// A movie fragment with the given `traf` payloads.
pub fn moof(trafs: &[Vec<u8>]) -> Vec<u8> {
    let mut body = full(b"mfhd", 0, 0, &be32(1));
    for traf in trafs {
        body.extend(boxed(b"traf", traf));
    }
    boxed(b"moof", &body)
}

/// An EBML variable-length size (the shortest encoding).
pub fn vint(value: u64) -> Vec<u8> {
    for len in 1..=8u32 {
        // The all-ones value of each length means "unknown".
        if value < (1u64 << (7 * len)) - 1 {
            let marked = value | (1u64 << (7 * len));
            return marked.to_be_bytes()[(8 - len as usize)..].to_vec();
        }
    }
    panic!("size too large")
}

/// An element: ID bytes (as written in the specification), size, payload.
pub fn element(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = id_bytes(id);
    out.extend(vint(payload.len() as u64));
    out.extend_from_slice(payload);
    out
}

/// An element of unknown size (eight-byte form).
pub fn element_unknown(id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = id_bytes(id);
    out.extend([0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    out.extend_from_slice(payload);
    out
}

fn id_bytes(id: u32) -> Vec<u8> {
    let bytes = id.to_be_bytes();
    let skip = bytes.iter().position(|&b| b != 0).unwrap_or(3);
    bytes[skip..].to_vec()
}

/// An unsigned integer element (shortest form, at least one byte).
pub fn uint(id: u32, value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    element(id, &bytes[skip..])
}

/// A float element (8 bytes).
pub fn float(id: u32, value: f64) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

/// A float element (4 bytes).
pub fn float32(id: u32, value: f32) -> Vec<u8> {
    element(id, &value.to_be_bytes())
}

/// A string element.
pub fn string(id: u32, value: &str) -> Vec<u8> {
    element(id, value.as_bytes())
}

pub const EBML: u32 = 0x1A45_DFA3;
pub const SEGMENT: u32 = 0x1853_8067;
pub const SEEK_HEAD: u32 = 0x114D_9B74;
pub const INFO: u32 = 0x1549_A966;
pub const TRACKS: u32 = 0x1654_AE6B;
pub const TRACK_ENTRY: u32 = 0xAE;
pub const CLUSTER: u32 = 0x1F43_B675;
pub const CUES: u32 = 0x1C53_BB6B;
pub const VOID: u32 = 0xEC;

/// The EBML header of `doc_type`.
pub fn ebml_header(doc_type: &str) -> Vec<u8> {
    element(
        EBML,
        &cat(&[
            &uint(0x4286, 1),
            &uint(0x42F7, 1),
            &uint(0x42F2, 4),
            &uint(0x42F3, 8),
            &string(0x4282, doc_type),
            &uint(0x4287, 4),
            &uint(0x4285, 2),
        ]),
    )
}

/// A video `TrackEntry`; `extra` elements go into the entry itself.
pub fn video_track(
    number: u64,
    codec_id: &str,
    config: &[u8],
    width: u64,
    height: u64,
    extra: &[Vec<u8>],
) -> Vec<u8> {
    let mut body = cat(&[
        &uint(0xD7, number),
        &uint(0x73C5, number),
        &uint(0x83, 1),
        &string(0x86, codec_id),
    ]);
    if !config.is_empty() {
        body.extend(element(0x63A2, config));
    }
    body.extend(element(
        0xE0,
        &cat(&[&uint(0xB0, width), &uint(0xBA, height)]),
    ));
    for e in extra {
        body.extend_from_slice(e);
    }
    element(TRACK_ENTRY, &body)
}

/// An audio `TrackEntry`.
pub fn audio_track(number: u64) -> Vec<u8> {
    element(
        TRACK_ENTRY,
        &cat(&[&uint(0xD7, number), &uint(0x83, 2), &string(0x86, "A_OPUS")]),
    )
}

/// A block's header: track number (as a vint), timecode, flags.
pub fn block_header(track: u64, timecode: i16, flags: u8) -> Vec<u8> {
    let mut out = vint(track);
    out.extend(timecode.to_be_bytes());
    out.push(flags);
    out
}

/// A `SimpleBlock` with one frame.
pub fn simple_block(track: u64, timecode: i16, key: bool, frame: &[u8]) -> Vec<u8> {
    element(
        0xA3,
        &cat(&[
            &block_header(track, timecode, if key { 0x80 } else { 0 }),
            frame,
        ]),
    )
}

/// A `BlockGroup` with a `Block`, an optional `BlockDuration` and optional
/// `ReferenceBlock`s.
pub fn block_group(
    track: u64,
    timecode: i16,
    frame: &[u8],
    duration: Option<u64>,
    references: &[i64],
) -> Vec<u8> {
    let mut body = element(0xA1, &cat(&[&block_header(track, timecode, 0), frame]));
    if let Some(d) = duration {
        body.extend(uint(0x9B, d));
    }
    for &r in references {
        body.extend(element(0xFB, &r.to_be_bytes()[7..]));
    }
    element(0xA0, &body)
}

/// A cluster with the timestamp and the given children.
pub fn cluster(timestamp: u64, children: &[Vec<u8>]) -> Vec<u8> {
    let mut body = uint(0xE7, timestamp);
    for c in children {
        body.extend_from_slice(c);
    }
    element(CLUSTER, &body)
}

/// A cluster of unknown size.
pub fn cluster_unknown(timestamp: u64, children: &[Vec<u8>]) -> Vec<u8> {
    let mut body = uint(0xE7, timestamp);
    for c in children {
        body.extend_from_slice(c);
    }
    element_unknown(CLUSTER, &body)
}

/// `Info` with the time stamp scale and an optional duration.
pub fn info(scale: u64, duration: Option<f64>) -> Vec<u8> {
    let mut body = uint(0x2A_D7B1, scale);
    if let Some(d) = duration {
        body.extend(float(0x4489, d));
    }
    element(INFO, &body)
}

/// A whole file: EBML header, then a segment holding `parts`.
pub fn matroska(doc_type: &str, parts: &[Vec<u8>]) -> Vec<u8> {
    cat(&[&ebml_header(doc_type), &element(SEGMENT, &parts.concat())])
}

/// A whole file whose segment has unknown size.
pub fn matroska_live(doc_type: &str, parts: &[Vec<u8>]) -> Vec<u8> {
    cat(&[
        &ebml_header(doc_type),
        &element_unknown(SEGMENT, &parts.concat()),
    ])
}

/// A `CuePoint` for one track; the time and the position are written
/// with a fixed width, so that the size of the `Cues` does not depend on
/// the offsets they hold.
pub fn cue_point(time: u64, track: u64, cluster_position: u64) -> Vec<u8> {
    element(
        0xBB,
        &cat(&[
            &element(0xB3, &(time as u32).to_be_bytes()),
            &element(
                0xB7,
                &cat(&[
                    &uint(0xF7, track),
                    &element(0xF1, &(cluster_position as u32).to_be_bytes()),
                ]),
            ),
        ]),
    )
}

/// A `SeekHead` entry with a fixed-width position.
pub fn seek(target_id: u32, position: u64) -> Vec<u8> {
    element(
        0x4DBB,
        &cat(&[
            &element(0x53AB, &id_bytes(target_id)),
            &element(0x53AC, &(position as u32).to_be_bytes()),
        ]),
    )
}
