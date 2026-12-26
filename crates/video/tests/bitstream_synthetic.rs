// HyperTK, no upstream counterpart: parser tests on hand-made units
// (owner: video-bitstream), for syntax the test encoders never write:
// H.264 POC type 1 and every memory management operation, H.265 inter
// RPS prediction (7-61, 7-62) in the SPS and in a slice, long-term
// pictures (7-52), and an AV1 reduced still picture with a separate tile
// group OBU. The expected values are worked out by hand from the
// specifications' equations in the comments.

mod bitstream_support;
mod support;

use bitstream_support::{BitWriter, escape};
use hypertk_video::bitstream::av1::{FrameType, Parser};
use hypertk_video::bitstream::h264::{self, Mmco};
use hypertk_video::bitstream::h265;
use hypertk_video::bitstream::{Trace, annex_b};

/// A NAL unit: header bytes, then the escaped RBSP.
fn nal(header: &[u8], rbsp: &[u8]) -> Vec<u8> {
    let mut out = header.to_vec();
    out.extend(escape(rbsp));
    out
}

#[test]
fn h264_poc_type_1_cropping_and_marking() {
    let mut sets = h264::ParameterSets::new();
    let mut w = BitWriter::new();
    w.u(8, 66).u(8, 0).u(8, 30); // profile, constraints, level
    w.ue(0).ue(0).ue(1); // sps id, log2_max_frame_num_minus4, POC type 1
    w.flag(false).se(-2).se(1); // delta_pic_order_always_zero, offsets
    w.ue(3).se(2).se(-1).se(4); // offset_for_ref_frame[0..3]
    w.ue(2).flag(false).ue(3).ue(2); // refs, gaps, 4×3 macroblocks
    w.flag(true).flag(true); // frame_mbs_only, direct_8x8_inference
    w.flag(true).ue(0).ue(3).ue(0).ue(2); // cropping
    w.flag(false); // no VUI
    let sps = nal(&[0x67], &w.finish_rbsp());
    assert_eq!(sets.parse_nal(&sps, None), Ok(h264::Unit::Sps(0)));
    let s = sets.sps(0).unwrap();
    assert_eq!(s.offset_for_ref_frame, vec![2, -1, 4]);
    assert_eq!(s.offset_for_non_ref_pic, -2);
    // 64×48 coded; CropUnitX = CropUnitY = 2 (4:2:0, frames).
    assert_eq!(s.coded_size(), (64, 48));
    assert_eq!(s.visible_rect(), (0, 0, 64 - 2 * 3, 48 - 2 * 2));
    let std = s.to_std();
    let raw = std.raw();
    assert_eq!(raw.num_ref_frames_in_pic_order_cnt_cycle, 3);
    // SAFETY: points into `std`.
    let offsets = unsafe { std::slice::from_raw_parts(raw.pOffsetForRefFrame, 3) };
    assert_eq!(offsets, &[2, -1, 4]);
    assert_eq!(raw.frame_crop_right_offset, 3);

    let mut w = BitWriter::new();
    w.ue(0).ue(0).flag(false).flag(true); // ids, CAVLC, bottom field POC
    w.ue(0).ue(0).ue(0).flag(false).u(2, 0); // slice groups, refs, weights
    w.se(0).se(0).se(0); // QP offsets
    w.flag(true).flag(false).flag(true); // deblocking, constrained, redundant
    let pps = nal(&[0x68], &w.finish_rbsp());
    assert_eq!(sets.parse_nal(&pps, None), Ok(h264::Unit::Pps(0)));

    // An IDR slice.
    let mut w = BitWriter::new();
    w.ue(0).ue(7).ue(0).u(4, 0).ue(3); // mb, I, pps, frame_num, idr_pic_id
    w.se(5).se(-1).ue(2); // delta_pic_order_cnt[0..2], redundant_pic_cnt
    w.flag(false).flag(true); // no_output_of_prior_pics, long_term_reference
    w.se(0).ue(1); // slice_qp_delta, deblocking off
    let idr = nal(&[0x65], &w.finish_rbsp());
    let mut trace = Trace::new();
    let h264::Unit::Slice(slice) = sets.parse_nal(&idr, Some(&mut trace)).unwrap() else {
        panic!("a slice");
    };
    assert!(slice.is_idr() && slice.is_intra() && slice.is_reference());
    assert_eq!(slice.idr_pic_id, 3);
    assert_eq!(slice.delta_pic_order_cnt, [5, -1]);
    assert_eq!(slice.redundant_pic_cnt, 2);
    assert!(slice.dec_ref_pic_marking.long_term_reference_flag);
    assert_eq!(trace.get("delta_pic_order_cnt[1]"), Some(-1));

    // A P slice with reference list modification and every MMCO.
    let mut w = BitWriter::new();
    w.ue(0).ue(5).ue(0).u(4, 1); // mb, P, pps, frame_num
    w.se(0).se(0).ue(0); // POC deltas, redundant_pic_cnt
    w.flag(false); // num_ref_idx_active_override_flag
    w.flag(true).ue(0).ue(1).ue(2).ue(0).ue(3); // list modification
    w.flag(true); // adaptive_ref_pic_marking_mode_flag
    w.ue(1).ue(0); // 1: difference 0
    w.ue(3).ue(1).ue(0); // 3: difference 1, long-term index 0
    w.ue(4).ue(2); // 4: max index plus 1 = 2
    w.ue(6).ue(1); // 6: long-term index 1
    w.ue(2).ue(0); // 2: long-term picture 0
    w.ue(5).ue(0); // 5, end
    w.se(0).ue(1);
    let p = nal(&[0x41], &w.finish_rbsp());
    let h264::Unit::Slice(slice) = sets.parse_nal(&p, None).unwrap() else {
        panic!("a slice");
    };
    assert_eq!(
        slice.dec_ref_pic_marking.operations,
        vec![
            Mmco::ForgetShortTerm {
                difference_of_pic_nums_minus1: 0
            },
            Mmco::ShortTermToLongTerm {
                difference_of_pic_nums_minus1: 1,
                long_term_frame_idx: 0
            },
            Mmco::MaxLongTermFrameIdx {
                max_long_term_frame_idx_plus1: 2
            },
            Mmco::CurrentToLongTerm {
                long_term_frame_idx: 1
            },
            Mmco::ForgetLongTerm {
                long_term_pic_num: 0
            },
            Mmco::ForgetAll,
        ]
    );
    // The same units in an Annex B stream.
    let mut stream = Vec::new();
    for unit in [&sps, &pps, &idr, &p] {
        stream.extend([0, 0, 0, 1]);
        stream.extend(unit.iter());
    }
    assert_eq!(annex_b(&stream).count(), 4);
}

/// Writes the H.265 profile_tier_level of a Main stream (profile 1 with
/// compatibility flags 1 and 2, level 2).
fn ptl_main(w: &mut BitWriter) {
    w.u(2, 0).flag(false).u(5, 1); // profile space, tier, profile_idc
    w.u(32, 0x6000_0000); // compatibility flags 1 and 2
    w.flag(true).flag(false).flag(false).flag(true);
    w.u(7, 0).flag(false).u(24, 0).u(11, 0); // profile 2 compatible layout
    w.flag(false); // general_inbld_flag
    w.u(8, 60);
}

#[test]
fn h265_inter_rps_prediction_and_long_term_pictures() {
    let mut sets = h265::ParameterSets::new();
    let mut w = BitWriter::new();
    w.u(4, 0).u(3, 0).flag(true);
    ptl_main(&mut w);
    w.ue(0).ue(1).ue(64).ue(64).flag(false); // id, 4:2:0, 64×64
    w.ue(0).ue(0).ue(4); // bit depths, log2_max_pic_order_cnt_lsb = 8
    w.flag(true).ue(4).ue(2).ue(0); // sub-layer ordering: DPB 5
    w.ue(0).ue(1).ue(0).ue(2).ue(0).ue(0); // CTB 16, TB 4..16
    w.flag(false).flag(false).flag(false).flag(false); // scaling, AMP, SAO, PCM
    w.ue(2); // num_short_term_ref_pic_sets
    // Set 0, explicit: S0 = −1 (used), −3; S1 = +2 (used).
    w.ue(2).ue(1);
    w.ue(0).flag(true).ue(1).flag(false);
    w.ue(1).flag(true);
    // Set 1, predicted from set 0 with deltaRps = −1; j = 1 unused but
    // kept (use_delta_flag 1).
    w.flag(true).flag(true).ue(0);
    w.flag(true).flag(false).flag(true).flag(true).flag(true);
    w.flag(true).ue(2); // long-term pictures in the SPS
    w.u(8, 5).flag(true).u(8, 9).flag(false);
    w.flag(false).flag(false).flag(false).flag(false); // TMVP, smoothing, VUI, ext
    let sps = nal(&[0x42, 0x01], &w.finish_rbsp());
    assert_eq!(sets.parse_nal(&sps, None), Ok(h265::Unit::Sps(0)));
    let s = sets.sps(0).unwrap().clone();
    assert_eq!(s.max_dec_pic_buffering(), 5);
    assert_eq!(s.max_num_reorder_pics(), 2);
    assert_eq!(s.max_latency_pictures(), None);
    let set0 = &s.short_term_ref_pic_sets[0];
    assert_eq!(set0.delta_poc_s0, vec![-1, -3]);
    assert_eq!(set0.used_by_curr_pic_s0, vec![true, false]);
    assert_eq!(set0.delta_poc_s1, vec![2]);
    // 7-61 with deltaRps = −1 over set 0 (S0 −1, −3; S1 +2):
    // S1[0] + dRps = 1 is not negative; dRps itself (j = 3) gives −1;
    // S0 − 1 gives −2 and −4. 7-62: S1[0] − 1 = 1 (j = 2).
    let set1 = &s.short_term_ref_pic_sets[1];
    assert!(set1.inter_ref_pic_set_prediction_flag);
    assert_eq!(set1.delta_poc_s0, vec![-1, -2, -4]);
    assert_eq!(set1.used_by_curr_pic_s0, vec![true, true, false]);
    assert_eq!(set1.delta_poc_s1, vec![1]);
    assert_eq!(set1.used_by_curr_pic_s1, vec![true]);
    assert_eq!(s.lt_ref_pic_poc_lsb_sps, vec![5, 9]);
    // The std structure keeps the derived lists and the syntax.
    let std = s.to_std();
    let raw = std.raw();
    // SAFETY: points into `std`.
    let rps = unsafe { std::slice::from_raw_parts(raw.pShortTermRefPicSet, 2) };
    assert_eq!(rps[1].num_negative_pics, 3);
    assert_eq!(rps[1].num_positive_pics, 1);
    assert_eq!(rps[1].delta_poc_s0_minus1[..3], [0, 0, 1]);
    assert_eq!(rps[1].used_by_curr_pic_s0_flag, 0b011);
    assert_eq!(rps[1].flags.inter_ref_pic_set_prediction_flag(), 1);
    assert_eq!(rps[1].flags.delta_rps_sign(), 1);
    assert_eq!(rps[1].use_delta_flag, 0b1111);
    assert_eq!(rps[1].used_by_curr_pic_flag, 0b1101);
    // SAFETY: as above.
    let lt = unsafe { &*raw.pLongTermRefPicsSps };
    assert_eq!(lt.lt_ref_pic_poc_lsb_sps[..2], [5, 9]);
    assert_eq!(lt.used_by_curr_pic_lt_sps_flag, 0b01);

    let mut w = BitWriter::new();
    w.ue(0)
        .ue(0)
        .flag(false)
        .flag(false)
        .u(3, 0)
        .flag(false)
        .flag(false);
    w.ue(0).ue(0).se(0).flag(false).flag(false).flag(false);
    w.se(0)
        .se(0)
        .flag(false)
        .flag(false)
        .flag(false)
        .flag(false);
    w.flag(false)
        .flag(false)
        .flag(false)
        .flag(false)
        .flag(false)
        .flag(false);
    w.ue(0).flag(false).flag(false);
    let pps = nal(&[0x44, 0x01], &w.finish_rbsp());
    assert_eq!(sets.parse_nal(&pps, None), Ok(h265::Unit::Pps(0)));

    // A TRAIL_R P slice with its own RPS predicted from set 1 (deltaRps
    // = +2, all five entries used) and three long-term pictures.
    let mut w = BitWriter::new();
    w.flag(true).ue(0).ue(1).u(8, 7); // first, pps, P, POC lsb 7
    w.flag(false); // short_term_ref_pic_set_sps_flag
    let rps_start = w.len();
    w.flag(true).ue(0).flag(false).ue(1); // inter, delta_idx 0, +, 2
    for _ in 0..5 {
        w.flag(true);
    }
    let rps_bits = w.len() - rps_start;
    w.ue(1).ue(2); // num_long_term_sps, num_long_term_pics
    w.u(1, 1).flag(true).ue(2); // lt_idx_sps 1, msb present, cycle 2
    w.u(8, 200).flag(true).flag(true).ue(3);
    w.u(8, 100).flag(false).flag(true).ue(4);
    w.flag(false); // num_ref_idx_active_override_flag
    w.ue(0).se(0); // five_minus_max_num_merge_cand, slice_qp_delta
    w.u(1, 1);
    let mut rbsp = w.finish();
    rbsp.extend([0xAA, 0x55]);
    let slice = nal(&[0x02, 0x01], &rbsp);
    let h265::Unit::Slice(h) = sets.parse_nal(&slice, None).unwrap() else {
        panic!("a slice");
    };
    assert_eq!(h.slice_type, 1);
    assert_eq!(h.slice_pic_order_cnt_lsb, 7);
    assert_eq!(h.st_rps_bits as usize, rps_bits);
    assert_eq!(h.num_delta_pocs_of_ref_rps_idx, 4);
    // 7-61 over set 1 (S0 −1, −2, −4; S1 +1) with deltaRps = +2: only
    // −4 + 2 = −2 stays negative. 7-62: S0[0] + 2 = 1, deltaRps 2
    // (j = 4), S1[0] + 2 = 3.
    let rps = h.short_term_rps(&s).unwrap();
    assert_eq!(rps.delta_poc_s0, vec![-2]);
    assert_eq!(rps.delta_poc_s1, vec![1, 2, 3]);
    assert_eq!(rps.used_by_curr_pic_s1, vec![true, true, true]);
    // 7-52: entry 1 starts the slice's own pictures, entry 2 accumulates.
    let lt: Vec<_> = h
        .long_term_pictures
        .iter()
        .map(|p| {
            (
                p.poc_lsb_lt,
                p.used_by_curr_pic_lt,
                p.delta_poc_msb_cycle_lt,
            )
        })
        .collect();
    assert_eq!(lt, vec![(9, false, 2), (200, true, 3), (100, false, 7)]);
}

#[test]
fn av1_reduced_still_picture_with_tile_group() {
    let mut seq = BitWriter::new();
    seq.u(3, 0).flag(true).flag(true).u(5, 0); // profile, still, reduced, level
    seq.u(4, 5).u(4, 5).u(6, 63).u(6, 63); // 64×64
    seq.flag(false).flag(false).flag(false); // 128 SB, filter intra, edge
    seq.flag(false).flag(false).flag(false); // superres, CDEF, restoration
    seq.flag(false).flag(false).flag(false).flag(false).u(2, 0); // color_config
    seq.flag(false); // separate_uv_delta_q
    seq.flag(false); // film grain
    let seq = seq.finish_rbsp();
    let mut fh = BitWriter::new();
    fh.flag(true).flag(false); // disable_cdf_update, screen content off
    fh.flag(false); // render_and_frame_size_different
    fh.flag(true); // uniform_tile_spacing_flag
    fh.u(8, 0).flag(false).flag(false).flag(false).flag(false); // lossless
    fh.flag(false); // segmentation_enabled
    fh.flag(false); // reduced_tx_set
    let fh = fh.finish_rbsp();
    let mut data = vec![0x12, 0x00]; // temporal delimiter
    data.push(0x0A); // sequence header
    data.push(seq.len() as u8);
    data.extend(&seq);
    data.push(0x1A); // frame header
    data.push(fh.len() as u8);
    data.extend(&fh);
    let tile_offset = data.len() + 2;
    data.extend([0x22, 3, 0xDE, 0xAD, 0xBE]); // tile group: one tile
    let mut parser = Parser::new();
    let unit = parser.parse_temporal_unit(&data, None).unwrap();
    assert!(unit.new_sequence_header);
    let s = parser.sequence_header().unwrap();
    assert!(s.reduced_still_picture_header);
    assert_eq!((s.max_frame_width, s.max_frame_height), (64, 64));
    assert_eq!(unit.frames.len(), 1);
    let f = &unit.frames[0];
    assert_eq!(f.header.frame_type, FrameType::Key);
    assert!(f.header.show_frame && f.header.frame_is_intra);
    assert_eq!(f.header.refresh_frame_flags, 0xFF);
    assert_eq!((f.header.frame_width, f.header.frame_height), (64, 64));
    assert_eq!(f.header.tile_count, 1);
    let tile = f.tile_groups[0].tiles[0];
    assert_eq!((tile.offset, tile.size), (tile_offset, 3));
    assert_eq!(f.end, data.len());
    let std = f.header.to_std(s);
    let raw = std.raw();
    // CodedLossless: ONLY_4X4 and no loop filter.
    assert_eq!(raw.TxMode, 0);
    assert_eq!(raw.flags.disable_frame_end_update_cdf(), 1);
    // The same temporal unit again does not repeat the sequence header.
    let again = parser.parse_temporal_unit(&data, None).unwrap();
    assert!(!again.new_sequence_header);
}
