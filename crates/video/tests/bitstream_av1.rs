// HyperTK, no upstream counterpart: AV1 parser tests (owner:
// video-bitstream). Streams are made by ffmpeg (libaom-av1, librav1e,
// libsvtav1) at test time; every parsed syntax element is compared with
// ffmpeg's `trace_headers` of the same stream, the derived values
// (OrderHints, RefFrameSignBias, tile counts and offsets) with the
// equations of the AV1 specification evaluated here on the traced
// elements, and the std structures' fields with the traced values.

mod bitstream_support;
mod support;

use bitstream_support as bs;
use hypertk_video::bitstream::Trace;
use hypertk_video::bitstream::av1::{
    Av1Config, Frame, FrameType, Metadata, ObuType, Parser, metadata_hdr, obus,
};
use hypertk_video::types::{ColorPrimaries, TransferCharacteristics};
use support::{Container, Encoder, Hdr, Spec, TraceUnit};

struct Parsed {
    parser: Parser,
    /// Every frame with the packet it came from.
    frames: Vec<(usize, Frame)>,
    metadata: Vec<Metadata>,
    /// The traced elements of each frame header, in order.
    header_traces: Vec<Vec<(String, i64)>>,
    /// The traced sequence header.
    sequence_trace: Vec<(String, i64)>,
    packets: Vec<Vec<u8>>,
}

fn parse_and_compare(spec: &Spec) -> Option<Parsed> {
    let path = bs::encode_or_skip(spec)?;
    let data = bs::stream_data(&path).expect("ffprobe data");
    let groups = bs::trace_groups(&path).expect("trace_headers");
    assert_eq!(groups.packets.len(), data.packets.len());
    let config = Av1Config::parse(&data.extradata).expect("av1C");
    let mut parser = Parser::new();
    parser
        .parse_config_obus(&config.config_obus)
        .expect("config OBUs");
    if let Some(sequence) = parser.sequence_header() {
        assert_eq!(config.seq_profile, sequence.seq_profile);
        assert_eq!(config.seq_level_idx_0, sequence.seq_level_idx_0);
        assert_eq!(config.high_bitdepth, sequence.bit_depth > 8);
    }
    // The configuration OBUs traced like a temporal unit.
    let mut trace = Trace::new();
    let mut config_parser = Parser::new();
    config_parser
        .parse_temporal_unit(&config.config_obus, Some(&mut trace))
        .expect("config OBUs as a temporal unit");
    bs::compare(
        &format!("{} extradata", spec.file_name()),
        &bs::filtered(&trace.elements),
        &bs::kept(&groups.extradata, bs::AV1_TITLES),
    )
    .unwrap();
    let mut parsed = Parsed {
        parser,
        frames: Vec::new(),
        metadata: Vec::new(),
        header_traces: Vec::new(),
        sequence_trace: groups
            .extradata
            .iter()
            .find(|u| u.title == "Sequence Header")
            .map(|u| u.fields.clone())
            .unwrap_or_default(),
        packets: data.packets.clone(),
    };
    for (index, (packet, units)) in data.packets.iter().zip(&groups.packets).enumerate() {
        let mut trace = Trace::new();
        let unit = parsed
            .parser
            .parse_temporal_unit(packet, Some(&mut trace))
            .unwrap_or_else(|e| panic!("{} packet {index}: {e}", spec.file_name()));
        bs::compare(
            &format!("{} packet {index}", spec.file_name()),
            &bs::filtered(&trace.elements),
            &bs::kept(units, bs::AV1_TITLES),
        )
        .unwrap();
        parsed.header_traces.extend(frame_header_traces(units));
        parsed
            .frames
            .extend(unit.frames.into_iter().map(|f| (index, f)));
        parsed.metadata.extend(unit.metadata);
        // The sequence header in effect is the last one traced.
        if let Some(u) = units.iter().rev().find(|u| u.title == "Sequence Header") {
            parsed.sequence_trace = u.fields.clone();
        }
    }
    assert_eq!(parsed.frames.len(), parsed.header_traces.len());
    let sequence = parsed.parser.sequence_header().expect("a sequence header");
    if !config.config_obus.is_empty() {
        assert_eq!(config.seq_profile, sequence.seq_profile);
    }
    Some(parsed)
}

/// Each "Frame Header" unit's elements.
fn frame_header_traces(units: &[TraceUnit]) -> Vec<Vec<(String, i64)>> {
    units
        .iter()
        .filter(|u| u.title == "Frame Header")
        .map(|u| bs::filtered(&u.fields))
        .collect()
}

/// OrderHints, RefFrameSignBias and the reference refreshes, simulated
/// from the traced elements with 5.9.2, 7.20 and 7.21.
fn check_order_hints(parsed: &Parsed) {
    let seq = parsed.parser.sequence_header().unwrap();
    let bits = i64::from(seq.order_hint_bits);
    let rel = |a: i64, b: i64| -> i64 {
        if bits == 0 {
            return 0;
        }
        let m = 1i64 << (bits - 1);
        let diff = a - b;
        (diff & (m - 1)) - (diff & m)
    };
    let mut ref_hint = [0i64; 8];
    let mut ref_type = [0i64; 8];
    for ((_, frame), t) in parsed.frames.iter().zip(&parsed.header_traces) {
        let get = |name: &str| bs::first(t, name);
        let h = &frame.header;
        if get("show_existing_frame") == Some(1) {
            let idx = get("frame_to_show_map_idx").unwrap() as usize;
            assert!(h.show_existing_frame);
            assert_eq!(i64::from(h.order_hint), ref_hint[idx]);
            if ref_type[idx] == 0 {
                let (hint, kind) = (ref_hint[idx], ref_type[idx]);
                ref_hint = [hint; 8];
                ref_type = [kind; 8];
            }
            continue;
        }
        let frame_type = get("frame_type").unwrap_or(0);
        let show_frame = get("show_frame").unwrap_or(1);
        let order_hint = get("order_hint").unwrap_or(0);
        assert_eq!(i64::from(h.order_hint), order_hint);
        let refresh = get("refresh_frame_flags").unwrap_or(0xff);
        assert_eq!(i64::from(h.refresh_frame_flags), refresh);
        if frame_type == 0 && show_frame == 1 {
            ref_hint = [0; 8];
        }
        if frame_type == 1 || frame_type == 3 {
            for i in 0..7 {
                let idx = get(&format!("ref_frame_idx[{i}]")).unwrap() as usize;
                assert_eq!(i64::from(h.ref_frame_idx[i]), idx as i64);
                assert_eq!(
                    i64::from(h.order_hints[1 + i]),
                    ref_hint[idx],
                    "OrderHints[{}]",
                    1 + i
                );
                assert_eq!(
                    h.ref_frame_sign_bias[1 + i],
                    rel(ref_hint[idx], order_hint) > 0,
                    "RefFrameSignBias[{}]",
                    1 + i
                );
            }
        }
        for i in 0..8 {
            if refresh & (1 << i) != 0 {
                ref_hint[i] = order_hint;
                ref_type[i] = frame_type;
            }
        }
    }
}

/// Tile counts from the traced tile info (5.9.15) and tile offsets: the
/// tiles of a group follow each other with `TileSizeBytes` size fields in
/// between, and the last ends with its OBU.
fn check_tiles(parsed: &Parsed) {
    let seq = parsed.parser.sequence_header().unwrap();
    for ((packet, frame), t) in parsed.frames.iter().zip(&parsed.header_traces) {
        let h = &frame.header;
        if h.show_existing_frame {
            assert!(frame.tile_groups.is_empty());
            continue;
        }
        let (cols, rows) = if bs::first(t, "uniform_tile_spacing_flag") == Some(1) {
            // Uniform spacing from the frame size.
            let mi_cols = 2 * h.frame_width.div_ceil(8);
            let mi_rows = 2 * h.frame_height.div_ceil(8);
            let sb_cols = (mi_cols + 15) >> 4;
            let sb_rows = (mi_rows + 15) >> 4;
            let cl = bs::first(t, "tile_cols_log2").unwrap() as u32;
            let rl = bs::first(t, "tile_rows_log2").unwrap() as u32;
            let w = (sb_cols + (1 << cl) - 1) >> cl;
            let hh = (sb_rows + (1 << rl) - 1) >> rl;
            (sb_cols.div_ceil(w), sb_rows.div_ceil(hh))
        } else {
            let cols = t
                .iter()
                .filter(|(n, _)| n.starts_with("width_in_sbs_minus_1"))
                .count() as u32;
            let rows = t
                .iter()
                .filter(|(n, _)| n.starts_with("height_in_sbs_minus_1"))
                .count() as u32;
            (cols, rows)
        };
        assert_eq!(h.tile_count, cols * rows, "tile count");
        let tile_size_bytes = bs::first(t, "tile_size_bytes_minus1").map_or(4, |v| v as usize + 1);
        let data = &parsed.packets[*packet];
        let tiles: Vec<_> = frame
            .tile_groups
            .iter()
            .flat_map(|g| g.tiles.iter())
            .collect();
        assert_eq!(tiles.len() as u32, cols * rows);
        for (n, tile) in tiles.iter().enumerate() {
            assert_eq!(tile.row, n as u32 / cols);
            assert_eq!(tile.column, n as u32 % cols);
        }
        for group in &frame.tile_groups {
            let last = group.tiles.last().unwrap();
            // The OBU that holds the group ends where its last tile ends.
            let ends: Vec<usize> = obus(data)
                .map(|o| o.unwrap())
                .filter(|o| matches!(o.header.obu_type, ObuType::Frame | ObuType::TileGroup))
                .map(|o| o.payload_offset + o.payload.len())
                .collect();
            assert!(ends.contains(&(last.offset + last.size)));
            for (k, pair) in group.tiles.windows(2).enumerate() {
                let (a, b) = (pair[0], pair[1]);
                // Every tile but the group's last has its size field first.
                let field_of_b = if k + 2 == group.tiles.len() {
                    0
                } else {
                    tile_size_bytes
                };
                assert_eq!(b.offset, a.offset + a.size + field_of_b);
                // tile_size_minus_1 (le(TileSizeBytes)) before each tile
                // but the last.
                let field = &data[a.offset - tile_size_bytes..a.offset];
                let mut v = 0usize;
                for (i, &byte) in field.iter().enumerate() {
                    v |= usize::from(byte) << (8 * i);
                }
                assert_eq!(v + 1, a.size);
            }
        }
        assert!(frame.end <= data.len());
        let _ = seq;
    }
}

/// The std structures against the traced elements.
fn check_std(parsed: &Parsed) {
    let seq = parsed.parser.sequence_header().unwrap();
    let t = &parsed.sequence_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let std = seq.to_std();
    let raw = std.raw();
    assert_eq!(i64::from(raw.seq_profile), get("seq_profile"));
    assert_eq!(
        i64::from(raw.max_frame_width_minus_1),
        get("max_frame_width_minus_1")
    );
    assert_eq!(
        i64::from(raw.max_frame_height_minus_1),
        get("max_frame_height_minus_1")
    );
    assert_eq!(
        i64::from(raw.frame_width_bits_minus_1),
        get("frame_width_bits_minus_1")
    );
    assert_eq!(
        i64::from(raw.order_hint_bits_minus_1),
        get("order_hint_bits_minus_1")
    );
    assert_eq!(i64::from(raw.flags.enable_cdef()), get("enable_cdef"));
    assert_eq!(
        i64::from(raw.flags.enable_order_hint()),
        get("enable_order_hint")
    );
    assert_eq!(
        i64::from(raw.flags.use_128x128_superblock()),
        get("use_128x128_superblock")
    );
    assert_eq!(
        i64::from(raw.flags.film_grain_params_present()),
        get("film_grain_params_present")
    );
    // SAFETY: the pointer points into `std`.
    let color = unsafe { &*raw.pColorConfig };
    assert_eq!(i64::from(color.BitDepth), i64::from(seq.bit_depth));
    assert_eq!(
        i64::from(color.color_primaries),
        bs::first(t, "color_primaries").unwrap_or(2)
    );
    assert_eq!(i64::from(color.subsampling_x), 1);
    for ((_, frame), ft) in parsed.frames.iter().zip(&parsed.header_traces) {
        let h = &frame.header;
        if h.show_existing_frame {
            continue;
        }
        let get = |name: &str| bs::first(ft, name);
        let pic = h.to_std(seq);
        let raw = pic.raw();
        assert_eq!(i64::from(raw.frame_type), get("frame_type").unwrap_or(0));
        assert_eq!(i64::from(raw.OrderHint), get("order_hint").unwrap_or(0));
        assert_eq!(
            i64::from(raw.primary_ref_frame),
            get("primary_ref_frame").unwrap_or(7)
        );
        // SAFETY: the pointers point into `pic`.
        let (q, lf, cdef, tile, seg, grain) = unsafe {
            (
                &*raw.pQuantization,
                &*raw.pLoopFilter,
                &*raw.pCDEF,
                &*raw.pTileInfo,
                &*raw.pSegmentation,
                &*raw.pFilmGrain,
            )
        };
        assert_eq!(i64::from(q.base_q_idx), get("base_q_idx").unwrap());
        assert_eq!(
            i64::from(q.DeltaQUAc),
            get("delta_q_u_ac.delta_q").unwrap_or(0)
        );
        for i in 0..2 {
            assert_eq!(
                i64::from(lf.loop_filter_level[i]),
                get(&format!("loop_filter_level[{i}]")).unwrap_or(0)
            );
        }
        if let Some(bits) = get("cdef_bits") {
            assert_eq!(i64::from(cdef.cdef_bits), bits);
            for i in 0..(1usize << bits) {
                assert_eq!(
                    i64::from(cdef.cdef_y_pri_strength[i]),
                    get(&format!("cdef_y_pri_strength[{i}]")).unwrap()
                );
                assert_eq!(
                    i64::from(cdef.cdef_y_sec_strength[i]),
                    get(&format!("cdef_y_sec_strength[{i}]")).unwrap()
                );
            }
        }
        assert_eq!(
            u32::from(tile.TileCols) * u32::from(tile.TileRows),
            h.tile_count
        );
        // SAFETY: points into `pic`.
        let starts = unsafe { std::slice::from_raw_parts(tile.pMiColStarts, 65) };
        assert_eq!(starts[0], 0);
        assert_eq!(
            u32::from(starts[usize::from(tile.TileCols)]),
            2 * h.frame_width.div_ceil(8)
        );
        if get("segmentation_update_data") == Some(1)
            || (h.segmentation_enabled && get("primary_ref_frame").is_none())
        {
            for i in 0..8 {
                for j in 0..8 {
                    if get(&format!("feature_enabled[{i}][{j}]")) == Some(1) {
                        assert_ne!(seg.FeatureEnabled[i] & (1 << j), 0);
                        let traced = get(&format!("feature_value[{i}][{j}]")).unwrap_or(0);
                        assert_eq!(i64::from(seg.FeatureData[i][j]), traced);
                    }
                }
            }
        }
        if get("apply_grain") == Some(1) && get("update_grain").unwrap_or(1) == 1 {
            assert_eq!(raw.flags.apply_grain(), 1);
            assert_eq!(i64::from(grain.grain_seed), get("grain_seed").unwrap());
            assert_eq!(i64::from(grain.num_y_points), get("num_y_points").unwrap());
            assert_eq!(i64::from(grain.ar_coeff_lag), get("ar_coeff_lag").unwrap());
            if let Some(v) = get("ar_coeffs_y_plus_128[0]") {
                assert_eq!(i64::from(grain.ar_coeffs_y_plus_128[0] as u8), v);
            }
        }
        let copy = pic.clone();
        drop(pic);
        // SAFETY: points into `copy`.
        let q = unsafe { &*copy.raw().pQuantization };
        assert_eq!(i64::from(q.base_q_idx), get("base_q_idx").unwrap());
    }
}

fn full_check(spec: &Spec) -> Option<Parsed> {
    let parsed = parse_and_compare(spec)?;
    check_order_hints(&parsed);
    check_tiles(&parsed);
    check_std(&parsed);
    Some(parsed)
}

#[test]
fn av1_libaom_hidden_frames_mp4() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let frames: Vec<_> = parsed.frames.iter().map(|(_, f)| &f.header).collect();
    assert!(
        frames
            .iter()
            .any(|h| !h.show_frame && !h.show_existing_frame)
    );
    assert!(frames.iter().any(|h| h.show_existing_frame));
    assert_eq!(frames.iter().filter(|h| h.show_frame).count(), 12);
    let seq = parsed.parser.sequence_header().unwrap();
    assert_eq!(seq.format().bit_depth, 8);
    assert_eq!((seq.max_frame_width, seq.max_frame_height), (256, 144));
}

#[test]
fn av1_libaom_without_reordering_matroska() {
    let spec = Spec::new(Encoder::Aom, Container::Matroska).no_b_frames();
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.frames.iter().all(|(_, f)| f.header.show_frame));
}

#[test]
fn av1_libaom_10bit_webm() {
    let spec = Spec::new(Encoder::Aom, Container::WebM).bits(10);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert_eq!(parsed.parser.sequence_header().unwrap().bit_depth, 10);
}

#[test]
fn av1_rav1e_matroska() {
    let spec = Spec::new(Encoder::Rav1e, Container::Matroska);
    full_check(&spec);
}

#[test]
fn av1_svtav1_hdr10_metadata() {
    let spec = Spec::new(Encoder::SvtAv1, Container::WebM).hdr(Hdr::Pq);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let seq = parsed.parser.sequence_header().unwrap();
    assert_eq!(seq.color.primaries, ColorPrimaries::Bt2020);
    assert_eq!(seq.color.transfer, TransferCharacteristics::Pq);
    let hdr = metadata_hdr(&parsed.metadata);
    // The metadata OBUs code red, green, blue in 0.16 fixed point and the
    // luminances in 24.8 and 18.14 fixed point: compare with the SEI
    // values of the source within those precisions.
    let (x, y, white, max, min) = support::PQ_MASTERING_SEI;
    let m = hdr.mastering.expect("HDR MDCV metadata");
    let expect = [(x[2], y[2]), (x[0], y[0]), (x[1], y[1])];
    for (got, want) in m.primaries.iter().zip(expect) {
        assert!((got.0 - f64::from(want.0) * 0.00002).abs() <= 1.0 / 65536.0);
        assert!((got.1 - f64::from(want.1) * 0.00002).abs() <= 1.0 / 65536.0);
    }
    assert!((m.white_point.0 - f64::from(white.0) * 0.00002).abs() <= 1.0 / 65536.0);
    assert!((m.white_point.1 - f64::from(white.1) * 0.00002).abs() <= 1.0 / 65536.0);
    assert!((m.max_luminance - f64::from(max) * 0.0001).abs() <= 1.0 / 256.0);
    assert!((m.min_luminance - f64::from(min) * 0.0001).abs() <= 1.0 / 16384.0);
    let cll = hdr.content_light.expect("HDR CLL metadata");
    assert_eq!((cll.max_cll, cll.max_fall), support::PQ_CONTENT_LIGHT);
}

#[test]
fn av1_libaom_non_uniform_tiles() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4)
        .size(704, 400)
        .frames(6)
        .arg("-tile-columns")
        .arg("2")
        .arg("-tile-rows")
        .arg("1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.frames.iter().any(|(_, f)| f.header.tile_count > 1));
}

#[test]
fn av1_rav1e_uniform_tiles() {
    let spec = Spec::new(Encoder::Rav1e, Container::Matroska)
        .size(704, 400)
        .frames(6)
        .arg("-tiles")
        .arg("4");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.frames.iter().any(|(_, f)| f.header.tile_count == 4));
}

#[test]
fn av1_libaom_film_grain_segmentation_restoration() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4)
        .size(640, 360)
        .frames(6)
        .arg("-denoise-noise-level")
        .arg("20")
        .arg("-aq-mode")
        .arg("1")
        .arg("-enable-restoration")
        .arg("1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.frames.iter().any(|(_, f)| f.header.apply_grain));
    assert!(
        parsed
            .frames
            .iter()
            .any(|(_, f)| f.header.segmentation_enabled)
    );
}

#[test]
fn av1_libaom_global_motion_restoration_qmatrix() {
    // A scrolling picture makes libaom code global motion; slower
    // settings keep loop restoration on.
    let spec = Spec::new(Encoder::Aom, Container::Mp4)
        .size(640, 360)
        .frames(8)
        .arg("-vf")
        .arg("scroll=h=0.01:v=0.005")
        .arg("-cpu-used")
        .arg("4")
        .arg("-enable-global-motion")
        .arg("1")
        .arg("-enable-restoration")
        .arg("1")
        .arg("-aom-params")
        .arg("enable-qm=1:deltaq-mode=1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let headers: Vec<_> = parsed.frames.iter().map(|(_, f)| &f.header).collect();
    for h in headers.iter().filter(|h| !h.show_existing_frame) {
        let std = h.to_std(parsed.parser.sequence_header().unwrap());
        let raw = std.raw();
        // SAFETY: points into `std`.
        let gm = unsafe { &*raw.pGlobalMotion };
        for r in 1..8 {
            // 7.11.3.6: a rotation-zoom model mirrors its parameters.
            if gm.GmType[r] == 2 {
                assert_eq!(gm.gm_params[r][4], -gm.gm_params[r][3]);
                assert_eq!(gm.gm_params[r][5], gm.gm_params[r][2]);
            }
        }
    }
}

#[test]
fn av1_libaom_screen_content_tools() {
    let spec = Spec::new(Encoder::Aom, Container::Matroska)
        .frames(6)
        .arg("-enable-intrabc")
        .arg("1")
        .arg("-aom-params")
        .arg("tune-content=screen");
    full_check(&spec);
}

#[test]
fn av1_libaom_error_resilient() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4)
        .frames(8)
        .arg("-error-resilience")
        .arg("default");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(
        parsed
            .frames
            .iter()
            .any(|(_, f)| f.header.error_resilient_mode && !f.header.frame_is_intra)
    );
}

#[test]
fn av1_key_frame_types() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4).gop(4).frames(12);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let keys = parsed
        .frames
        .iter()
        .filter(|(_, f)| f.header.frame_type == FrameType::Key && f.header.show_frame)
        .count();
    assert!(keys >= 2);
    // A reset forgets the references; the next key frame parses again.
    let mut parser = parsed.parser.clone();
    parser.reset();
    let first = &parsed.packets[0];
    let unit = parser.parse_temporal_unit(first, None).unwrap();
    assert_eq!(unit.frames[0].header.frame_type, FrameType::Key);
}
