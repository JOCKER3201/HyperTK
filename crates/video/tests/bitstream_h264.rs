// HyperTK, no upstream counterpart: H.264 parser tests (owner:
// video-bitstream). Streams are made by ffmpeg (libx264) at test time;
// every parsed syntax element is compared with ffmpeg's `trace_headers` of
// the same stream, derived values with the equations of ITU-T H.264
// (08/2021) evaluated here on the traced elements, and the std
// structures' fields with the traced values.

mod bitstream_support;
mod support;

use bitstream_support as bs;
use hypertk_video::bitstream::h264::{
    AvcConfig, Mmco, ParameterSets, SeiMessage, SliceHeader, Unit, sei_hdr_metadata,
};
use hypertk_video::bitstream::{Trace, length_prefixed};
use hypertk_video::types::{ColorPrimaries, TransferCharacteristics};
use support::{Container, Encoder, Hdr, Spec, TraceUnit};

/// What a stream parsed into.
struct Parsed {
    config: AvcConfig,
    sets: ParameterSets,
    sei: Vec<SeiMessage>,
    slices: Vec<SliceHeader>,
    /// The traced SPS of the configuration.
    sps_trace: Vec<(String, i64)>,
    /// The traced PPS of the configuration.
    pps_trace: Vec<(String, i64)>,
    /// Each slice's traced elements.
    slice_traces: Vec<Vec<(String, i64)>>,
}

/// The elements of the first unit titled `title`.
fn unit_fields(units: &[TraceUnit], title: &str) -> Vec<(String, i64)> {
    units
        .iter()
        .find(|u| u.title == title)
        .map(|u| u.fields.clone())
        .unwrap_or_default()
}

/// Encodes `spec`, parses the configuration and every packet with a trace,
/// and compares each packet's elements with `trace_headers`.
fn parse_and_compare(spec: &Spec) -> Option<Parsed> {
    let path = bs::encode_or_skip(spec)?;
    let data = bs::stream_data(&path).expect("ffprobe data");
    let groups = bs::trace_groups(&path).expect("trace_headers");
    assert_eq!(
        groups.packets.len(),
        data.packets.len(),
        "packets in the trace and in ffprobe's dump"
    );
    let config = AvcConfig::parse(&data.extradata).expect("avcC");
    let mut sets = ParameterSets::new();
    let mut trace = Trace::new();
    for nal in config.sps.iter().chain(&config.pps) {
        sets.parse_nal(nal, Some(&mut trace))
            .expect("configuration NAL unit");
    }
    bs::compare(
        &format!("{} extradata", spec.file_name()),
        &bs::filtered(&trace.elements),
        &bs::kept(&groups.extradata, bs::H264_TITLES),
    )
    .unwrap();
    let mut parsed = Parsed {
        config,
        sets,
        sei: Vec::new(),
        slices: Vec::new(),
        sps_trace: unit_fields(&groups.extradata, "Sequence Parameter Set"),
        pps_trace: unit_fields(&groups.extradata, "Picture Parameter Set"),
        slice_traces: Vec::new(),
    };
    for (index, (packet, units)) in data.packets.iter().zip(&groups.packets).enumerate() {
        let mut trace = Trace::new();
        for nal in length_prefixed(packet, parsed.config.length_size) {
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
            &bs::kept(units, bs::H264_TITLES),
        )
        .unwrap();
    }
    Some(parsed)
}

/// Table A-1 `MaxDpbMbs` (restated here from the specification).
fn max_dpb_mbs(level_idc: i64) -> i64 {
    match level_idc {
        9 | 10 => 396,
        11 => 900,
        12 | 13 | 20 => 2376,
        21 => 4752,
        22 | 30 => 8100,
        31 => 18000,
        32 => 20480,
        40 | 41 => 32768,
        42 => 34816,
        50 => 110_400,
        51 | 52 => 184_320,
        _ => 696_320,
    }
}

/// Checks the SPS's derived values and std structure against its traced
/// elements and ffprobe's size.
fn check_sps(parsed: &Parsed, path_spec: &Spec) {
    let t = &parsed.sps_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let id = get("seq_parameter_set_id") as u8;
    let sps = parsed.sets.sps(id).expect("stored SPS");
    // 7-13 to 7-22: coded size and cropping.
    let frame_mbs_only = get("frame_mbs_only_flag");
    let width = (get("pic_width_in_mbs_minus1") + 1) * 16;
    let height = (2 - frame_mbs_only) * (get("pic_height_in_map_units_minus1") + 1) * 16;
    assert_eq!(sps.coded_size(), (width as u32, height as u32));
    let chroma = bs::first(t, "chroma_format_idc").unwrap_or(1);
    let (ux, uy) = match chroma {
        0 => (1, 2 - frame_mbs_only),
        1 => (2, 2 * (2 - frame_mbs_only)),
        2 => (2, 2 - frame_mbs_only),
        _ => (1, 2 - frame_mbs_only),
    };
    let crop = |name: &str| bs::first(t, name).unwrap_or(0);
    let visible_w = width - ux * (crop("frame_crop_left_offset") + crop("frame_crop_right_offset"));
    let visible_h =
        height - uy * (crop("frame_crop_top_offset") + crop("frame_crop_bottom_offset"));
    let rect = sps.visible_rect();
    assert_eq!(
        (rect.2, rect.3),
        (visible_w as u32, visible_h as u32),
        "visible size"
    );
    assert_eq!((rect.2, rect.3), (path_spec.width, path_spec.height));
    // max_dpb_frames: max_dec_frame_buffering, or A.3.1 item h.
    let expected_dpb = match bs::first(t, "max_dec_frame_buffering") {
        Some(n) => n,
        None => (max_dpb_mbs(get("level_idc")) / ((width / 16) * (height / 16))).min(16),
    }
    .max(get("max_num_ref_frames"));
    assert_eq!(
        i64::from(sps.max_dpb_frames()),
        expected_dpb,
        "max_dpb_frames"
    );
    if let Some(n) = bs::first(t, "max_num_reorder_frames") {
        assert_eq!(i64::from(sps.num_reorder_frames()), n);
    }
    // The std structure.
    let std = sps.to_std();
    let raw = std.raw();
    assert_eq!(i64::from(raw.profile_idc), get("profile_idc"));
    assert_eq!(
        i64::from(raw.seq_parameter_set_id),
        get("seq_parameter_set_id")
    );
    assert_eq!(
        i64::from(raw.pic_width_in_mbs_minus1),
        get("pic_width_in_mbs_minus1")
    );
    assert_eq!(
        i64::from(raw.pic_height_in_map_units_minus1),
        get("pic_height_in_map_units_minus1")
    );
    assert_eq!(
        i64::from(raw.log2_max_frame_num_minus4),
        get("log2_max_frame_num_minus4")
    );
    assert_eq!(i64::from(raw.pic_order_cnt_type), get("pic_order_cnt_type"));
    assert_eq!(
        i64::from(raw.log2_max_pic_order_cnt_lsb_minus4),
        get("log2_max_pic_order_cnt_lsb_minus4")
    );
    assert_eq!(i64::from(raw.max_num_ref_frames), get("max_num_ref_frames"));
    assert_eq!(
        i64::from(raw.bit_depth_luma_minus8),
        get("bit_depth_luma_minus8")
    );
    assert_eq!(
        i64::from(raw.chroma_format_idc),
        bs::first(t, "chroma_format_idc").unwrap_or(1)
    );
    assert_eq!(i64::from(raw.flags.frame_mbs_only_flag()), frame_mbs_only);
    assert_eq!(
        i64::from(raw.flags.direct_8x8_inference_flag()),
        get("direct_8x8_inference_flag")
    );
    assert_eq!(
        i64::from(raw.flags.frame_cropping_flag()),
        get("frame_cropping_flag")
    );
    assert_eq!(
        i64::from(raw.flags.vui_parameters_present_flag()),
        get("vui_parameters_present_flag")
    );
    assert_eq!(
        i64::from(raw.flags.mb_adaptive_frame_field_flag()),
        get("mb_adaptive_frame_field_flag")
    );
    if get("vui_parameters_present_flag") == 1 {
        assert!(!raw.pSequenceParameterSetVui.is_null());
        // SAFETY: the pointer points into `std`, alive here.
        let vui = unsafe { &*raw.pSequenceParameterSetVui };
        assert_eq!(
            i64::from(vui.flags.timing_info_present_flag()),
            get("timing_info_present_flag")
        );
        assert_eq!(i64::from(vui.time_scale), get("time_scale"));
        assert_eq!(i64::from(vui.num_units_in_tick), get("num_units_in_tick"));
        assert_eq!(
            i64::from(vui.max_dec_frame_buffering),
            get("max_dec_frame_buffering")
        );
        assert_eq!(
            i64::from(vui.max_num_reorder_frames),
            get("max_num_reorder_frames")
        );
        assert_eq!(
            i64::from(vui.colour_primaries),
            bs::first(t, "colour_primaries").unwrap_or(2)
        );
        assert_eq!(
            i64::from(vui.flags.nal_hrd_parameters_present_flag()),
            get("nal_hrd_parameters_present_flag")
        );
        if get("nal_hrd_parameters_present_flag") == 1 {
            assert!(!vui.pHrdParameters.is_null());
            // SAFETY: as above.
            let hrd = unsafe { &*vui.pHrdParameters };
            assert_eq!(i64::from(hrd.cpb_cnt_minus1), get("cpb_cnt_minus1"));
            assert_eq!(i64::from(hrd.bit_rate_scale), get("bit_rate_scale"));
            assert_eq!(
                i64::from(hrd.bit_rate_value_minus1[0]),
                get("bit_rate_value_minus1[0]")
            );
            assert_eq!(
                i64::from(hrd.cpb_size_value_minus1[0]),
                get("cpb_size_value_minus1[0]")
            );
        }
    }
    // Moved and cloned owners keep valid pointers.
    let copies = [std.clone(), sps.to_std()];
    for copy in &copies {
        assert_eq!(
            copy.raw().pic_width_in_mbs_minus1,
            raw.pic_width_in_mbs_minus1
        );
    }
}

/// Checks the PPS's std structure against its traced elements.
fn check_pps(parsed: &Parsed) {
    let t = &parsed.pps_trace;
    let get = |name: &str| bs::first(t, name).unwrap_or(0);
    let pps = parsed
        .sets
        .pps(get("pic_parameter_set_id") as u8)
        .expect("stored PPS");
    let sps = parsed.sets.sps(pps.seq_parameter_set_id).expect("its SPS");
    let std = pps.to_std(sps);
    let raw = std.raw();
    assert_eq!(
        i64::from(raw.pic_parameter_set_id),
        get("pic_parameter_set_id")
    );
    assert_eq!(
        i64::from(raw.seq_parameter_set_id),
        get("seq_parameter_set_id")
    );
    assert_eq!(
        i64::from(raw.num_ref_idx_l0_default_active_minus1),
        get("num_ref_idx_l0_default_active_minus1")
    );
    assert_eq!(
        i64::from(raw.num_ref_idx_l1_default_active_minus1),
        get("num_ref_idx_l1_default_active_minus1")
    );
    assert_eq!(
        i64::from(raw.weighted_bipred_idc),
        get("weighted_bipred_idc")
    );
    assert_eq!(
        i64::from(raw.pic_init_qp_minus26),
        get("pic_init_qp_minus26")
    );
    assert_eq!(
        i64::from(raw.pic_init_qs_minus26),
        get("pic_init_qs_minus26")
    );
    assert_eq!(
        i64::from(raw.chroma_qp_index_offset),
        get("chroma_qp_index_offset")
    );
    assert_eq!(
        i64::from(raw.second_chroma_qp_index_offset),
        bs::first(t, "second_chroma_qp_index_offset").unwrap_or(get("chroma_qp_index_offset"))
    );
    assert_eq!(
        i64::from(raw.flags.entropy_coding_mode_flag()),
        get("entropy_coding_mode_flag")
    );
    assert_eq!(
        i64::from(raw.flags.weighted_pred_flag()),
        get("weighted_pred_flag")
    );
    assert_eq!(
        i64::from(raw.flags.transform_8x8_mode_flag()),
        get("transform_8x8_mode_flag")
    );
    assert_eq!(
        i64::from(raw.flags.deblocking_filter_control_present_flag()),
        get("deblocking_filter_control_present_flag")
    );
    assert_eq!(
        i64::from(raw.flags.constrained_intra_pred_flag()),
        get("constrained_intra_pred_flag")
    );
}

/// Checks each slice's public fields against its traced elements.
fn check_slices(parsed: &Parsed) {
    assert!(!parsed.slices.is_empty());
    for (slice, t) in parsed.slices.iter().zip(&parsed.slice_traces) {
        let get = |name: &str| bs::first(t, name).unwrap_or(0);
        assert_eq!(i64::from(slice.nal.nal_unit_type), get("nal_unit_type"));
        assert_eq!(i64::from(slice.nal.nal_ref_idc), get("nal_ref_idc"));
        assert_eq!(slice.is_idr(), get("nal_unit_type") == 5);
        assert_eq!(i64::from(slice.first_mb_in_slice), get("first_mb_in_slice"));
        assert_eq!(i64::from(slice.slice_type), get("slice_type"));
        assert_eq!(i64::from(slice.frame_num), get("frame_num"));
        assert_eq!(i64::from(slice.pic_order_cnt_lsb), get("pic_order_cnt_lsb"));
        assert_eq!(i64::from(slice.idr_pic_id), get("idr_pic_id"));
        assert_eq!(i64::from(slice.field_pic_flag), get("field_pic_flag"));
        assert_eq!(
            i64::from(slice.delta_pic_order_cnt_bottom),
            get("delta_pic_order_cnt_bottom")
        );
        let marking = &slice.dec_ref_pic_marking;
        assert_eq!(
            i64::from(marking.no_output_of_prior_pics_flag),
            get("no_output_of_prior_pics_flag")
        );
        assert_eq!(
            i64::from(marking.adaptive_ref_pic_marking_mode_flag),
            get("adaptive_ref_pic_marking_mode_flag")
        );
        let ops = bs::all(t, "memory_management_control_operation");
        let coded: Vec<i64> = ops.into_iter().filter(|&op| op != 0).collect();
        let parsed_ops: Vec<i64> = marking
            .operations
            .iter()
            .map(|op| match op {
                Mmco::ForgetShortTerm { .. } => 1,
                Mmco::ForgetLongTerm { .. } => 2,
                Mmco::ShortTermToLongTerm { .. } => 3,
                Mmco::MaxLongTermFrameIdx { .. } => 4,
                Mmco::ForgetAll => 5,
                Mmco::CurrentToLongTerm { .. } => 6,
            })
            .collect();
        assert_eq!(parsed_ops, coded);
        let diffs: Vec<i64> = marking
            .operations
            .iter()
            .filter_map(|op| match *op {
                Mmco::ForgetShortTerm {
                    difference_of_pic_nums_minus1,
                }
                | Mmco::ShortTermToLongTerm {
                    difference_of_pic_nums_minus1,
                    ..
                } => Some(i64::from(difference_of_pic_nums_minus1)),
                _ => None,
            })
            .collect();
        assert_eq!(diffs, bs::all(t, "difference_of_pic_nums_minus1"));
    }
}

fn full_check(spec: &Spec) -> Option<Parsed> {
    let parsed = parse_and_compare(spec)?;
    check_sps(&parsed, spec);
    check_pps(&parsed);
    check_slices(&parsed);
    Some(parsed)
}

#[test]
fn h264_8bit_b_frames_mp4() {
    let spec = Spec::new(Encoder::X264, Container::Mp4);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert_eq!(parsed.slices.len(), 12);
    let sps = parsed.sets.sps(0).unwrap();
    assert_eq!(sps.format().bit_depth, 8);
    assert!(!sps.format().interlaced);
    // B-frames: the reorder depth is the encoder's two B-frames.
    assert_eq!(sps.num_reorder_frames(), 2);
    assert!(parsed.slices.iter().any(|s| s.slice_type % 5 == 1));
}

#[test]
fn h264_8bit_without_b_frames_matroska() {
    let spec = Spec::new(Encoder::X264, Container::Matroska).no_b_frames();
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.slices.iter().all(|s| s.slice_type % 5 != 1));
    assert_eq!(parsed.sets.sps(0).unwrap().num_reorder_frames(), 0);
}

#[test]
fn h264_10bit_high10() {
    let spec = Spec::new(Encoder::X264, Container::Mp4).bits(10);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let sps = parsed.sets.sps(0).unwrap();
    assert_eq!(sps.profile_idc, 110);
    assert_eq!(sps.bit_depth_luma, 10);
    assert_eq!(sps.format().bit_depth, 10);
}

#[test]
fn h264_hdr10_sei() {
    let spec = Spec::new(Encoder::X264, Container::Mp4).hdr(Hdr::Pq);
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let color = parsed.sets.sps(0).unwrap().color();
    assert_eq!(color.primaries, ColorPrimaries::Bt2020);
    assert_eq!(color.transfer, TransferCharacteristics::Pq);
    let hdr = sei_hdr_metadata(&parsed.sei);
    let (x, y, white, max, min) = support::PQ_MASTERING_SEI;
    let mastering = hdr.mastering.expect("mastering display SEI");
    // The SEI codes green, blue, red: red is index 2, green 0, blue 1.
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let expect = [(x[2], y[2]), (x[0], y[0]), (x[1], y[1])];
    for (got, want) in mastering.primaries.iter().zip(expect) {
        assert!(close(got.0, f64::from(want.0) * 0.00002));
        assert!(close(got.1, f64::from(want.1) * 0.00002));
    }
    assert!(close(mastering.white_point.0, f64::from(white.0) * 0.00002));
    assert!(close(mastering.white_point.1, f64::from(white.1) * 0.00002));
    assert!(close(mastering.max_luminance, f64::from(max) * 0.0001));
    assert!(close(mastering.min_luminance, f64::from(min) * 0.0001));
    let cll = hdr.content_light.expect("content light level SEI");
    assert_eq!((cll.max_cll, cll.max_fall), support::PQ_CONTENT_LIGHT);
}

#[test]
fn h264_scaling_matrices_hrd_and_slices() {
    // A custom quantisation matrix file (x264's cqmfile format) with
    // values that are not the defaults, so delta_scale is coded.
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-video-media");
    std::fs::create_dir_all(&dir).unwrap();
    let cqm = dir.join("bitstream-cqm.txt");
    let mut text = String::new();
    let mut seed = 7u32;
    let mut value = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        4 + (seed >> 16) % 57
    };
    for name in [
        "INTRA4X4_LUMA",
        "INTRA4X4_CHROMAU",
        "INTRA4X4_CHROMAV",
        "INTER4X4_LUMA",
        "INTER4X4_CHROMAU",
        "INTER4X4_CHROMAV",
    ] {
        let list: Vec<String> = (0..16).map(|_| value().to_string()).collect();
        text.push_str(&format!("{name} =\n{}\n\n", list.join(",")));
    }
    for name in ["INTRA8X8_LUMA", "INTER8X8_LUMA"] {
        let list: Vec<String> = (0..64).map(|_| value().to_string()).collect();
        text.push_str(&format!("{name} =\n{}\n\n", list.join(",")));
    }
    std::fs::write(&cqm, text).unwrap();
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .arg("-x264-params")
        .arg(&format!(
            "cqmfile={}:nal-hrd=vbr:vbv-maxrate=800:vbv-bufsize=800:slices=3",
            cqm.display()
        ))
        .arg("-b:v")
        .arg("500k");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(parsed.slices.iter().any(|s| s.first_mb_in_slice > 0));
    // The PPS carries explicit lists: the std structure has them resolved.
    let pps = parsed.sets.pps(0).unwrap();
    let sps = parsed.sets.sps(0).unwrap();
    let std = pps.to_std(sps);
    let raw = std.raw();
    assert_eq!(raw.flags.pic_scaling_matrix_present_flag(), 1);
    assert!(!raw.pScalingLists.is_null());
    // SAFETY: points into `std`.
    let lists = unsafe { &*raw.pScalingLists };
    // List 0 as coded: rebuild it from the traced delta_scale values
    // (7.3.2.1.1.1).
    let t = &parsed.pps_trace;
    let start = t
        .iter()
        .position(|(n, _)| n == "pic_scaling_list_present_flag[0]")
        .unwrap();
    let mut expected = [0u8; 16];
    let (mut last, mut next) = (8i64, 8i64);
    let mut deltas = t[start + 1..]
        .iter()
        .take_while(|(n, _)| n.starts_with("delta_scale"))
        .map(|&(_, v)| v);
    for slot in &mut expected {
        if next != 0 {
            next = (last + deltas.next().unwrap() + 256) % 256;
        }
        *slot = if next == 0 { last as u8 } else { next as u8 };
        last = i64::from(*slot);
    }
    assert_eq!(lists.ScalingList4x4[0], expected);
    assert_eq!(lists.scaling_list_present_mask, 0x0fff);
}

#[test]
fn h264_interlaced() {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .arg("-flags")
        .arg("+ildct+ilme")
        .arg("-x264-params")
        .arg("interlaced=1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    let sps = parsed.sets.sps(0).unwrap();
    assert!(!sps.frame_mbs_only_flag);
    assert!(sps.format().interlaced);
}

#[test]
fn h264_open_gop_recovery_point_and_delimiters() {
    let spec = Spec::new(Encoder::X264, Container::Matroska)
        .frames(30)
        .gop(10)
        .arg("-x264-params")
        .arg("open-gop=1:aud=1");
    let Some(parsed) = full_check(&spec) else {
        return;
    };
    assert!(
        parsed
            .sei
            .iter()
            .any(|m| matches!(m, SeiMessage::RecoveryPoint { .. }))
    );
}
