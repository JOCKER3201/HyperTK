// HyperTK, no upstream counterpart: malformed input for the bitstream
// parsers (owner: video-bitstream). Every prefix and single-byte
// corruptions of real units (streams made by ffmpeg at test time), random
// data and hand-made out-of-range values: the parsers return an error or
// a value, never panic (the tests run with overflow checks).

mod bitstream_support;
mod support;

use bitstream_support as bs;
use bitstream_support::{BitWriter, escape};
use hypertk_video::BitstreamError;
use hypertk_video::bitstream::av1::{self, Av1Config, Parser};
use hypertk_video::bitstream::h264::{self, AvcConfig};
use hypertk_video::bitstream::h265::{self, HevcConfig};
use hypertk_video::bitstream::{Trace, length_prefixed, unescape_rbsp};
use support::{Container, Encoder, Spec};

/// A deterministic generator (64-bit LCG).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// Variants of `unit`: every prefix, and each of the first `span` bytes
/// replaced by a few values.
fn variants(unit: &[u8], span: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = (0..unit.len().min(span * 2))
        .map(|n| unit[..n].to_vec())
        .collect();
    for i in 0..unit.len().min(span) {
        for v in [0x00u8, 0xFF, unit[i] ^ 0x01, unit[i] ^ 0x80, unit[i] ^ 0x10] {
            let mut u = unit.to_vec();
            u[i] = v;
            out.push(u);
        }
    }
    out
}

/// Parameter set units and other units of a stream.
type Units = (Vec<Vec<u8>>, Vec<Vec<u8>>);

fn h264_units(spec: &Spec) -> Option<Units> {
    let path = bs::encode_or_skip(spec)?;
    let data = bs::stream_data(&path).expect("ffprobe data");
    let config = AvcConfig::parse(&data.extradata).unwrap();
    let mut params = config.sps.clone();
    params.extend(config.pps.clone());
    let mut slices = Vec::new();
    for packet in &data.packets {
        for nal in length_prefixed(packet, config.length_size) {
            slices.push(nal.unwrap().to_vec());
        }
    }
    Some((params, slices))
}

#[test]
fn h264_corrupted_units_never_panic() {
    let spec = Spec::new(Encoder::X264, Container::Mp4).hdr(support::Hdr::Pq);
    let Some((params, units)) = h264_units(&spec) else {
        return;
    };
    let mut clean = h264::ParameterSets::new();
    for p in &params {
        clean.parse_nal(p, None).unwrap();
    }
    let mut count = 0;
    for unit in params.iter().chain(units.iter().take(6)) {
        for v in variants(unit, 48) {
            let mut sets = clean.clone();
            let mut trace = Trace::new();
            let _ = sets.parse_nal(&v, Some(&mut trace));
            // The corrupted SPS/PPS may have replaced the good ones: the
            // slices must still not panic against them.
            for slice in units.iter().take(3) {
                let _ = sets.parse_nal(slice, None);
            }
            if let Some(sps) = sets.all_sps().first() {
                let _ = sps.to_std();
                let _ = sps.visible_rect();
                let _ = sps.max_dpb_frames();
                let _ = sps.num_reorder_frames();
                let _ = sps.format();
                for pps in sets.all_pps() {
                    let _ = pps.to_std(sps);
                }
            }
            count += 1;
        }
    }
    assert!(count > 100);
    // Configuration records.
    let path = bs::encode_or_skip(&spec).unwrap();
    let data = bs::stream_data(&path).unwrap();
    for v in variants(&data.extradata, data.extradata.len()) {
        let _ = AvcConfig::parse(&v);
    }
    assert_eq!(
        AvcConfig::parse(&data.extradata[..5]),
        Err(BitstreamError::Truncated)
    );
}

#[test]
fn h265_corrupted_units_never_panic() {
    let spec = Spec::new(Encoder::X265, Container::Mp4).hdr(support::Hdr::Pq);
    let Some(path) = bs::encode_or_skip(&spec) else {
        return;
    };
    let data = bs::stream_data(&path).unwrap();
    let config = HevcConfig::parse(&data.extradata).unwrap();
    let params: Vec<Vec<u8>> = config
        .arrays
        .iter()
        .flat_map(|a| a.nal_units.iter().cloned())
        .collect();
    let mut units = Vec::new();
    for packet in data.packets.iter().take(4) {
        for nal in length_prefixed(packet, config.length_size) {
            units.push(nal.unwrap().to_vec());
        }
    }
    let mut clean = h265::ParameterSets::new();
    for p in &params {
        clean.parse_nal(p, None).unwrap();
    }
    for unit in params.iter().chain(units.iter()) {
        for v in variants(unit, 64) {
            let mut sets = clean.clone();
            let _ = sets.parse_nal(&v, Some(&mut Trace::new()));
            for slice in units.iter().take(3) {
                let _ = sets.parse_nal(slice, None);
            }
            for sps in sets.all_sps() {
                let _ = sps.to_std();
                let _ = sps.visible_rect();
                let _ = sps.max_latency_pictures();
                for pps in sets.all_pps() {
                    let _ = pps.to_std(sps);
                }
            }
            for vps in sets.all_vps() {
                let _ = vps.to_std();
            }
        }
    }
    for v in variants(&data.extradata, data.extradata.len()) {
        let _ = HevcConfig::parse(&v);
    }
}

#[test]
fn av1_corrupted_temporal_units_never_panic() {
    let spec = Spec::new(Encoder::Aom, Container::Mp4);
    let Some(path) = bs::encode_or_skip(&spec) else {
        return;
    };
    let data = bs::stream_data(&path).unwrap();
    let config = Av1Config::parse(&data.extradata).unwrap();
    let mut clean = Parser::new();
    clean.parse_config_obus(&config.config_obus).unwrap();
    // The state after the first packets, so that inter frames refer to
    // valid slots.
    let mut warm = clean.clone();
    let _ = warm.parse_temporal_unit(&data.packets[0], None);
    for packet in data.packets.iter().take(4) {
        for v in variants(packet, 96) {
            let mut parser = warm.clone();
            if let Ok(unit) = parser.parse_temporal_unit(&v, Some(&mut Trace::new()))
                && let Some(seq) = parser.sequence_header()
            {
                let _ = seq.to_std();
                for frame in &unit.frames {
                    let _ = frame.header.to_std(seq);
                }
            }
            let _ = parser.parse_temporal_unit(&data.packets[1], None);
        }
    }
    for v in variants(&data.extradata, data.extradata.len()) {
        if let Ok(c) = Av1Config::parse(&v) {
            let _ = Parser::new().parse_config_obus(&c.config_obus);
        }
    }
}

#[test]
fn random_data_never_panics() {
    let mut rng = Lcg(0x5eed);
    let mut h264_sets = h264::ParameterSets::new();
    let mut h265_sets = h265::ParameterSets::new();
    let mut parser = Parser::new();
    for round in 0..20_000 {
        let n = (rng.next() % 64) as usize;
        let mut data = rng.bytes(n);
        // Valid-looking NAL headers reach the parameter set parsers.
        if round % 2 == 0 && n >= 2 {
            data[0] = [0x67, 0x68, 0x65, 0x41, 0x06][round / 2 % 5];
        }
        let _ = h264_sets.parse_nal(&data, None);
        if n >= 2 {
            let mut d = data.clone();
            if round % 2 == 0 {
                d[0] = [0x40, 0x42, 0x44, 0x26, 0x02, 0x4e][round / 2 % 6];
                d[1] = 0x01;
            }
            let _ = h265_sets.parse_nal(&d, None);
        }
        let _ = parser.parse_temporal_unit(&data, None);
        let _ = av1::obus(&data).count();
        let _ = AvcConfig::parse(&data);
        let _ = HevcConfig::parse(&data);
        let _ = Av1Config::parse(&data);
        let _ = unescape_rbsp(&data);
        for size in [1, 2, 4] {
            let _ = length_prefixed(&data, size).count();
        }
        if round % 1000 == 0 {
            h264_sets = h264::ParameterSets::new();
            h265_sets = h265::ParameterSets::new();
            parser = Parser::new();
        }
    }
}

#[test]
fn out_of_range_values_are_invalid() {
    let mut sets = h264::ParameterSets::new();
    // seq_parameter_set_id 32.
    let mut w = BitWriter::new();
    w.u(8, 66).u(8, 0).u(8, 30).ue(32);
    let sps = [vec![0x67], escape(&w.finish_rbsp())].concat();
    assert!(matches!(
        sets.parse_nal(&sps, None),
        Err(BitstreamError::Invalid(_))
    ));
    // An exp-Golomb code longer than 32 bits.
    let mut w = BitWriter::new();
    w.u(8, 66).u(8, 0).u(8, 30).u(40, 0).u(1, 1).u(40, 0);
    let sps = [vec![0x67], escape(&w.finish_rbsp())].concat();
    assert!(matches!(
        sets.parse_nal(&sps, None),
        Err(BitstreamError::Invalid(_))
    ));
    // 255 offset_for_ref_frame entries announced, data ends early.
    let mut w = BitWriter::new();
    w.u(8, 66)
        .u(8, 0)
        .u(8, 30)
        .ue(0)
        .ue(0)
        .ue(1)
        .flag(false)
        .se(0)
        .se(0)
        .ue(255)
        .se(1);
    let sps = [vec![0x67], escape(&w.finish())].concat();
    assert_eq!(sets.parse_nal(&sps, None), Err(BitstreamError::Truncated));
    // A slice whose PPS is missing.
    let mut w = BitWriter::new();
    w.ue(0).ue(7).ue(5);
    let slice = [vec![0x65], escape(&w.finish_rbsp())].concat();
    assert_eq!(
        sets.parse_nal(&slice, None),
        Err(BitstreamError::MissingParameterSet { kind: "PPS", id: 5 })
    );
    // FMO is unsupported.
    let mut w = BitWriter::new();
    w.ue(0).ue(0).flag(false).flag(false).ue(1);
    let pps = [vec![0x68], escape(&w.finish_rbsp())].concat();
    assert!(matches!(
        sets.parse_nal(&pps, None),
        Err(BitstreamError::Unsupported(_))
    ));
    // Data partitioning is unsupported.
    assert!(matches!(
        sets.parse_nal(&[0x22, 0x80], None),
        Err(BitstreamError::Unsupported(_))
    ));
    // H.265: a slice without parameter sets, a forbidden bit.
    let mut sets = h265::ParameterSets::new();
    let mut w = BitWriter::new();
    w.flag(true).ue(3);
    let slice = [vec![0x02, 0x01], escape(&w.finish_rbsp())].concat();
    assert_eq!(
        sets.parse_nal(&slice, None),
        Err(BitstreamError::MissingParameterSet { kind: "PPS", id: 3 })
    );
    assert!(matches!(
        sets.parse_nal(&[0x80, 0x01], None),
        Err(BitstreamError::Invalid(_))
    ));
    // AV1: a frame header before any sequence header; an obu_size past
    // the end; a tile group without a frame header.
    let mut parser = Parser::new();
    assert_eq!(
        parser.parse_temporal_unit(&[0x1A, 0x01, 0x00], None),
        Err(BitstreamError::MissingParameterSet {
            kind: "sequence header",
            id: 0
        })
    );
    assert_eq!(
        parser.parse_temporal_unit(&[0x12, 0x09], None),
        Err(BitstreamError::Truncated)
    );
    assert!(matches!(
        parser.parse_temporal_unit(&[0x22, 0x01, 0x00], None),
        Err(BitstreamError::Invalid(_))
    ));
    // A tile list OBU is unsupported.
    assert!(matches!(
        parser.parse_temporal_unit(&[0x42, 0x01, 0x00], None),
        Err(BitstreamError::Unsupported(_))
    ));
}
