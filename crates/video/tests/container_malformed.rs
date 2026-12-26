// HyperTK, no upstream counterpart: the demuxers on broken input. Owner:
// video-container.
//! Malformed input never panics and never allocates more than the file can
//! back. Valid files (made by ffmpeg when it is there, written byte by byte
//! otherwise) are cut at every length and damaged at every byte; hand-made
//! structures exercise sizes past their parent, 64-bit sizes, nesting and
//! tables with more entries than their box.

mod container_support;
mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use container_support::synth::*;
use hypertk_video::container::{Demuxer, limits};
use hypertk_video::{ContainerError, Packet};
use support::{Container, Encoder, Spec};

// The largest single allocation of the current thread, for the "no
// allocation beyond what the file can back" check.
thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

struct Tracking;

fn record(size: usize) {
    LARGEST.with(|largest| {
        if size > largest.get() {
            largest.set(size);
        }
    });
}

// SAFETY: every method forwards to the system allocator with the same
// arguments; the only addition is a write to a thread-local counter, which
// does not allocate.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: as in `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` and `layout` come from the caller's allocation.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracking = Tracking;

/// What a run of the demuxer on some bytes came to.
#[derive(Debug)]
enum Outcome {
    /// Opening failed.
    Rejected(ContainerError),
    /// The packets read from the first one, and whether an error ended them.
    Opened {
        packets: Vec<Packet>,
        error: Option<ContainerError>,
    },
}

fn drain(demuxer: &mut Demuxer, len: usize) -> (Vec<Packet>, Option<ContainerError>) {
    let mut packets = Vec::new();
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                assert!(packet.data.len() <= len, "a packet larger than the file");
                packets.push(packet);
                assert!(packets.len() < 300_000, "the stream does not end");
            }
            Ok(None) => return (packets, None),
            Err(e) => {
                // An error is reported once; then the stream is over.
                assert!(demuxer.next_packet().unwrap().is_none());
                assert!(demuxer.next_packet().unwrap().is_none());
                return (packets, Some(e));
            }
        }
    }
}

/// Opens `bytes` and uses every operation; the packets of the default track
/// are returned.
fn run(bytes: &[u8]) -> Outcome {
    let len = bytes.len();
    let mut demuxer = match Demuxer::from_reader(Box::new(Cursor::new(bytes.to_vec()))) {
        Ok(d) => d,
        Err(e) => return Outcome::Rejected(e),
    };
    let (packets, error) = drain(&mut demuxer, len);
    let _ = demuxer.duration();
    let _ = demuxer.selected_track();
    let _ = demuxer.video_track();
    let ids: Vec<u64> = demuxer.tracks().iter().map(|t| t.id).collect();
    demuxer.rewind().unwrap();
    let (again, _) = drain(&mut demuxer, len);
    if error.is_none() {
        // A pass after the rewind is the same pass.
        assert_eq!(again, packets);
    }
    for target in [i64::MIN, -1, 0, 1, 100, 1_000_000, i64::MAX] {
        match demuxer.seek_keyframe(target) {
            Ok(_) | Err(_) => {}
        }
        let _ = drain(&mut demuxer, len);
    }
    for id in ids {
        if demuxer.select(id).is_ok() {
            let _ = drain(&mut demuxer, len);
        }
    }
    Outcome::Opened { packets, error }
}

/// `run` with the panic and allocation checks.
fn exercise(bytes: &[u8], label: &str) -> Outcome {
    LARGEST.with(|l| l.set(0));
    let outcome = match catch_unwind(AssertUnwindSafe(|| run(bytes))) {
        Ok(outcome) => outcome,
        Err(_) => panic!("panic on {label}"),
    };
    let largest = LARGEST.with(Cell::get);
    // What a file can back: its bytes, a few tables per byte, the windows.
    let bound = 64 * bytes.len() + (1 << 20);
    assert!(
        largest <= bound,
        "{label}: an allocation of {largest} bytes for a file of {} bytes",
        bytes.len()
    );
    outcome
}

fn expect_rejected(bytes: &[u8], label: &str) -> ContainerError {
    match exercise(bytes, label) {
        Outcome::Rejected(e) => e,
        Outcome::Opened { .. } => panic!("{label}: opened"),
    }
}

// ---------------------------------------------------------------- corpus

fn avc_entry() -> Vec<u8> {
    visual_entry(
        b"avc1",
        64,
        48,
        &[boxed(b"avcC", &[1, 100, 0, 30, 0xff, 0xe0, 0])],
    )
}

fn samples(n: usize) -> Vec<Vec<u8>> {
    (0..n).map(|i| vec![i as u8 + 1; 6 + i]).collect()
}

fn synthetic_mp4() -> Vec<u8> {
    let mut track = Mp4Track::video(1, 1000, avc_entry(), samples(7), 40);
    track.chunks = vec![2, 2, 3];
    track.composition = Some((1, vec![80, 0, 40, 0, 0, 40, 0]));
    track.sync = Some(vec![1, 4]);
    track.edits = vec![(10, -1), (280, 40)];
    let audio = Mp4Track {
        handler: *b"soun",
        entry: boxed(b"mp4a", &[0; 28]),
        ..Mp4Track::video(2, 48_000, Vec::new(), samples(3), 1024)
    };
    mp4(&[audio, track]).0
}

fn synthetic_fragmented() -> Vec<u8> {
    let video = Mp4Track::video(1, 1000, avc_entry(), Vec::new(), 40);
    let mut file = cat(&[&ftyp(), &fragmented_moov(&[video], &[(1, 40, 0, 0)])]);
    for fragment in 0..3u64 {
        let run = |offset: u32| {
            trun(
                1,
                0x1 | 0x200 | 0x800,
                3,
                &cat(&[
                    &be32(offset),
                    &be32(4),
                    &be32(80),
                    &be32(5),
                    &be32(0),
                    &be32(6),
                    &be32(40),
                ]),
            )
        };
        let traf = |offset: u32| {
            cat(&[
                &tfhd(1, 0x2_0000 | 0x8, &be32(40)),
                &tfdt(fragment * 120),
                &run(offset),
            ])
        };
        let head = moof(&[traf(0)]).len() as u32;
        file.extend(moof(&[traf(head + 8)]));
        file.extend(boxed(
            b"mdat",
            &[vec![1; 4], vec![2; 5], vec![3; 6]].concat(),
        ));
    }
    file
}

fn synthetic_matroska() -> Vec<u8> {
    let track = video_track(
        1,
        "V_MPEG4/ISO/AVC",
        &[1, 100, 0, 30, 0xff, 0xe0, 0],
        64,
        48,
        &[uint(0x23_E383, 40_000_000)],
    );
    let mut lace = block_header(1, 80, 0x80 | 2);
    lace.extend([1, 4, 4, 4, 4, 4, 4, 4, 4]);
    let laced = element(0xA3, &lace);
    matroska(
        "matroska",
        &[
            info(1_000_000, Some(240.0)),
            element(TRACKS, &cat(&[&track, &audio_track(2)])),
            cluster(
                0,
                &[
                    simple_block(1, 0, true, &[1; 5]),
                    simple_block(2, 0, true, &[9; 3]),
                    block_group(1, 40, &[2; 6], Some(40), &[-40]),
                ],
            ),
            cluster_unknown(80, &[laced, simple_block(1, 120, true, &[7; 5])]),
            element(CUES, &cat(&[&cue_point(0, 1, 0), &cue_point(120, 1, 90)])),
        ],
    )
}

/// Streams of ffmpeg's, small ones: 64×64, six frames.
fn encoded_corpus() -> Vec<(String, Vec<u8>)> {
    let mut corpus = Vec::new();
    for (name, spec) in [
        ("x264 mp4", Spec::new(Encoder::X264, Container::Mp4)),
        (
            "x264 fragmented",
            Spec::new(Encoder::X264, Container::FragmentedMp4),
        ),
        (
            "x265 matroska",
            Spec::new(Encoder::X265, Container::Matroska),
        ),
        ("aom webm", Spec::new(Encoder::Aom, Container::WebM)),
    ] {
        let spec = spec.size(64, 64).frames(6).gop(3);
        if let Some(path) = container_support::stream(&spec) {
            corpus.push((name.to_owned(), std::fs::read(path).unwrap()));
        }
    }
    corpus
}

/// Every prefix and every single-byte damage of `file`.
fn batter(name: &str, file: &[u8]) {
    let Outcome::Opened {
        packets: reference,
        error: None,
    } = exercise(file, name)
    else {
        panic!("{name}: the valid file does not open and play");
    };
    assert!(!reference.is_empty(), "{name}: packets");

    // Every prefix: the packets it still holds are the file's own.
    for cut in 0..file.len() {
        let label = format!("{name} cut at {cut}");
        if let Outcome::Opened { packets, .. } = exercise(&file[..cut], &label) {
            assert!(packets.len() <= reference.len(), "{label}");
            for (got, want) in packets.iter().zip(&reference) {
                assert_eq!(got, want, "{label}");
            }
        }
    }

    // Every byte replaced by 0x00, 0xFF, its inverse and its successor.
    let mut damaged = file.to_vec();
    for at in 0..file.len() {
        let original = file[at];
        for value in [0x00, 0xFF, !original, original.wrapping_add(1)] {
            if value == original {
                continue;
            }
            damaged[at] = value;
            exercise(&damaged, &format!("{name} byte {at} set to {value:#x}"));
        }
        damaged[at] = original;
    }
}

#[test]
fn synthetic_mp4_cut_and_damaged() {
    batter("synthetic mp4", &synthetic_mp4());
}

#[test]
fn synthetic_fragmented_cut_and_damaged() {
    batter("synthetic fragmented", &synthetic_fragmented());
}

#[test]
fn synthetic_matroska_cut_and_damaged() {
    batter("synthetic matroska", &synthetic_matroska());
}

#[test]
fn encoded_files_cut_and_damaged() {
    for (name, file) in encoded_corpus() {
        batter(&name, &file);
    }
}

// ---------------------------------------------------------- hand-made

fn is_broken(e: &ContainerError) -> bool {
    matches!(
        e,
        ContainerError::Malformed { .. }
            | ContainerError::Limit(_)
            | ContainerError::NoVideoTrack
            | ContainerError::NotRecognized
    )
}

#[test]
fn mp4_box_sizes_past_the_parent_or_the_file() {
    let good = synthetic_mp4();
    let ftyp_len = ftyp().len();
    // The movie box claims more than the file has.
    let mut file = good.clone();
    file[ftyp_len..ftyp_len + 4].copy_from_slice(&(good.len() as u32).to_be_bytes());
    assert!(matches!(
        expect_rejected(&file, "moov past the file"),
        ContainerError::Malformed { .. }
    ));
    // A child box claims more than the movie box has.
    let mut file = good.clone();
    let at = find(&file, b"trak") - 4;
    file[at..at + 4].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
    assert!(matches!(
        expect_rejected(&file, "trak past moov"),
        ContainerError::Malformed { .. }
    ));
    // A box smaller than its own header.
    let mut file = good.clone();
    file[at..at + 4].copy_from_slice(&4u32.to_be_bytes());
    assert!(matches!(
        expect_rejected(&file, "trak of 4 bytes"),
        ContainerError::Malformed { .. }
    ));
}

fn find(file: &[u8], needle: &[u8]) -> usize {
    file.windows(needle.len())
        .position(|w| w == needle)
        .unwrap()
}

#[test]
fn mp4_sizes_of_two_to_the_64_minus_1() {
    // A top-level box with `largesize` 2⁶⁴−1, and a movie box with it.
    let mut file = ftyp();
    file.extend(1u32.to_be_bytes());
    file.extend(b"mdat");
    file.extend(u64::MAX.to_be_bytes());
    file.extend([0; 32]);
    assert!(is_broken(&expect_rejected(&file, "mdat of 2^64-1")));
    let mut file = ftyp();
    file.extend(1u32.to_be_bytes());
    file.extend(b"moov");
    file.extend(u64::MAX.to_be_bytes());
    file.extend([0; 32]);
    assert!(is_broken(&expect_rejected(&file, "moov of 2^64-1")));
    // A `largesize` that cannot hold its own header.
    let mut file = ftyp();
    file.extend(1u32.to_be_bytes());
    file.extend(b"moov");
    file.extend(3u64.to_be_bytes());
    assert!(is_broken(&expect_rejected(&file, "moov of 3 bytes")));
    // Offsets near 2⁶⁴ in `co64` and a sample size of 2³²−1.
    let mut track = Mp4Track::video(1, 1000, avc_entry(), samples(2), 40);
    track.wide_offsets = true;
    let mut file = mp4(&[track]).0;
    let at = find(&file, b"co64") + 4 + 4 + 4;
    file[at..at + 8].copy_from_slice(&u64::MAX.to_be_bytes());
    match exercise(&file, "co64 of 2^64-1") {
        Outcome::Opened { packets, error } => {
            assert!(packets.is_empty());
            assert!(error.is_some_and(|e| is_broken(&e)));
        }
        Outcome::Rejected(e) => assert!(is_broken(&e)),
    }
}

#[test]
fn mp4_nesting_beyond_the_limit() {
    // Boxes of one known container type inside one another, a thousand
    // deep: nothing recurses into them.
    for kind in [
        b"moov", b"trak", b"mdia", b"minf", b"stbl", b"moof", b"traf", b"edts",
    ] {
        let mut nested = boxed(kind, &[]);
        for _ in 0..1000 {
            nested = boxed(kind, &nested);
        }
        let file = cat(&[&ftyp(), &nested]);
        assert!(
            is_broken(&expect_rejected(&file, "nested boxes")),
            "{kind:?}"
        );
    }
    // The same chain inside a valid movie box.
    let mut nested = boxed(b"trak", &[]);
    for _ in 0..200 {
        nested = boxed(b"mdia", &nested);
    }
    let file = cat(&[&ftyp(), &boxed(b"moov", &nested)]);
    assert!(is_broken(&expect_rejected(&file, "mdia chain")));
}

#[test]
fn mp4_tables_with_more_entries_than_their_box() {
    let track = Mp4Track::video(1, 1000, avc_entry(), samples(3), 40);
    let good = mp4(&[track]).0;
    for table in [&b"stts"[..], b"stsc", b"stco", b"stsz"] {
        let mut file = good.clone();
        let at = find(&file, table) + 4 + 4; // after the type and the version/flags
        // `stsz` has the uniform size first: its count is the next word.
        let at = if table == b"stsz" { at + 4 } else { at };
        file[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        let error = expect_rejected(&file, "huge entry count");
        assert!(
            is_broken(&error),
            "{}: {error}",
            String::from_utf8_lossy(table)
        );
    }
    // A uniform size whose count is more than the file has bytes.
    let mut track = Mp4Track::video(1, 1000, avc_entry(), vec![vec![1; 2]; 3], 40);
    track.sizes = Sizes::Uniform;
    let mut file = mp4(&[track]).0;
    let at = find(&file, b"stsz") + 4 + 4 + 4;
    file[at..at + 4].copy_from_slice(&1_000_000u32.to_be_bytes());
    assert!(matches!(
        expect_rejected(&file, "uniform samples beyond the file"),
        ContainerError::Malformed { .. }
    ));
    // More samples than the limit.
    file[at..at + 4].copy_from_slice(&(limits::MAX_SAMPLES as u32 + 1).to_be_bytes());
    assert!(matches!(
        expect_rejected(&file, "more samples than the limit"),
        ContainerError::Limit(_)
    ));
    // The same for a run in a fragment.
    let good = synthetic_fragmented();
    let mut file = good.clone();
    let at = find(&file, b"trun") + 4 + 4;
    file[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(is_broken(&expect_rejected(&file, "huge run")));
}

#[test]
fn mp4_a_sample_size_past_the_file_is_one_error() {
    let track = Mp4Track::video(1, 1000, avc_entry(), samples(3), 40);
    let mut file = mp4(&[track]).0;
    // The second sample's size: 2³²−1 (after the type, the version, the
    // uniform size, the count and the first entry).
    let at = find(&file, b"stsz") + 4 + 4 + 4 + 4 + 4;
    file[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let Outcome::Opened { packets, error } = exercise(&file, "sample size 2^32-1") else {
        panic!("rejected");
    };
    assert_eq!(packets.len(), 1);
    assert!(error.is_some_and(|e| matches!(
        e,
        ContainerError::Limit(_) | ContainerError::Malformed { .. }
    )));
}

#[test]
fn matroska_sizes_and_unknown_sizes_in_the_wrong_places() {
    let good = synthetic_matroska();
    // Every EBML size field of the segment, the tracks and the clusters
    // set to unknown, to the largest known value, and to 2⁵⁶−1 bytes.
    let marker_ids: [&[u8]; 4] = [
        &[0x18, 0x53, 0x80, 0x67],
        &[0x16, 0x54, 0xAE, 0x6B],
        &[0x1F, 0x43, 0xB6, 0x75],
        &[0x15, 0x49, 0xA9, 0x66],
    ];
    for id in marker_ids {
        for size in [
            [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE],
            [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
        ] {
            let mut file = good.clone();
            let mut from = 0;
            while let Some(i) = file[from..].windows(id.len()).position(|w| w == id) {
                let at = from + i + id.len();
                // The size fields here are written with their shortest
                // form; replace it by the eight-byte one (the file's length
                // changes: the rest follows, and the sizes of the parents
                // are then wrong, which is part of the test).
                let size_len = (file[at].leading_zeros() + 1) as usize;
                if at + size_len <= file.len() {
                    file.splice(at..at + size_len, size);
                }
                from = at;
                exercise(&file, &format!("size of {id:02x?} set to {size:02x?}"));
            }
        }
    }
}

#[test]
fn matroska_nesting_and_unknown_sizes_of_masters() {
    // Elements nested a thousand deep inside the tracks and the segment.
    let mut nested = element(0xAE, &[]);
    for _ in 0..1000 {
        nested = element(0xAE, &nested);
    }
    let file = matroska(
        "matroska",
        &[
            element(TRACKS, &nested),
            cluster(0, &[simple_block(1, 0, true, &[1])]),
        ],
    );
    assert!(is_broken(&expect_rejected(&file, "nested track entries")));
    let mut nested = element_unknown(CLUSTER, &[]);
    for _ in 0..1000 {
        nested = element_unknown(CLUSTER, &nested);
    }
    let file = matroska_live(
        "matroska",
        &[
            element(TRACKS, &video_track(1, "V_AV1", &[], 16, 16, &[])),
            nested,
        ],
    );
    let _ = exercise(&file, "nested unknown-size clusters");
    // Metadata of unknown size is refused.
    let file = matroska(
        "matroska",
        &[element_unknown(
            TRACKS,
            &video_track(1, "V_AV1", &[], 16, 16, &[]),
        )],
    );
    assert!(matches!(
        expect_rejected(&file, "Tracks of unknown size"),
        ContainerError::Malformed { .. }
    ));
}

#[test]
fn matroska_bad_headers() {
    // EBMLMaxIDLength above 4 and EBMLMaxSizeLength above 8.
    for (id, value) in [(0x42F2u32, 5u64), (0x42F3, 9)] {
        let header = element(EBML, &cat(&[&uint(id, value), &string(0x4282, "matroska")]));
        let file = cat(&[&header, &element(SEGMENT, &[])]);
        assert!(matches!(
            expect_rejected(&file, "EBML limits"),
            ContainerError::Unsupported(_)
        ));
    }
    // No segment.
    let file = ebml_header("matroska");
    assert!(is_broken(&expect_rejected(&file, "no segment")));
    // An invalid element ID (first byte 0) in the segment.
    let file = cat(&[
        &ebml_header("matroska"),
        &element(SEGMENT, &[0x00, 0x81, 0x00]),
    ]);
    assert!(is_broken(&expect_rejected(&file, "invalid ID")));
    // Blocks with an empty header and a lace count past the block.
    let track = video_track(1, "V_AV1", &[], 16, 16, &[]);
    let bad_lace = element(0xA3, &cat(&[&block_header(1, 0, 0x80 | 6), &[200]]));
    let short = element(0xA3, &[0x81, 0x00]);
    let file = matroska(
        "matroska",
        &[element(TRACKS, &track), cluster(0, &[bad_lace])],
    );
    let Outcome::Opened { packets, error } = exercise(&file, "bad lace") else {
        panic!()
    };
    assert!(packets.is_empty() && error.is_some());
    let file = matroska("matroska", &[element(TRACKS, &track), cluster(0, &[short])]);
    let Outcome::Opened { packets, error } = exercise(&file, "short block") else {
        panic!()
    };
    assert!(packets.is_empty() && error.is_some());
    // A time stamp scale of zero.
    let file = matroska("matroska", &[info(0, None), element(TRACKS, &track)]);
    assert!(matches!(
        expect_rejected(&file, "scale 0"),
        ContainerError::Malformed { .. }
    ));
}

#[test]
fn random_bytes_are_not_a_video() {
    // A deterministic pseudo-random stream (xorshift), with and without the
    // magic numbers in front.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..300 {
        let len = (next() % 600) as usize;
        let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        match round % 3 {
            0 => {}
            1 => bytes.splice(0..0, [0x1A, 0x45, 0xDF, 0xA3]).for_each(drop),
            _ => bytes
                .splice(0..0, [0, 0, 0, 20, b'f', b't', b'y', b'p'])
                .for_each(drop),
        }
        exercise(&bytes, &format!("random round {round}"));
    }
}
