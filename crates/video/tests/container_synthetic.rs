// HyperTK, no upstream counterpart: the demuxers on files written byte by
// byte, for the structures ffmpeg does not produce. Owner: video-container.
//! Every expected value in this file is a number the test wrote into the
//! file (or follows from ISO/IEC 14496-12, RFC 8794 and RFC 9559).

mod container_support;
mod support;

use std::io::Cursor;

use container_support::read_all;
use container_support::synth::*;
use hypertk_video::container::{Demuxer, sniff};
use hypertk_video::{ChromaLocation, Codec, ContainerError, ContainerFormat, Packet};

fn open(bytes: Vec<u8>) -> Result<Demuxer, ContainerError> {
    Demuxer::from_reader(Box::new(Cursor::new(bytes)))
}

fn find(file: &[u8], needle: &[u8]) -> u64 {
    file.windows(needle.len())
        .position(|w| w == needle)
        .expect("the pattern is in the file") as u64
}

fn find_nth(file: &[u8], needle: &[u8], n: usize) -> u64 {
    file.windows(needle.len())
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .nth(n)
        .expect("the pattern is in the file")
        .0 as u64
}

fn avc_entry() -> Vec<u8> {
    visual_entry(
        b"avc1",
        64,
        48,
        &[boxed(b"avcC", &[1, 100, 0, 30, 0xff, 0xe0, 0])],
    )
}

fn samples(sizes: &[usize]) -> Vec<Vec<u8>> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, &n)| vec![0x10 + i as u8; n])
        .collect()
}

// ---------------------------------------------------------------- MP4

#[test]
fn sniffing() {
    let mut mp4 = vec![0, 0, 0, 24];
    mp4.extend(b"ftyp");
    assert_eq!(sniff(&mp4), Some(ContainerFormat::Mp4));
    for kind in [
        b"styp", b"moov", b"moof", b"mdat", b"free", b"skip", b"wide", b"sidx", b"pdin",
    ] {
        let mut data = vec![0, 0, 0, 8];
        data.extend(kind);
        assert_eq!(sniff(&data), Some(ContainerFormat::Mp4), "{kind:?}");
    }
    assert_eq!(
        sniff(&[0x1a, 0x45, 0xdf, 0xa3, 0x9f]),
        Some(ContainerFormat::Matroska)
    );
    assert_eq!(
        sniff(&[0x1a, 0x45, 0xdf, 0xa3]),
        Some(ContainerFormat::Matroska)
    );
    assert_eq!(sniff(&[0x1a, 0x45, 0xdf]), None);
    assert_eq!(sniff(b"RIFF....AVI "), None);
    assert_eq!(sniff(b"abcdefghijkl"), None);
    assert_eq!(sniff(&[]), None);
    assert_eq!(sniff(b"\0\0\0\x08ftyp"), Some(ContainerFormat::Mp4));
    assert_eq!(sniff(b"\0\0\0\x08fty"), None);
}

#[test]
fn not_a_video_file() {
    assert!(matches!(
        open(Vec::new()),
        Err(ContainerError::NotRecognized)
    ));
    assert!(matches!(
        open(b"hello world, this is text".to_vec()),
        Err(ContainerError::NotRecognized)
    ));
    assert!(matches!(
        open(vec![0x1a, 0x45]),
        Err(ContainerError::NotRecognized)
    ));
}

#[test]
fn mp4_times_edits_and_sync_samples() {
    // Six samples of 20 ticks at 600 ticks per second; composition offsets
    // of version 1 (negative ones included); an empty edit, then an edit
    // that starts at media time 40.
    let mut track = Mp4Track::video(7, 600, avc_entry(), samples(&[5, 6, 7, 8, 9, 10]), 20);
    track.composition = Some((1, vec![40, 100, -20, 0, 40, 100]));
    track.sync = Some(vec![1, 4]);
    track.edits = vec![(30, -1), (100, 40)];
    let (file, places) = mp4(&[track]);
    let mut demuxer = open(file).unwrap();
    assert_eq!(demuxer.format(), ContainerFormat::Mp4);
    let info = demuxer.selected_track().clone();
    assert_eq!(info.id, 7);
    assert!(info.video);
    assert_eq!(info.codec, Some(Codec::H264));
    assert_eq!(info.codec_id, "avc1");
    assert_eq!(info.codec_config, [1, 100, 0, 30, 0xff, 0xe0, 0]);
    assert_eq!((info.width, info.height), (64, 48));
    assert_eq!((info.time_base.num, info.time_base.den), (1, 600));
    assert_eq!(info.duration, Some(120));
    assert_eq!(info.frame_count, Some(6));
    assert_eq!(info.default_frame_duration, Some(20));
    assert_eq!(info.color, None);

    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 6);
    let cts = [40, 100, -20, 0, 40, 100];
    for (i, p) in packets.iter().enumerate() {
        let dts = 20 * i as i64;
        assert_eq!(p.track, 7);
        assert_eq!(p.dts, Some(dts - 40), "dts {i}");
        assert_eq!(p.pts, dts + cts[i] - 40, "pts {i}");
        assert_eq!(p.duration, Some(20));
        assert_eq!(p.keyframe, i == 0 || i == 3, "key {i}");
        assert_eq!(p.pos, places[0][i].0);
        assert_eq!(p.data.len(), places[0][i].1);
        assert_eq!(p.data, vec![0x10 + i as u8; places[0][i].1]);
    }
    // The span of the presentation: pts −0 … 100+... measured from the
    // packets: lowest pts 0, highest end 60 + 20.
    assert_eq!(demuxer.duration(), Some(120));
}

#[test]
fn mp4_without_stss_every_sample_is_a_sync_sample() {
    let track = Mp4Track::video(1, 1000, avc_entry(), samples(&[3, 3, 3]), 40);
    let (file, _) = mp4(&[track]);
    let mut demuxer = open(file).unwrap();
    assert!(read_all(&mut demuxer).iter().all(|p| p.keyframe));
}

#[test]
fn mp4_chunks_size_tables_and_offsets() {
    for sizes in [
        Sizes::Table,
        Sizes::Uniform,
        Sizes::Compact(4),
        Sizes::Compact(8),
        Sizes::Compact(16),
    ] {
        for wide in [false, true] {
            // Seven samples of the same size (so that every table style
            // can describe them) in chunks of 2, 2 and 3 samples.
            let mut track = Mp4Track::video(1, 90_000, avc_entry(), samples(&[7; 7]), 3003);
            track.chunks = vec![2, 2, 3];
            track.sizes = sizes.clone();
            track.wide_offsets = wide;
            let (file, places) = mp4(&[track]);
            let mut demuxer = open(file).unwrap();
            let packets = read_all(&mut demuxer);
            assert_eq!(packets.len(), 7, "{sizes:?} {wide}");
            for (i, p) in packets.iter().enumerate() {
                assert_eq!(
                    (p.pos, p.data.len()),
                    places[0][i],
                    "{sizes:?} {wide} sample {i}"
                );
                assert_eq!(p.data, vec![0x10 + i as u8; 7]);
                assert_eq!(p.pts, 3003 * i as i64);
            }
        }
    }
}

#[test]
fn mp4_varying_sizes_in_chunks() {
    let mut track = Mp4Track::video(1, 1000, avc_entry(), samples(&[1, 20, 3, 4, 50, 6]), 10);
    track.chunks = vec![1, 3, 2];
    let (file, places) = mp4(&[track]);
    let mut demuxer = open(file).unwrap();
    let packets = read_all(&mut demuxer);
    for (i, p) in packets.iter().enumerate() {
        assert_eq!((p.pos, p.data.len()), places[0][i]);
    }
}

#[test]
fn mp4_sample_entries_colour_and_hdr_boxes() {
    // mdcv in the order of the H.265 SEI: green, blue, red.
    let mdcv = boxed(
        b"mdcv",
        &cat(&[
            &be16(13250),
            &be16(34500),
            &be16(7500),
            &be16(3000),
            &be16(34000),
            &be16(16000),
            &be16(15635),
            &be16(16450),
            &be32(10_000_000),
            &be32(50),
        ]),
    );
    let clli = boxed(b"clli", &cat(&[&be16(1000), &be16(400)]));
    let entry = visual_entry(
        b"hvc1",
        3840,
        2160,
        &[
            boxed(b"hvcC", &[1, 2, 3, 4]),
            colr(9, 16, 9, true),
            boxed(b"pasp", &cat(&[&be32(1), &be32(1)])),
            mdcv,
            clli,
        ],
    );
    let (file, _) = mp4(&[Mp4Track::video(1, 24, entry, samples(&[4]), 1)]);
    let demuxer = open(file).unwrap();
    let info = demuxer.selected_track();
    assert_eq!(info.codec, Some(Codec::H265));
    assert_eq!(info.codec_id, "hvc1");
    assert_eq!(info.codec_config, [1, 2, 3, 4]);
    assert_eq!((info.width, info.height), (3840, 2160));
    let color = info.color.unwrap();
    assert_eq!(color.primaries.to_h273(), 9);
    assert_eq!(color.transfer.to_h273(), 16);
    assert_eq!(color.matrix.to_h273(), 9);
    assert!(color.full_range);
    assert!(color.is_hdr());
    let m = info.hdr.mastering.unwrap();
    // Red, green, blue; units of 0.00002 and 0.0001 cd/m².
    assert_eq!(m.primaries, [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)]);
    assert_eq!(m.white_point, (0.3127, 0.329));
    assert_eq!(m.max_luminance, 1000.0);
    assert_eq!(m.min_luminance, 0.005);
    let l = info.hdr.content_light.unwrap();
    assert_eq!((l.max_cll, l.max_fall), (1000, 400));
    assert_eq!(info.hdr.peak_luminance(), Some(1000.0));
}

#[test]
fn mp4_codec_names() {
    for (kind, config, codec) in [
        (b"avc1", b"avcC", Some(Codec::H264)),
        (b"avc3", b"avcC", Some(Codec::H264)),
        (b"hvc1", b"hvcC", Some(Codec::H265)),
        (b"hev1", b"hvcC", Some(Codec::H265)),
        (b"av01", b"av1C", Some(Codec::Av1)),
        (b"vp09", b"vpcC", None),
    ] {
        let entry = visual_entry(kind, 16, 16, &[boxed(config, &[9, 8, 7])]);
        let (file, _) = mp4(&[Mp4Track::video(1, 25, entry, samples(&[2]), 1)]);
        let demuxer = open(file).unwrap();
        let info = demuxer.selected_track();
        assert_eq!(info.codec, codec, "{kind:?}");
        assert_eq!(info.codec_id.as_bytes(), kind);
        // Only the configuration box of the codec is kept.
        assert_eq!(
            info.codec_config,
            if codec.is_some() {
                vec![9, 8, 7]
            } else {
                Vec::new()
            }
        );
    }
}

#[test]
fn mp4_picks_the_decodable_video_track_and_lists_the_others() {
    let audio = Mp4Track {
        handler: *b"soun",
        entry: boxed(b"mp4a", &[0; 28]),
        ..Mp4Track::video(1, 48_000, Vec::new(), samples(&[4, 4]), 1024)
    };
    let vp9 = Mp4Track::video(2, 30, visual_entry(b"vp09", 8, 8, &[]), samples(&[3, 3]), 1);
    let h264 = Mp4Track::video(3, 25, avc_entry(), samples(&[5, 5, 5]), 1);
    let (file, _) = mp4(&[audio, vp9, h264]);
    let mut demuxer = open(file).unwrap();
    let ids: Vec<_> = demuxer
        .tracks()
        .iter()
        .map(|t| (t.id, t.video, t.codec))
        .collect();
    assert_eq!(
        ids,
        [
            (1, false, None),
            (2, true, None),
            (3, true, Some(Codec::H264))
        ]
    );
    assert_eq!(demuxer.video_track().unwrap().id, 3);
    assert_eq!(demuxer.selected(), 3);
    assert_eq!(read_all(&mut demuxer).len(), 3);
    // Another track can be selected: it rewinds.
    demuxer.select(2).unwrap();
    assert_eq!(demuxer.selected(), 2);
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 2);
    assert!(packets.iter().all(|p| p.track == 2));
    demuxer.select(1).unwrap();
    assert_eq!(read_all(&mut demuxer).len(), 2);
    assert!(matches!(
        demuxer.select(99),
        Err(ContainerError::Malformed { .. })
    ));
}

#[test]
fn mp4_first_video_track_without_a_known_codec_is_selected_when_alone() {
    let vp9 = Mp4Track::video(2, 30, visual_entry(b"vp09", 8, 8, &[]), samples(&[3, 3]), 1);
    let (file, _) = mp4(&[vp9]);
    let demuxer = open(file).unwrap();
    assert_eq!(demuxer.selected(), 2);
    assert_eq!(demuxer.selected_track().codec, None);
}

#[test]
fn mp4_without_video_track() {
    let audio = Mp4Track {
        handler: *b"soun",
        entry: boxed(b"mp4a", &[0; 28]),
        ..Mp4Track::video(1, 48_000, Vec::new(), samples(&[4, 4]), 1024)
    };
    let (file, _) = mp4(&[audio]);
    assert!(matches!(open(file), Err(ContainerError::NoVideoTrack)));
}

#[test]
fn mp4_encrypted_tracks_are_listed_and_cannot_be_selected() {
    let sinf = boxed(b"sinf", &boxed(b"frma", b"avc1"));
    let encrypted = Mp4Track::video(
        1,
        25,
        visual_entry(b"encv", 16, 16, &[boxed(b"avcC", &[1, 2]), sinf]),
        samples(&[3]),
        1,
    );
    let clear = Mp4Track::video(2, 25, avc_entry(), samples(&[3, 3]), 1);
    // Alone: opening fails with Unsupported.
    let (file, _) = mp4(std::slice::from_ref(&encrypted));
    assert!(matches!(open(file), Err(ContainerError::Unsupported(_))));
    // Next to a clear track: listed with no codec, and select fails.
    let (file, _) = mp4(&[encrypted, clear]);
    let mut demuxer = open(file).unwrap();
    assert_eq!(demuxer.tracks()[0].codec, None);
    assert_eq!(demuxer.tracks()[0].codec_id, "encv");
    assert_eq!(demuxer.selected(), 2);
    assert!(matches!(
        demuxer.select(1),
        Err(ContainerError::Unsupported(_))
    ));
    // The failed select left the selection alone.
    assert_eq!(demuxer.selected(), 2);
    assert_eq!(read_all(&mut demuxer).len(), 2);
}

#[test]
fn mp4_box_size_forms_and_skipped_boxes() {
    // A 64-bit `largesize` movie box, a `free` box, `uuid` and `udta`
    // boxes, and a `mdat` that reaches to the end of the file (size 0).
    let track = Mp4Track::video(1, 1000, avc_entry(), samples(&[4, 4]), 10);
    let (plain, _) = mp4(&[track]);
    let ftyp_len = ftyp().len();
    let moov_len = u32::from_be_bytes(plain[ftyp_len..ftyp_len + 4].try_into().unwrap()) as usize;
    let moov_payload = &plain[ftyp_len + 8..ftyp_len + moov_len];
    // Chunk offsets move by the box headers added before the data.
    let extra_before = 8 + boxed(b"uuid", &[7; 20]).len() + 8; // free, uuid, large moov header
    let mut moov_payload = moov_payload.to_vec();
    // Patch the `stco` entry (the only chunk) by the offset shift.
    let at = find(&moov_payload, b"stco") as usize + 4 + 4 + 4;
    let old = u32::from_be_bytes(moov_payload[at..at + 4].try_into().unwrap());
    moov_payload[at..at + 4].copy_from_slice(&(old + extra_before as u32).to_be_bytes());
    let data = plain[ftyp_len + moov_len + 8..].to_vec();
    let file = cat(&[
        &ftyp(),
        &boxed(b"free", &[]),
        &boxed(b"uuid", &[7; 20]),
        &boxed_large(b"moov", &moov_payload),
        &boxed_to_end(b"mdat", &data),
    ]);
    let mut demuxer = open(file).unwrap();
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0].data, vec![0x10; 4]);
    assert_eq!(packets[1].data, vec![0x11; 4]);
}

#[test]
fn mp4_loop_and_seek() {
    // Keyframes at samples 1, 4 and 7; pts = dts (no composition offsets).
    let mut track = Mp4Track::video(1, 1000, avc_entry(), samples(&[2; 9]), 10);
    track.sync = Some(vec![1, 4, 7]);
    let (file, _) = mp4(&[track]);
    let mut demuxer = open(file).unwrap();
    let all = read_all(&mut demuxer);
    assert_eq!(demuxer.duration(), Some(90));
    for (target, expected) in [
        (-5, 0),
        (0, 0),
        (29, 0),
        (30, 30),
        (59, 30),
        (60, 60),
        (1_000, 60),
    ] {
        assert_eq!(
            demuxer.seek_keyframe(target).unwrap(),
            Some(expected),
            "target {target}"
        );
        let tail = read_all(&mut demuxer);
        assert_eq!(tail, all[(expected / 10) as usize..]);
    }
    // After the seeks: the pass from the start is still known, and a
    // rewind gives all the packets.
    demuxer.rewind().unwrap();
    assert_eq!(read_all(&mut demuxer), all);
    assert_eq!(demuxer.duration(), Some(90));
}

#[test]
fn mp4_no_keyframe_for_seeking() {
    // A track that has a `stss` with no entries: no sync sample.
    let mut track = Mp4Track::video(1, 1000, avc_entry(), samples(&[2; 3]), 10);
    track.sync = Some(Vec::new());
    let (file, _) = mp4(&[track]);
    let mut demuxer = open(file).unwrap();
    assert_eq!(demuxer.seek_keyframe(10).unwrap(), None);
    // The failed seek leaves the track at its start.
    assert_eq!(read_all(&mut demuxer).len(), 3);
}

// ------------------------------------------------------------ fragments

fn fragmented_file(trex_flags: u32) -> (Vec<u8>, Vec<Vec<u8>>) {
    // A video track 1 and an audio-like track 2 in a fragmented file.
    let video = Mp4Track::video(1, 1000, avc_entry(), Vec::new(), 40);
    let other = Mp4Track {
        handler: *b"soun",
        entry: boxed(b"mp4a", &[0; 28]),
        ..Mp4Track::video(2, 1000, Vec::new(), Vec::new(), 1)
    };
    let moov = fragmented_moov(&[video, other], &[(1, 40, 0, trex_flags), (2, 20, 3, 0)]);
    let mut file = cat(&[&ftyp(), &moov]);
    let mut frames = Vec::new();

    // Fragment 1: default-base-is-moof (0x20000) and a default duration
    // (0x8); tfdt 1000; a run with a data offset (0x1), first sample flags
    // (0x4), sizes (0x200) and composition offsets (0x800).
    let sizes = [4u32, 5, 6];
    let first_flags = 0x0200_0000u32; // depends on nothing, a sync sample
    let run = |data_offset: u32| {
        let mut fields = be32(data_offset);
        fields.extend(be32(first_flags));
        for (size, cts) in sizes.iter().zip([80i32, 0, 40]) {
            fields.extend(be32(*size));
            fields.extend(cts.to_be_bytes());
        }
        trun(1, 0x1 | 0x4 | 0x200 | 0x800, 3, &fields)
    };
    let traf = |data_offset: u32| {
        cat(&[
            &tfhd(1, 0x2_0000 | 0x8, &be32(40)),
            &tfdt(1000),
            &run(data_offset),
        ])
    };
    let probe_len = moof(&[traf(0)]).len() as u32;
    let moof1 = moof(&[traf(probe_len + 8)]);
    let data1: Vec<u8> = [vec![0x21; 4], vec![0x22; 5], vec![0x23; 6]].concat();
    frames.extend([vec![0x21; 4], vec![0x22; 5], vec![0x23; 6]]);
    file.extend(moof1);
    file.extend(boxed(b"mdat", &data1));

    // Fragment 2: no base flag at all, two track fragments: track 2 first
    // (four samples of three bytes, explicit data offset), then track 1
    // whose run has no data offset: it starts where track 2's data ends.
    // No tfdt: track 1 continues at 1120. Per-sample duration (0x100),
    // size (0x200) and flags (0x400): the second sample is a non-sync one.
    let video_run = trun(
        0,
        0x100 | 0x200 | 0x400,
        2,
        &cat(&[
            &be32(30),
            &be32(2),
            &be32(0),
            &be32(50),
            &be32(3),
            &be32(0x0001_0000),
        ]),
    );
    let audio_run = |offset: u32| {
        trun(
            0,
            0x1 | 0x200,
            4,
            &cat(&[&be32(offset), &be32(3), &be32(3), &be32(3), &be32(3)]),
        )
    };
    let trafs = |offset: u32| {
        vec![
            cat(&[&tfhd(2, 0, &[]), &audio_run(offset)]),
            cat(&[&tfhd(1, 0, &[]), &video_run]),
        ]
    };
    let probe_len = moof(&trafs(0)).len() as u32;
    let moof2 = moof(&trafs(probe_len + 8));
    let data2: Vec<u8> = [vec![0x90; 12], vec![0x31; 2], vec![0x32; 3]].concat();
    frames.extend([vec![0x31; 2], vec![0x32; 3]]);
    file.extend(moof2);
    file.extend(boxed(b"mdat", &data2));

    // Fragment 3: an explicit base data offset (0x1) pointing at the mdat
    // payload, two runs: the second has no data offset and follows the
    // first. Sizes come from the track's defaults (tfhd 0x10: 2 bytes), the
    // flags from trex (non-sync when the test sets them so).
    let data3: Vec<u8> = [vec![0x41; 2], vec![0x42; 2], vec![0x43; 2]].concat();
    frames.extend([vec![0x41; 2], vec![0x42; 2], vec![0x43; 2]]);
    let place = |base: u64| {
        let run1 = trun(0, 0x1, 2, &be32(0));
        let run2 = trun(0, 0, 1, &[]);
        moof(&[cat(&[
            &tfhd(1, 0x1 | 0x10, &cat(&[&be64(base), &be32(2)])),
            &run1,
            &run2,
        ])])
    };
    let moof3_len = place(0).len() as u64;
    let base = file.len() as u64 + moof3_len + 8;
    let moof3 = place(base);
    assert_eq!(moof3.len() as u64, moof3_len);
    file.extend(moof3);
    file.extend(boxed(b"mdat", &data3));
    (file, frames)
}

#[test]
fn fragments_defaults_offsets_and_times() {
    // trex: a non-sync default for the samples that say nothing.
    let (file, frames) = fragmented_file(0x0001_0000);
    let mut demuxer = open(file).unwrap();
    // `select` read the first fragment: the track's samples so far.
    assert_eq!(demuxer.selected_track().frame_count, Some(3));
    assert_eq!(demuxer.selected_track().duration, None);
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 8);
    assert_eq!(demuxer.selected_track().frame_count, Some(8));
    for (p, frame) in packets.iter().zip(&frames) {
        assert_eq!(&p.data, frame);
    }
    // Fragment 1: dts 1000, 1040, 1080, durations from the tfhd; cts 80, 0,
    // 40; the first sample is a sync sample, the others take trex's flags.
    let dts: Vec<_> = packets.iter().map(|p| p.dts.unwrap()).collect();
    assert_eq!(&dts[..3], [1000, 1040, 1080]);
    let pts: Vec<_> = packets.iter().map(|p| p.pts).collect();
    assert_eq!(&pts[..3], [1080, 1040, 1120]);
    assert_eq!(packets[0].duration, Some(40));
    // Fragment 2: no tfdt: it goes on at 1120; durations 30 and 50 as listed.
    assert_eq!(&dts[3..5], [1120, 1150]);
    assert_eq!(packets[3].duration, Some(30));
    assert_eq!(packets[4].duration, Some(50));
    // Fragment 3: no tfdt either; durations and flags from trex (40 and
    // non-sync).
    assert_eq!(&dts[5..], [1200, 1240, 1280]);
    let keys: Vec<_> = packets.iter().map(|p| p.keyframe).collect();
    assert_eq!(keys, [true, false, false, true, false, false, false, false]);
}

#[test]
fn fragments_sample_flags_default_to_sync_without_any_flags() {
    let (file, _) = fragmented_file(0);
    let mut demuxer = open(file).unwrap();
    let keys: Vec<_> = read_all(&mut demuxer).iter().map(|p| p.keyframe).collect();
    // Without any flags a sample is a sync sample; fragment 2's second
    // sample sets the non-sync bit itself.
    assert_eq!(keys, [true, true, true, true, false, true, true, true]);
}

#[test]
fn fragments_seek_and_loop() {
    let (file, _) = fragmented_file(0x0001_0000);
    let mut demuxer = open(file).unwrap();
    let all = read_all(&mut demuxer);
    // Keyframes: packet 0 (pts 1080) and packet 3 (dts 1120, pts 1120).
    assert_eq!(demuxer.seek_keyframe(1119).unwrap(), Some(1080));
    assert_eq!(read_all(&mut demuxer), all);
    assert_eq!(demuxer.seek_keyframe(1120).unwrap(), Some(1120));
    assert_eq!(read_all(&mut demuxer), all[3..]);
    assert_eq!(demuxer.seek_keyframe(0).unwrap(), Some(1080));
    demuxer.rewind().unwrap();
    assert_eq!(read_all(&mut demuxer), all);
    // Span: lowest pts 1040 … highest end (1280 + 40).
    assert_eq!(demuxer.duration(), Some(1320 - 1040));
}

#[test]
fn fragments_only_the_selected_track() {
    let (file, _) = fragmented_file(0);
    let mut demuxer = open(file).unwrap();
    demuxer.select(2).unwrap();
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 4);
    assert!(packets.iter().all(|p| p.data == vec![0x90; 3]));
    // Durations: trex's default of 20, dts from 0.
    assert_eq!(packets[3].dts, Some(60));
    assert_eq!(packets[3].duration, Some(20));
}

// ------------------------------------------------------------- Matroska

fn avc_track(number: u64, extra: &[Vec<u8>]) -> Vec<u8> {
    video_track(
        number,
        "V_MPEG4/ISO/AVC",
        &[1, 100, 0, 30, 0xff, 0xe0, 0],
        64,
        48,
        extra,
    )
}

fn tracks_of(entries: &[Vec<u8>]) -> Vec<u8> {
    element(TRACKS, &entries.concat())
}

#[test]
fn matroska_blocks_groups_and_tracks() {
    let a = vec![0xa1; 6];
    let b = vec![0xb2; 7];
    let c = vec![0xc3; 8];
    let d = vec![0xd4; 9];
    let audio = vec![0x55; 5];
    let file = matroska(
        "matroska",
        &[
            info(1_000_000, Some(160.0)),
            tracks_of(&[audio_track(1), avc_track(2, &[])]),
            cluster(
                0,
                &[
                    simple_block(2, 0, true, &a),
                    simple_block(1, 0, true, &audio),
                    simple_block(2, 40, false, &b),
                ],
            ),
            cluster(
                80,
                &[
                    block_group(2, 0, &c, Some(40), &[]),
                    block_group(2, 40, &d, Some(40), &[-40]),
                ],
            ),
        ],
    );
    let mut demuxer = open(file.clone()).unwrap();
    assert_eq!(demuxer.format(), ContainerFormat::Matroska);
    assert_eq!(demuxer.tracks().len(), 2);
    assert_eq!(demuxer.selected(), 2);
    let info = demuxer.selected_track().clone();
    assert_eq!(info.codec, Some(Codec::H264));
    assert_eq!(info.codec_id, "V_MPEG4/ISO/AVC");
    assert_eq!(info.codec_config, [1, 100, 0, 30, 0xff, 0xe0, 0]);
    assert_eq!((info.width, info.height), (64, 48));
    assert_eq!((info.time_base.num, info.time_base.den), (1, 1000));
    assert_eq!(info.duration, Some(160));
    assert_eq!(info.frame_count, None);
    assert_eq!(info.default_frame_duration, None);
    assert_eq!(info.color, None);
    assert!(!demuxer.tracks()[0].video);
    let packets = read_all(&mut demuxer);
    let expected = [
        (0, &a, true, None),
        (40, &b, false, None),
        (80, &c, true, Some(40)),
        (120, &d, false, Some(40)),
    ];
    assert_eq!(packets.len(), 4);
    for (p, (pts, data, key, duration)) in packets.iter().zip(expected) {
        assert_eq!(p.track, 2);
        assert_eq!(p.pts, pts);
        assert_eq!(p.dts, None);
        assert_eq!(&p.data, data);
        assert_eq!(p.keyframe, key, "pts {pts}");
        assert_eq!(p.duration, duration, "pts {pts}");
        assert_eq!(p.pos, find(&file, data));
    }
    // The audio track can be read too.
    demuxer.select(1).unwrap();
    let audio_packets = read_all(&mut demuxer);
    assert_eq!(audio_packets.len(), 1);
    assert_eq!(audio_packets[0].data, audio);
}

#[test]
fn matroska_default_duration_and_time_scale() {
    // 500 000 ns per tick: 1/2000 s; DefaultDuration 40 ms = 80 ticks.
    let track = avc_track(1, &[uint(0x23_E383, 40_000_000)]);
    let file = matroska(
        "webm",
        &[
            info(500_000, None),
            tracks_of(&[track]),
            cluster(
                10,
                &[
                    simple_block(1, 0, true, &[1; 3]),
                    simple_block(1, 80, false, &[2; 3]),
                ],
            ),
        ],
    );
    let mut demuxer = open(file).unwrap();
    assert_eq!(demuxer.format(), ContainerFormat::WebM);
    let info = demuxer.selected_track().clone();
    assert_eq!((info.time_base.num, info.time_base.den), (1, 2000));
    assert_eq!(info.default_frame_duration, Some(80));
    assert_eq!(info.duration, None);
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.iter().map(|p| p.pts).collect::<Vec<_>>(), [10, 90]);
    assert!(packets.iter().all(|p| p.duration == Some(80)));
    assert_eq!(packets[0].time_base, info.time_base);
    // No Duration element: the measured span, 10 … 90 + 80.
    assert_eq!(demuxer.duration(), Some(160));
}

#[test]
fn matroska_time_scale_without_a_reduced_fraction() {
    // 1 000 001 ns per tick: nothing to reduce.
    let file = matroska(
        "matroska",
        &[
            info(1_000_001, None),
            tracks_of(&[avc_track(1, &[])]),
            cluster(0, &[simple_block(1, 0, true, &[1])]),
        ],
    );
    let demuxer = open(file).unwrap();
    let tb = demuxer.selected_track().time_base;
    assert_eq!((tb.num, tb.den), (1_000_001, 1_000_000_000));
    // 20 ms ticks: 1/50.
    let file = matroska(
        "matroska",
        &[
            info(20_000_000, None),
            tracks_of(&[avc_track(1, &[])]),
            cluster(0, &[simple_block(1, 0, true, &[1])]),
        ],
    );
    let tb = open(file).unwrap().selected_track().time_base;
    assert_eq!((tb.num, tb.den), (1, 50));
}

#[test]
fn matroska_default_time_scale_without_info() {
    let file = matroska(
        "matroska",
        &[
            tracks_of(&[avc_track(1, &[])]),
            cluster(0, &[simple_block(1, 5, true, &[1])]),
        ],
    );
    let mut demuxer = open(file).unwrap();
    let tb = demuxer.selected_track().time_base;
    assert_eq!((tb.num, tb.den), (1, 1000));
    assert_eq!(read_all(&mut demuxer)[0].pts, 5);
}

fn laced(lacing: u8, track: u64, header: &[u8], frames: &[&[u8]]) -> Vec<u8> {
    let mut body = block_header(track, 0, 0x80 | (lacing << 1));
    body.extend(header);
    for f in frames {
        body.extend_from_slice(f);
    }
    element(0xA3, &body)
}

#[test]
fn matroska_lacing() {
    let f0 = vec![0x01; 3];
    let f1 = vec![0x02; 300]; // Needs a second Xiph size byte.
    let f2 = vec![0x03; 5];
    let track = avc_track(1, &[uint(0x23_E383, 40_000_000)]);
    // Xiph: 3 frames; sizes 3 and 300 = 255 + 45.
    let xiph = laced(1, 1, &[2, 3, 255, 45], &[&f0, &f1, &f2]);
    // EBML: first size 3 (vint 0x83), then the delta +297 as a signed
    // two-byte value (bias 8191): 297 + 8191 = 8488 = 0x2128 → 0x61 0x28... a
    // two-byte vint is 0x40 | high 6 bits.
    let delta = 297 + 8191;
    let ebml_sizes = [0x83, 0x40 | (delta >> 8) as u8, (delta & 0xff) as u8];
    let ebml = laced(
        3,
        1,
        &[&[2][..], &ebml_sizes[..]].concat(),
        &[&f0, &f1, &f2],
    );
    // Fixed-size: 3 frames of 4 bytes.
    let g: Vec<Vec<u8>> = (0..3).map(|i| vec![0x40 + i; 4]).collect();
    let fixed = laced(2, 1, &[2], &[&g[0], &g[1], &g[2]]);
    let file = matroska(
        "matroska",
        &[
            info(1_000_000, None),
            tracks_of(&[track]),
            cluster(0, &[xiph]),
            cluster(120, &[ebml]),
            cluster(240, &[fixed]),
        ],
    );
    let mut demuxer = open(file.clone()).unwrap();
    let packets = read_all(&mut demuxer);
    assert_eq!(packets.len(), 9);
    let datas: Vec<&Vec<u8>> = vec![&f0, &f1, &f2, &f0, &f1, &f2, &g[0], &g[1], &g[2]];
    for (i, (p, data)) in packets.iter().zip(datas).enumerate() {
        assert_eq!(&p.data, data, "frame {i}");
        let block = (i / 3) as i64;
        assert_eq!(p.pts, block * 120 + (i % 3) as i64 * 40, "pts {i}");
        assert_eq!(p.duration, Some(40));
        // Only the first frame of a block is a keyframe.
        assert_eq!(p.keyframe, i % 3 == 0, "key {i}");
        // The first two blocks repeat the same three frames.
        let nth = if i < 6 { i / 3 } else { 0 };
        assert_eq!(p.pos, find_nth(&file, data, nth), "pos {i}");
    }
}

#[test]
fn matroska_header_stripping_is_undone() {
    let encodings = element(
        0x6D80,
        &element(
            0x6240,
            &cat(&[
                &uint(0x5031, 0),
                &uint(0x5032, 1),
                &uint(0x5033, 0),
                &element(
                    0x5034,
                    &cat(&[&uint(0x4254, 3), &element(0x4255, &[0xAA, 0xBB, 0xCC])]),
                ),
            ]),
        ),
    );
    let file = matroska(
        "matroska",
        &[
            tracks_of(&[avc_track(1, &[encodings])]),
            cluster(
                0,
                &[
                    simple_block(1, 0, true, &[1, 2]),
                    block_group(1, 40, &[3], Some(40), &[-40]),
                ],
            ),
        ],
    );
    let mut demuxer = open(file).unwrap();
    let packets = read_all(&mut demuxer);
    assert_eq!(packets[0].data, [0xAA, 0xBB, 0xCC, 1, 2]);
    assert_eq!(packets[1].data, [0xAA, 0xBB, 0xCC, 3]);
}

#[test]
fn matroska_compressed_or_encrypted_tracks_are_unsupported() {
    let zlib = element(0x6D80, &element(0x6240, &element(0x5034, &uint(0x4254, 0))));
    let encrypted = element(
        0x6D80,
        &element(
            0x6240,
            &cat(&[&uint(0x5033, 1), &element(0x5035, &uint(0x47E1, 1))]),
        ),
    );
    for encodings in [zlib, encrypted] {
        let file = matroska(
            "matroska",
            &[
                tracks_of(&[avc_track(1, std::slice::from_ref(&encodings))]),
                cluster(0, &[simple_block(1, 0, true, &[1])]),
            ],
        );
        assert!(matches!(open(file), Err(ContainerError::Unsupported(_))));
        // Next to a clear track: listed without a codec, not selectable, and
        // the clear one is opened.
        let file = matroska(
            "matroska",
            &[
                tracks_of(&[avc_track(1, &[encodings]), avc_track(2, &[])]),
                cluster(
                    0,
                    &[
                        simple_block(1, 0, true, &[1]),
                        simple_block(2, 0, true, &[2]),
                    ],
                ),
            ],
        );
        let mut demuxer = open(file).unwrap();
        assert_eq!(demuxer.tracks().len(), 2);
        assert_eq!(demuxer.tracks()[0].codec, None);
        assert_eq!(demuxer.tracks()[0].codec_id, "V_MPEG4/ISO/AVC");
        assert_eq!(demuxer.selected(), 2);
        assert!(matches!(
            demuxer.select(1),
            Err(ContainerError::Unsupported(_))
        ));
        assert_eq!(read_all(&mut demuxer)[0].data, [2]);
    }
}

#[test]
fn matroska_unknown_document_type() {
    let file = matroska("mkv3", &[tracks_of(&[avc_track(1, &[])])]);
    assert!(matches!(open(file), Err(ContainerError::Unsupported(_))));
}

#[test]
fn matroska_without_video_track() {
    let file = matroska(
        "matroska",
        &[
            tracks_of(&[audio_track(1)]),
            cluster(0, &[simple_block(1, 0, true, &[1])]),
        ],
    );
    assert!(matches!(open(file), Err(ContainerError::NoVideoTrack)));
}

#[test]
fn matroska_live_streams_end_unknown_sizes_at_the_next_element() {
    // A segment and clusters of unknown size, Void and CRC-32 elements
    // inside, then Cues and Tags after the clusters.
    let void = element(VOID, &[0; 5]);
    let crc = element(0xBF, &[1, 2, 3, 4]);
    let file = matroska_live(
        "webm",
        &[
            info(1_000_000, None),
            tracks_of(&[avc_track(1, &[])]),
            cluster_unknown(
                0,
                &[
                    crc,
                    simple_block(1, 0, true, &[1; 4]),
                    void.clone(),
                    simple_block(1, 40, false, &[2; 4]),
                ],
            ),
            cluster_unknown(80, &[simple_block(1, 0, true, &[3; 4])]),
            element(CUES, &cue_point(0, 1, 0)),
            element(0x1254_C367, &[]),
        ],
    );
    let mut demuxer = open(file).unwrap();
    let packets = read_all(&mut demuxer);
    assert_eq!(
        packets.iter().map(|p| p.pts).collect::<Vec<_>>(),
        [0, 40, 80]
    );
    assert_eq!(packets[2].data, vec![3; 4]);
    demuxer.rewind().unwrap();
    assert_eq!(read_all(&mut demuxer).len(), 3);
}

#[test]
fn matroska_colour_and_mastering_metadata() {
    let colour = |horz: u64, vert: u64| {
        element(
            0xE0,
            &cat(&[
                &uint(0xB0, 3840),
                &uint(0xBA, 2160),
                &element(
                    0x55B0,
                    &cat(&[
                        &uint(0x55B1, 9),
                        &uint(0x55B9, 2),
                        &uint(0x55BA, 16),
                        &uint(0x55BB, 9),
                        &uint(0x55B7, horz),
                        &uint(0x55B8, vert),
                        &uint(0x55BC, 1000),
                        &uint(0x55BD, 400),
                        &element(
                            0x55D0,
                            &cat(&[
                                &float(0x55D1, 0.68),
                                &float(0x55D2, 0.32),
                                &float(0x55D3, 0.265),
                                &float(0x55D4, 0.69),
                                &float32(0x55D5, 0.15),
                                &float32(0x55D6, 0.06),
                                &float(0x55D7, 0.3127),
                                &float(0x55D8, 0.329),
                                &float(0x55D9, 1000.0),
                                &float(0x55DA, 0.005),
                            ]),
                        ),
                    ]),
                ),
            ]),
        )
    };
    for ((horz, vert), expected) in [
        ((1, 2), ChromaLocation::Left),
        ((2, 2), ChromaLocation::Center),
        ((1, 1), ChromaLocation::TopLeft),
        ((2, 1), ChromaLocation::Top),
        ((0, 0), ChromaLocation::Left),
    ] {
        // A video entry whose own `Video` element is the colour one.
        let entry = element(
            TRACK_ENTRY,
            &cat(&[
                &uint(0xD7, 1),
                &uint(0x83, 1),
                &string(0x86, "V_MPEGH/ISO/HEVC"),
                &colour(horz, vert),
            ]),
        );
        let file = matroska(
            "matroska",
            &[
                tracks_of(&[entry]),
                cluster(0, &[simple_block(1, 0, true, &[1])]),
            ],
        );
        let demuxer = open(file).unwrap();
        let info = demuxer.selected_track();
        assert_eq!(info.codec, Some(Codec::H265));
        assert_eq!((info.width, info.height), (3840, 2160));
        let c = info.color.unwrap();
        assert_eq!(
            (
                c.primaries.to_h273(),
                c.transfer.to_h273(),
                c.matrix.to_h273()
            ),
            (9, 16, 9)
        );
        assert!(c.full_range);
        assert_eq!(c.chroma_location, expected, "siting {horz} {vert}");
        let m = info.hdr.mastering.unwrap();
        assert_eq!(m.primaries[0], (0.68, 0.32));
        assert_eq!(m.primaries[1], (0.265, 0.69));
        assert_eq!(m.primaries[2], (f64::from(0.15f32), f64::from(0.06f32)));
        assert_eq!(m.white_point, (0.3127, 0.329));
        assert_eq!((m.max_luminance, m.min_luminance), (1000.0, 0.005));
        let l = info.hdr.content_light.unwrap();
        assert_eq!((l.max_cll, l.max_fall), (1000, 400));
    }
}

/// A file of three clusters, keyframes at 0, 120 and 240, and the offset of
/// each cluster in the segment's data.
fn gop_file(cues: Cues) -> (Vec<u8>, Vec<u64>) {
    let clusters: Vec<Vec<u8>> = (0..3u64)
        .map(|g| {
            cluster(
                g * 120,
                &(0..3)
                    .map(|i| simple_block(1, i * 40, i == 0, &[(g * 3 + i as u64) as u8; 4]))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let head = [info(1_000_000, None), tracks_of(&[avc_track(1, &[])])].concat();
    let seek_head_len = element(SEEK_HEAD, &seek(CUES, 0)).len() as u64;
    let with_seek_head = matches!(cues, Cues::AtEndThroughSeekHead);
    let first = head.len() as u64 + if with_seek_head { seek_head_len } else { 0 };
    let mut positions = Vec::new();
    let mut at = first;
    let mut prefix = Vec::new();
    if matches!(cues, Cues::Before) {
        // Cues before the clusters: their size does not depend on the
        // values (fixed widths).
        let probe = element(
            CUES,
            &(0..3)
                .map(|g| cue_point(g * 120, 1, 0))
                .collect::<Vec<_>>()
                .concat(),
        );
        at += probe.len() as u64;
    }
    for c in &clusters {
        positions.push(at);
        at += c.len() as u64;
    }
    let cue_points: Vec<u8> = (0..3)
        .map(|g| cue_point(g as u64 * 120, 1, positions[g]))
        .collect::<Vec<_>>()
        .concat();
    let cues_element = element(CUES, &cue_points);
    let mut parts = Vec::new();
    if with_seek_head {
        parts.push(element(SEEK_HEAD, &seek(CUES, at)));
    }
    parts.push(head);
    if matches!(cues, Cues::Before) {
        prefix.push(cues_element.clone());
    }
    parts.extend(prefix);
    parts.extend(clusters);
    if with_seek_head {
        parts.push(cues_element);
    }
    (matroska("matroska", &parts), positions)
}

#[derive(Clone, Copy)]
enum Cues {
    None,
    Before,
    AtEndThroughSeekHead,
}

#[test]
fn matroska_seeking_with_and_without_cues() {
    for cues in [Cues::None, Cues::Before, Cues::AtEndThroughSeekHead] {
        let (file, _) = gop_file(cues);
        let mut demuxer = open(file).unwrap();
        let all = read_all(&mut demuxer);
        assert_eq!(all.len(), 9);
        for (target, expected) in [
            (-1, 0),
            (0, 0),
            (119, 0),
            (120, 120),
            (239, 120),
            (240, 240),
            (10_000, 240),
        ] {
            assert_eq!(
                demuxer.seek_keyframe(target).unwrap(),
                Some(expected),
                "target {target}"
            );
            let tail = read_all(&mut demuxer);
            assert_eq!(tail, all[(expected / 40) as usize..], "target {target}");
        }
        demuxer.rewind().unwrap();
        assert_eq!(read_all(&mut demuxer), all);
        assert_eq!(demuxer.duration(), Some(360 - 40));
    }
}

#[test]
fn matroska_wrong_cues_do_not_break_seeking() {
    // Cue positions that point into the middle of a cluster are ignored.
    let (mut file, positions) = gop_file(Cues::Before);
    // The cluster positions in the Cues are the 4-byte values: damage them.
    let segment_start = find(&file, &[0x18, 0x53, 0x80, 0x67]) as usize + 4 + 8;
    let _ = (segment_start, &positions);
    for w in 0..file.len().saturating_sub(5) {
        if file[w..w + 2] == [0xF1, 0x84] {
            file[w + 5] = file[w + 5].wrapping_add(3);
        }
    }
    let mut demuxer = open(file).unwrap();
    let all = read_all(&mut demuxer);
    assert_eq!(demuxer.seek_keyframe(130).unwrap(), Some(120));
    assert_eq!(read_all(&mut demuxer), all[3..]);
}

#[test]
fn matroska_tracks_behind_the_clusters_through_the_seek_head() {
    let cl = cluster(0, &[simple_block(1, 0, true, &[1; 4])]);
    let tracks = tracks_of(&[avc_track(1, &[])]);
    let inf = info(1_000_000, Some(40.0));
    let seek_head_len = element(SEEK_HEAD, &[seek(TRACKS, 0), seek(INFO, 0)].concat()).len() as u64;
    let tracks_at = seek_head_len + cl.len() as u64;
    let info_at = tracks_at + tracks.len() as u64;
    let file = matroska(
        "matroska",
        &[
            element(
                SEEK_HEAD,
                &[seek(TRACKS, tracks_at), seek(INFO, info_at)].concat(),
            ),
            cl,
            tracks,
            inf,
        ],
    );
    let mut demuxer = open(file).unwrap();
    assert_eq!(demuxer.selected_track().duration, Some(40));
    assert_eq!(read_all(&mut demuxer).len(), 1);
}

#[test]
fn matroska_broken_blocks_end_the_stream_once() {
    // A block that reaches past the end of the file after valid ones.
    let (mut file, _) = gop_file(Cues::None);
    let len = file.len();
    file.truncate(len - 3);
    let mut demuxer = open(file).unwrap();
    let mut good = 0;
    let error = loop {
        match demuxer.next_packet() {
            Ok(Some(_)) => good += 1,
            Ok(None) => panic!("the broken block must be reported"),
            Err(e) => break e,
        }
    };
    assert_eq!(good, 8);
    assert!(matches!(error, ContainerError::Malformed { .. }), "{error}");
    assert!(demuxer.next_packet().unwrap().is_none());
    assert!(demuxer.next_packet().unwrap().is_none());
    // A rewind starts over, and meets the break again after the same packets.
    demuxer.rewind().unwrap();
    let first: Packet = demuxer.next_packet().unwrap().unwrap();
    assert!(first.keyframe);
}

// ------------------------------------------------------ sample aspect

/// The selected track's sample aspect ratio of an MP4 whose AVC sample
/// entry has `children` after its `avcC`.
fn mp4_aspect(children: &[Vec<u8>]) -> Option<(u32, u32)> {
    let mut boxes = vec![boxed(b"avcC", &[1, 100, 0, 30, 0xff, 0xe0, 0])];
    boxes.extend_from_slice(children);
    let entry = visual_entry(b"avc1", 64, 48, &boxes);
    let (file, _) = mp4(&[Mp4Track::video(1, 25, entry, samples(&[4]), 1)]);
    open(file).unwrap().selected_track().sample_aspect
}

fn pasp(h_spacing: u32, v_spacing: u32) -> Vec<u8> {
    boxed(b"pasp", &cat(&[&be32(h_spacing), &be32(v_spacing)]))
}

#[test]
fn mp4_pixel_aspect_ratio_box() {
    // ISO/IEC 14496-12, 12.1.4: hSpacing and vSpacing, the relative width
    // and height of a pixel; reduced to lowest terms.
    assert_eq!(mp4_aspect(&[pasp(4, 3)]), Some((4, 3)));
    assert_eq!(mp4_aspect(&[pasp(40, 33)]), Some((40, 33)));
    assert_eq!(mp4_aspect(&[pasp(64, 48)]), Some((4, 3)));
    assert_eq!(mp4_aspect(&[pasp(1, 1)]), Some((1, 1)));
    // A zero term states nothing; without the box nothing is known.
    assert_eq!(mp4_aspect(&[pasp(0, 1)]), None);
    assert_eq!(mp4_aspect(&[pasp(3, 0)]), None);
    assert_eq!(mp4_aspect(&[]), None);
    // The first box counts.
    assert_eq!(mp4_aspect(&[pasp(4, 3), pasp(16, 11)]), Some((4, 3)));
    // A box too short for both fields is malformed.
    let entry = visual_entry(
        b"avc1",
        64,
        48,
        &[
            boxed(b"avcC", &[1, 100, 0, 30, 0xff, 0xe0, 0]),
            boxed(b"pasp", &be32(4)),
        ],
    );
    let (file, _) = mp4(&[Mp4Track::video(1, 25, entry, samples(&[4]), 1)]);
    assert!(matches!(open(file), Err(ContainerError::Malformed { .. })));
}

/// The selected track's sample aspect ratio of a Matroska file whose video
/// track is `width` × `height` pixels with the `Video` children `display`.
fn matroska_aspect(width: u64, height: u64, display: &[Vec<u8>]) -> Option<(u32, u32)> {
    let video = element(
        0xE0,
        &cat(&[&uint(0xB0, width), &uint(0xBA, height), &display.concat()]),
    );
    let entry = element(
        TRACK_ENTRY,
        &cat(&[
            &uint(0xD7, 1),
            &uint(0x73C5, 1),
            &uint(0x83, 1),
            &string(0x86, "V_AV1"),
            &video,
        ]),
    );
    let file = matroska(
        "matroska",
        &[
            info(1_000_000, Some(40.0)),
            tracks_of(&[entry]),
            cluster(0, &[simple_block(1, 0, true, &[0x12, 0x00])]),
        ],
    );
    open(file).unwrap().selected_track().sample_aspect
}

const DISPLAY_WIDTH: u32 = 0x54B0;
const DISPLAY_HEIGHT: u32 = 0x54BA;
const DISPLAY_UNIT: u32 = 0x54B2;
const CROP_BOTTOM: u32 = 0x54AA;
const CROP_TOP: u32 = 0x54BB;
const CROP_LEFT: u32 = 0x54CC;
const CROP_RIGHT: u32 = 0x54DD;

#[test]
fn matroska_display_size_gives_the_sample_aspect() {
    // RFC 9559, 5.1.4.1.28: DisplayWidth and DisplayHeight are the size the
    // cropped picture is shown at (default: the cropped size); a pixel is
    // (DisplayWidth / cropped width) : (DisplayHeight / cropped height).
    // 720×576 shown at 1024×576: 64:45.
    let display = [uint(DISPLAY_WIDTH, 1024), uint(DISPLAY_HEIGHT, 576)];
    assert_eq!(matroska_aspect(720, 576, &display), Some((64, 45)));
    // Only DisplayWidth: DisplayHeight is the cropped height.
    assert_eq!(
        matroska_aspect(1440, 1080, &[uint(DISPLAY_WIDTH, 1920)]),
        Some((4, 3))
    );
    // DisplayUnit 3: a display aspect ratio, 16:9 for 1440×1080 is 4:3.
    let dar = [
        uint(DISPLAY_WIDTH, 16),
        uint(DISPLAY_HEIGHT, 9),
        uint(DISPLAY_UNIT, 3),
    ];
    assert_eq!(matroska_aspect(1440, 1080, &dar), Some((4, 3)));
    // Centimetres and inches give a ratio the same way.
    let cm = [
        uint(DISPLAY_WIDTH, 32),
        uint(DISPLAY_HEIGHT, 18),
        uint(DISPLAY_UNIT, 1),
    ];
    assert_eq!(matroska_aspect(1920, 1080, &cm), Some((1, 1)));
    // The crop applies first: 1920×1088 less 8 lines at the bottom shown at
    // 1920×1080 has square pixels; cropped to 1440 columns at 1920: 4:3.
    let cropped = [
        uint(CROP_BOTTOM, 8),
        uint(DISPLAY_WIDTH, 1920),
        uint(DISPLAY_HEIGHT, 1080),
    ];
    assert_eq!(matroska_aspect(1920, 1088, &cropped), Some((1, 1)));
    let sides = [
        uint(CROP_LEFT, 200),
        uint(CROP_RIGHT, 280),
        uint(CROP_TOP, 4),
        uint(CROP_BOTTOM, 4),
        uint(DISPLAY_WIDTH, 1920),
        uint(DISPLAY_HEIGHT, 1080),
    ];
    assert_eq!(matroska_aspect(1920, 1088, &sides), Some((4, 3)));
    // Nothing stated, unit 4 (unknown), a crop larger than the picture or
    // a zero display size: no ratio.
    assert_eq!(matroska_aspect(1920, 1080, &[]), None);
    let unknown = [
        uint(DISPLAY_WIDTH, 16),
        uint(DISPLAY_HEIGHT, 9),
        uint(DISPLAY_UNIT, 4),
    ];
    assert_eq!(matroska_aspect(1440, 1080, &unknown), None);
    let over = [uint(CROP_LEFT, 2000), uint(DISPLAY_WIDTH, 1920)];
    assert_eq!(matroska_aspect(1920, 1080, &over), None);
    let zero = [uint(DISPLAY_WIDTH, 0), uint(DISPLAY_HEIGHT, 1080)];
    assert_eq!(matroska_aspect(1920, 1080, &zero), None);
}
