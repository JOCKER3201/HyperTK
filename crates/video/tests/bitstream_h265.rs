// HyperTK, no upstream counterpart: H.265 parser tests (owner:
// video-bitstream). Streams are made by ffmpeg (libx265) at test time;
// every parsed syntax element is compared with ffmpeg's `trace_headers` of
// the same stream, derived values (visible size, DPB sizes, RPS lists, the
// bits of a slice's st_ref_pic_set) with the equations and descriptors of
// ITU-T H.265 (09/2023) evaluated here on the traced elements, and the std
// structures' fields with the traced values.

mod bitstream_support;
mod support;

use bitstream_support as bs;
use hypertk_video::bitstream::h265::{
    HevcConfig, ParameterSets, SeiMessage, SliceSegmentHeader, Unit, sei_hdr_metadata,
};
use hypertk_video::bitstream::{Trace, length_prefixed};
use hypertk_video::types::{ColorPrimaries, TransferCharacteristics};
use support::{Container, Encoder, Hdr, Spec, TraceUnit};

struct Parsed {
    sets: ParameterSets,
    sei: Vec<SeiMessage>,
    slices: Vec<SliceSegmentHeader>,
    vps_trace: Vec<(String, i64)>,
    sps_trace: Vec<(String, i64)>,
    pps_trace: Vec<(String, i64)>,
    slice_traces: Vec<Vec<(String, i64)>>,
}

fn unit_fields(units: &[TraceUnit], title: &str) -> Vec<(String, i64)> {
    units
        .iter()
        .find(|u| u.title == title)
        .map(|u| u.fields.clone())
        .unwrap_or_default()
}

fn parse_and_compare(spec: &Spec) -> Option<Parsed> {
    let path = bs::encode_or_skip(spec)?;
    let data = bs::stream_data(&path).expect("ffprobe data");
    let groups = bs::trace_groups(&path).expect("trace_headers");
    assert_eq!(groups.packets.len(), data.packets.len());
    let config = HevcConfig::parse(&data.extradata).expect("hvcC");
    let mut sets = ParameterSets::new();
    let mut sei = Vec::new();
    let mut trace = Trace::new();
    for array in &config.arrays {
        for nal in &array.nal_units {
            if let Unit::Sei(messages) = sets
                .parse_nal(nal, Some(&mut trace))
                .expect("hvcC NAL unit")
            {
                sei.extend(messages);
            }
        }
    }
    bs::compare(
        &format!("{} extradata", spec.file_name()),
        &bs::filtered(&trace.elements),
        &bs::kept(&groups.extradata, bs::H265_TITLES),
    )
    .unwrap();
    let mut parsed = Parsed {
        sets,
        sei,
        slices: Vec::new(),
        vps_trace: unit_fields(&groups.extradata, "Video Parameter Set"),
        sps_trace: unit_fields(&groups.extradata, "Sequence Parameter Set"),
        pps_trace: unit_fields(&groups.extradata, "Picture Parameter Set"),
        slice_traces: Vec::new(),
    };
    for (index, (packet, units)) in data.packets.iter().zip(&groups.packets).enumerate() {
        let mut trace = Trace::new();
        for nal in length_prefixed(packet, config.length_size) {
            let nal = nal.expect("NAL unit length");
            let mark = trace.elements.len();
            match parsed.sets.parse_nal(nal, Some(&mut trace)) {
                Ok(Unit::Slice(slice)) => {
                    parsed.slices.push(slice);
                    parsed.slice_traces.push(trace.elements[mark..].to_vec());
                }
                Ok(Unit::Sei(messages)) => parsed.sei.extend(messages),
                Ok(_) => {}
                Err(e) => panic!("{} packet {index}: {e}", spec.file_name()),
            }
        }
        bs::compare(
            &format!("{} packet {index}", spec.file_name()),
            &bs::filtered(&trace.elements),
            &bs::kept(units, bs::H265_TITLES),
        )
        .unwrap();
    }
    Some(parsed)
}

/// The length of the exp-Golomb code of `v` (9.2).
fn ue_bits(v: i64) -> u32 {
    let n = (v + 1) as u64;
    2 * (63 - n.leading_zeros()) + 1
}

fn check_sps(parsed: &Parsed, spec: &Spec) {
    let t = &parsed.sps_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let sps = parsed
        .sets
        .sps(get("sps_seq_parameter_set_id") as u8)
        .expect("stored SPS");
    let (w, h) = (
        get("pic_width_in_luma_samples"),
        get("pic_height_in_luma_samples"),
    );
    // Table 6-1 and 7.4.3.2.1: the conformance window in chroma units.
    let (sx, sy) = match get("chroma_format_idc") {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let vw = w - sx * (get("conf_win_left_offset") + get("conf_win_right_offset"));
    let vh = h - sy * (get("conf_win_top_offset") + get("conf_win_bottom_offset"));
    let rect = sps.visible_rect();
    assert_eq!((rect.2, rect.3), (vw as u32, vh as u32));
    assert_eq!((rect.2, rect.3), (spec.width, spec.height));
    let top = get("sps_max_sub_layers_minus1");
    let buffering = bs::last(t, &format!("sps_max_dec_pic_buffering_minus1[{top}]")).unwrap() + 1;
    assert_eq!(i64::from(sps.max_dec_pic_buffering()), buffering);
    let reorder = bs::last(t, &format!("sps_max_num_reorder_pics[{top}]")).unwrap();
    assert_eq!(i64::from(sps.max_num_reorder_pics()), reorder);
    let latency = bs::last(t, &format!("sps_max_latency_increase_plus1[{top}]")).unwrap();
    assert_eq!(
        sps.max_latency_pictures().map(i64::from),
        (latency != 0).then(|| reorder + latency - 1)
    );
    // The std structure.
    let std = sps.to_std();
    let raw = std.raw();
    assert_eq!(i64::from(raw.pic_width_in_luma_samples), w);
    assert_eq!(i64::from(raw.pic_height_in_luma_samples), h);
    assert_eq!(i64::from(raw.chroma_format_idc), get("chroma_format_idc"));
    assert_eq!(
        i64::from(raw.bit_depth_luma_minus8),
        get("bit_depth_luma_minus8")
    );
    assert_eq!(
        i64::from(raw.log2_max_pic_order_cnt_lsb_minus4),
        get("log2_max_pic_order_cnt_lsb_minus4")
    );
    for name in [
        "log2_min_luma_coding_block_size_minus3",
        "log2_diff_max_min_luma_coding_block_size",
        "log2_min_luma_transform_block_size_minus2",
        "log2_diff_max_min_luma_transform_block_size",
        "max_transform_hierarchy_depth_inter",
        "max_transform_hierarchy_depth_intra",
        "num_short_term_ref_pic_sets",
    ] {
        let value = match name {
            "log2_min_luma_coding_block_size_minus3" => raw.log2_min_luma_coding_block_size_minus3,
            "log2_diff_max_min_luma_coding_block_size" => {
                raw.log2_diff_max_min_luma_coding_block_size
            }
            "log2_min_luma_transform_block_size_minus2" => {
                raw.log2_min_luma_transform_block_size_minus2
            }
            "log2_diff_max_min_luma_transform_block_size" => {
                raw.log2_diff_max_min_luma_transform_block_size
            }
            "max_transform_hierarchy_depth_inter" => raw.max_transform_hierarchy_depth_inter,
            "max_transform_hierarchy_depth_intra" => raw.max_transform_hierarchy_depth_intra,
            _ => raw.num_short_term_ref_pic_sets,
        };
        assert_eq!(i64::from(value), get(name), "{name}");
    }
    let f = &raw.flags;
    assert_eq!(i64::from(f.amp_enabled_flag()), get("amp_enabled_flag"));
    assert_eq!(
        i64::from(f.sample_adaptive_offset_enabled_flag()),
        get("sample_adaptive_offset_enabled_flag")
    );
    assert_eq!(
        i64::from(f.scaling_list_enabled_flag()),
        get("scaling_list_enabled_flag")
    );
    assert_eq!(
        i64::from(f.sps_temporal_mvp_enabled_flag()),
        get("sps_temporal_mvp_enabled_flag")
    );
    assert_eq!(
        i64::from(f.strong_intra_smoothing_enabled_flag()),
        get("strong_intra_smoothing_enabled_flag")
    );
    assert_eq!(
        i64::from(f.vui_parameters_present_flag()),
        get("vui_parameters_present_flag")
    );
    // SAFETY: the pointers point into `std`, alive here.
    let ptl = unsafe { &*raw.pProfileTierLevel };
    assert_eq!(
        i64::from(ptl.general_profile_idc),
        get("general_profile_idc")
    );
    assert_eq!(
        i64::from(ptl.flags.general_tier_flag()),
        get("general_tier_flag")
    );
    // SAFETY: as above.
    let dpb = unsafe { &*raw.pDecPicBufMgr };
    assert_eq!(
        i64::from(dpb.max_dec_pic_buffering_minus1[top as usize]),
        buffering - 1
    );
    assert_eq!(i64::from(dpb.max_num_reorder_pics[top as usize]), reorder);
    if get("scaling_list_enabled_flag") == 1 {
        assert!(!raw.pScalingLists.is_null());
    }
    if get("vui_parameters_present_flag") == 1 {
        // SAFETY: as above.
        let vui = unsafe { &*raw.pSequenceParameterSetVui };
        assert_eq!(
            i64::from(vui.colour_primaries),
            bs::first(t, "colour_primaries").unwrap_or(2)
        );
        assert_eq!(
            i64::from(vui.matrix_coeffs),
            bs::first(t, "matrix_coefficients").unwrap_or(2)
        );
        assert_eq!(i64::from(vui.vui_time_scale), get("vui_time_scale"));
        assert_eq!(
            i64::from(vui.video_format),
            bs::first(t, "video_format").unwrap_or(5)
        );
        if get("vui_hrd_parameters_present_flag") == 1 {
            // SAFETY: as above.
            let hrd = unsafe { &*vui.pHrdParameters };
            assert_eq!(i64::from(hrd.bit_rate_scale), get("bit_rate_scale"));
            assert_eq!(
                i64::from(hrd.au_cpb_removal_delay_length_minus1),
                get("au_cpb_removal_delay_length_minus1")
            );
            assert_eq!(i64::from(hrd.cpb_cnt_minus1[0]), get("cpb_cnt_minus1[0]"));
            assert_eq!(
                i64::from(hrd.flags.nal_hrd_parameters_present_flag()),
                get("nal_hrd_parameters_present_flag")
            );
            if get("nal_hrd_parameters_present_flag") == 1 {
                // SAFETY: as above.
                let sub = unsafe { &*hrd.pSubLayerHrdParametersNal };
                assert_eq!(
                    i64::from(sub.bit_rate_value_minus1[0]),
                    get("bit_rate_value_minus1[0]")
                );
            }
        }
    }
    let copy = std.clone();
    drop(std);
    // SAFETY: the clone's pointers point into the clone.
    let ptl = unsafe { &*copy.raw().pProfileTierLevel };
    assert_eq!(
        i64::from(ptl.general_profile_idc),
        get("general_profile_idc")
    );
}

fn check_pps_vps(parsed: &Parsed) {
    let t = &parsed.pps_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let pps = parsed
        .sets
        .pps(get("pps_pic_parameter_set_id") as u8)
        .unwrap();
    let sps = parsed.sets.sps(pps.pps_seq_parameter_set_id).unwrap();
    let std = pps.to_std(sps);
    let raw = std.raw();
    assert_eq!(i64::from(raw.init_qp_minus26), get("init_qp_minus26"));
    assert_eq!(
        i64::from(raw.diff_cu_qp_delta_depth),
        get("diff_cu_qp_delta_depth")
    );
    assert_eq!(i64::from(raw.pps_cb_qp_offset), get("pps_cb_qp_offset"));
    assert_eq!(
        i64::from(raw.num_ref_idx_l0_default_active_minus1),
        get("num_ref_idx_l0_default_active_minus1")
    );
    assert_eq!(
        i64::from(raw.log2_parallel_merge_level_minus2),
        get("log2_parallel_merge_level_minus2")
    );
    assert_eq!(
        i64::from(raw.sps_video_parameter_set_id),
        i64::from(sps.sps_video_parameter_set_id)
    );
    let f = &raw.flags;
    assert_eq!(
        i64::from(f.sign_data_hiding_enabled_flag()),
        get("sign_data_hiding_enabled_flag")
    );
    assert_eq!(
        i64::from(f.cu_qp_delta_enabled_flag()),
        get("cu_qp_delta_enabled_flag")
    );
    assert_eq!(i64::from(f.weighted_pred_flag()), get("weighted_pred_flag"));
    assert_eq!(
        i64::from(f.entropy_coding_sync_enabled_flag()),
        get("entropy_coding_sync_enabled_flag")
    );
    assert_eq!(
        i64::from(f.pps_loop_filter_across_slices_enabled_flag()),
        get("pps_loop_filter_across_slices_enabled_flag")
    );
    let t = &parsed.vps_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let vps = parsed
        .sets
        .vps(get("vps_video_parameter_set_id") as u8)
        .unwrap();
    let std = vps.to_std();
    let raw = std.raw();
    assert_eq!(
        i64::from(raw.vps_max_sub_layers_minus1),
        get("vps_max_sub_layers_minus1")
    );
    assert_eq!(
        i64::from(raw.flags.vps_temporal_id_nesting_flag()),
        get("vps_temporal_id_nesting_flag")
    );
    // SAFETY: points into `std`.
    let dpb = unsafe { &*raw.pDecPicBufMgr };
    assert_eq!(
        i64::from(dpb.max_dec_pic_buffering_minus1[0]),
        get("vps_max_dec_pic_buffering_minus1[0]")
    );
    // SAFETY: points into `std`.
    let ptl = unsafe { &*raw.pProfileTierLevel };
    assert_eq!(
        i64::from(ptl.general_profile_idc),
        get("general_profile_idc")
    );
}

/// The RPS elements of a slice's own `st_ref_pic_set`.
const RPS_NAMES: &[&str] = &[
    "inter_ref_pic_set_prediction_flag",
    "delta_idx_minus1",
    "delta_rps_sign",
    "abs_delta_rps_minus1",
    "used_by_curr_pic_flag",
    "use_delta_flag",
    "num_negative_pics",
    "num_positive_pics",
    "delta_poc_s0_minus1",
    "used_by_curr_pic_s0_flag",
    "delta_poc_s1_minus1",
    "used_by_curr_pic_s1_flag",
];

fn check_slices(parsed: &Parsed) {
    assert!(!parsed.slices.is_empty());
    for (slice, t) in parsed.slices.iter().zip(&parsed.slice_traces) {
        let get = |name: &str| bs::first(t, name).unwrap_or(0);
        assert_eq!(i64::from(slice.nal.nal_unit_type), get("nal_unit_type"));
        assert_eq!(
            i64::from(slice.first_slice_segment_in_pic_flag),
            get("first_slice_segment_in_pic_flag")
        );
        assert_eq!(
            i64::from(slice.slice_segment_address),
            get("slice_segment_address")
        );
        assert_eq!(i64::from(slice.slice_type), get("slice_type"));
        assert_eq!(
            i64::from(slice.slice_pic_order_cnt_lsb),
            get("slice_pic_order_cnt_lsb")
        );
        assert_eq!(
            i64::from(slice.slice_temporal_mvp_enabled_flag),
            get("slice_temporal_mvp_enabled_flag")
        );
        let sps = parsed.sets.sps(slice.seq_parameter_set_id).unwrap();
        if slice.nal.is_idr() {
            assert!(slice.short_term_rps(sps).is_none());
            continue;
        }
        if get("short_term_ref_pic_set_sps_flag") == 1 {
            assert_eq!(slice.st_rps_bits, 0);
            continue;
        }
        // 7-67 to 7-70 on the traced explicit RPS.
        let rps = slice.short_term_rps(sps).expect("the slice's RPS");
        if get("inter_ref_pic_set_prediction_flag") == 0 {
            let n0 = get("num_negative_pics");
            let n1 = get("num_positive_pics");
            let mut traced_s0 = Vec::new();
            let mut traced_s1 = Vec::new();
            for i in 0..n0 {
                traced_s0.push(
                    bs::first(t, &format!("delta_poc_s0_minus1[{i}]")).expect("traced delta"),
                );
            }
            for i in 0..n1 {
                traced_s1.push(
                    bs::first(t, &format!("delta_poc_s1_minus1[{i}]")).expect("traced delta"),
                );
            }
            let mut poc = 0;
            let expect_s0: Vec<i32> = traced_s0
                .iter()
                .map(|d| {
                    poc -= d + 1;
                    poc as i32
                })
                .collect();
            poc = 0;
            let expect_s1: Vec<i32> = traced_s1
                .iter()
                .map(|d| {
                    poc += d + 1;
                    poc as i32
                })
                .collect();
            assert_eq!(rps.delta_poc_s0, expect_s0);
            assert_eq!(rps.delta_poc_s1, expect_s1);
            let used_s0: Vec<bool> = (0..n0)
                .map(|i| bs::first(t, &format!("used_by_curr_pic_s0_flag[{i}]")) == Some(1))
                .collect();
            assert_eq!(rps.used_by_curr_pic_s0, used_s0);
        }
        // NumBitsForSTRefPicSetInSlice from the descriptors: u(1) flags,
        // ue(v) codes.
        let start = t
            .iter()
            .position(|(n, _)| n == "short_term_ref_pic_set_sps_flag")
            .unwrap();
        let bits: u32 = t[start + 1..]
            .iter()
            .take_while(|(n, _)| {
                let base = n.split('[').next().unwrap_or(n);
                RPS_NAMES.contains(&base)
            })
            .map(|(n, v)| {
                let base = n.split('[').next().unwrap_or(n);
                if base.ends_with("_flag") || base == "delta_rps_sign" {
                    1
                } else {
                    ue_bits(*v)
                }
            })
            .sum();
        assert_eq!(slice.st_rps_bits, bits, "NumBitsForSTRefPicSetInSlice");
    }
}

fn full_check(spec: &Spec) -> Option<Parsed> {
    let parsed = parse_and_compare(spec)?;
    check_sps(&parsed, spec);
    check_pps_vps(&parsed);
    check_slices(&parsed);
    Some(parsed)
}

#[test]
fn h265_8bit_b_frames_mp4() {
    let spec = Spec::new(Encoder::X265, Container::Mp4);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert_eq!(parsed.slices.len(), 12);
    let sps = parsed.sets.sps(0).unwrap();
    assert_eq!(sps.format().bit_depth, 8);
    assert!(parsed.slices.iter().any(|s| s.slice_type == 0));
}

#[test]
fn h265_8bit_without_b_frames_matroska() {
    let spec = Spec::new(Encoder::X265, Container::Matroska).no_b_frames();
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.slices.iter().all(|s| s.slice_type != 0));
}

#[test]
fn h265_main10_hdr10() {
    let spec = Spec::new(Encoder::X265, Container::Mp4).hdr(Hdr::Pq);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let sps = parsed.sets.sps(0).unwrap();
    assert_eq!(sps.general_profile_idc, 2);
    assert_eq!(sps.bit_depth_luma, 10);
    let color = sps.color();
    assert_eq!(color.primaries, ColorPrimaries::Bt2020);
    assert_eq!(color.transfer, TransferCharacteristics::Pq);
    let hdr = sei_hdr_metadata(&parsed.sei);
    let (x, y, white, max, min) = support::PQ_MASTERING_SEI;
    let m = hdr.mastering.expect("mastering display SEI");
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let expect = [(x[2], y[2]), (x[0], y[0]), (x[1], y[1])];
    for (got, want) in m.primaries.iter().zip(expect) {
        assert!(close(got.0, f64::from(want.0) * 0.00002));
        assert!(close(got.1, f64::from(want.1) * 0.00002));
    }
    assert!(close(m.white_point.0, f64::from(white.0) * 0.00002));
    assert!(close(m.white_point.1, f64::from(white.1) * 0.00002));
    assert!(close(m.max_luminance, f64::from(max) * 0.0001));
    assert!(close(m.min_luminance, f64::from(min) * 0.0001));
    let cll = hdr.content_light.expect("content light level SEI");
    assert_eq!((cll.max_cll, cll.max_fall), support::PQ_CONTENT_LIGHT);
}

#[test]
fn h265_hlg_10bit_matroska() {
    let spec = Spec::new(Encoder::X265, Container::Matroska).hdr(Hdr::Hlg);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert_eq!(
        parsed.sets.sps(0).unwrap().color().transfer,
        TransferCharacteristics::Hlg
    );
}

#[test]
fn h265_default_scaling_hrd_and_slices() {
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .arg("-x265-params")
        .arg("log-level=error:bframes=3:scaling-list=default:hrd=1:vbv-maxrate=800:vbv-bufsize=800:slices=2")
        .arg("-b:v")
        .arg("500k");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.slices.iter().any(|s| s.slice_segment_address > 0));
}

#[test]
fn h265_explicit_scaling_lists() {
    // An HM-format scaling list file with values that are not the
    // defaults, so scaling_list_data() is coded in the SPS.
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-video-media");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("bitstream-hevc-scaling.txt");
    let mut seed = 11u32;
    let mut value = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        8 + (seed >> 16) % 50
    };
    let mut text = String::new();
    for size in ["4X4", "8X8", "16X16", "32X32"] {
        let count = if size == "4X4" { 16 } else { 64 };
        for kind in ["INTRA", "INTER"] {
            let comps: &[&str] = if size == "32X32" {
                &["LUMA"]
            } else {
                &["LUMA", "CHROMAU", "CHROMAV"]
            };
            for comp in comps {
                let list: Vec<String> = (0..count).map(|_| value().to_string()).collect();
                text.push_str(&format!("{kind}{size}_{comp} =\n{}\n", list.join(",")));
                if size == "16X16" || size == "32X32" {
                    text.push_str(&format!("{kind}{size}_{comp}_DC =\n{}\n", value()));
                }
            }
        }
    }
    std::fs::write(&file, text).unwrap();
    let spec = Spec::new(Encoder::X265, Container::Mp4)
        .arg("-x265-params")
        .arg(&format!(
            "log-level=error:bframes=3:scaling-list={}",
            file.display()
        ));
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let t = &parsed.sps_trace;
    if bs::first(t, "sps_scaling_list_data_present_flag") != Some(1) {
        support::skip("libx265 did not write explicit scaling lists");
        return;
    }
    // ScalingList[1][0] from the traced coefficients (7.4.5).
    let sps = parsed.sets.sps(0).unwrap();
    let std = sps.to_std();
    // SAFETY: points into `std`.
    let lists = unsafe { &*std.raw().pScalingLists };
    if bs::first(t, "scaling_list_pred_mode_flag[1][0]") == Some(1) {
        let mut next = 8i64;
        let mut expected = [0u8; 64];
        for (i, slot) in expected.iter_mut().enumerate() {
            let delta = bs::first(t, &format!("scaling_list_delta_coeff[1][0][{i}]"))
                .expect("traced coefficient");
            next = (next + delta + 256) % 256;
            *slot = next as u8;
        }
        assert_eq!(lists.ScalingList8x8[0], expected);
    }
}

#[test]
fn h265_open_gop_cra_rasl_in_band_parameter_sets() {
    let spec = Spec::new(Encoder::X265, Container::Matroska)
        .frames(30)
        .gop(10)
        .arg("-x265-params")
        .arg("log-level=error:bframes=3:keyint=10:open-gop=1:aud=1:repeat-headers=1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.slices.iter().any(|s| s.nal.is_cra()));
    assert!(parsed.slices.iter().any(|s| s.nal.is_rasl()));
}
