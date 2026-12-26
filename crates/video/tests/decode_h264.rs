// HyperTK, no upstream counterpart: an integration test of H.264 decoding
// (`harness = false`). Owner: video-decode-core.
//
// Streams made at test time with the system's ffmpeg (libx264), decoded on
// the real GPU (HYPERTK_TEST_REAL_GPU=1) through `create_decoder`, every
// frame read back and compared byte for byte with ffmpeg's software
// decoding of the same file (`decode_raw`), timestamps in output order
// compared with ffprobe's sorted packet timestamps: MP4 and Matroska, with
// and without B-frames, fragmented MP4 with `gop(4)`, a `reset` after
// packet 4 and a loop (flush, reset, again), a cropped size, a long stream
// of the smallest height the device allows (frame_num and POC
// wrap-around, the sliding window and the MMCOs of x264's B-pyramid),
// P frames across the frame_num wrap, many reference frames, open GOPs
// (recovery point SEI) decoded from the start and from a recovery point,
// 10 bits when the device lists High 10, in-band parameter sets, the
// stall when the consumer holds every picture, and recovery from damage
// (a packet of garbage, a truncated packet, a lost reference picture:
// `decode` returns `Ok`, the pictures up to the next IDR are dropped, the
// rest is exact; the decoder module's docs, **Errors**), and arbitrary
// slice order (the two slices of an IDR picture swapped: the decoder
// reports it as unsupported, contract section 9 point 4; the same stream
// in order decodes exactly).
// Without the real GPU (lavapipe has no video decode queue) it prints
// `skipped: ...`.

mod decode_support;
mod support;

use std::path::PathBuf;
use std::time::Duration;

use hypertk_video::decode::{DecodedFrame, Decoder, DecoderConfig, VideoDevice, create_decoder};
use hypertk_video::types::TrackInfo;
use hypertk_video::{Codec, DecodeError};

use decode_support::{Case, Frame, compare, decode_packets, demux, drain, run_cases, sorted_pts};
use support::{Container, Encoder, Spec};

fn encode(spec: &Spec) -> Result<PathBuf, String> {
    support::encode(spec).map_err(|e| format!("encoding {}: {e}", spec.file_name()))
}

/// Decodes `spec`'s file and checks frames and timestamps against ffmpeg
/// and ffprobe; returns the frames.
fn decode_and_compare(device: &VideoDevice, spec: &Spec) -> Result<Vec<Frame>, String> {
    let path = encode(spec)?;
    let (track, packets) = demux(&path)?;
    let frames = decode_packets(device, &track, &packets)?;
    let raw = support::decode_raw(&path, spec.bit_depth)?;
    compare(&frames, &raw).map_err(|e| format!("{}: {e}", spec.file_name()))?;
    let pts: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    let expected = sorted_pts(&path)?;
    if pts != expected {
        return Err(format!(
            "{}: output timestamps {pts:?}, ffprobe's in order {expected:?}",
            spec.file_name()
        ));
    }
    // Each coded picture is output once.
    let mut indices: Vec<u64> = frames.iter().map(|f| f.decode_index).collect();
    indices.sort_unstable();
    indices.dedup();
    if indices.len() != frames.len() {
        return Err(format!("{}: a picture was output twice", spec.file_name()));
    }
    // Keyframes are the IDR pictures, which ffprobe flags.
    let keyframe_pts: Vec<i64> = support::probe_packets(&path)?
        .iter()
        .filter(|p| p.keyframe)
        .filter_map(|p| p.pts)
        .collect();
    for frame in &frames {
        if frame.keyframe != keyframe_pts.contains(&frame.pts) {
            return Err(format!(
                "{}: frame at pts {} has keyframe {}",
                spec.file_name(),
                frame.pts,
                frame.keyframe
            ));
        }
    }
    Ok(frames)
}

fn visible_size(frames: &[Frame], width: u32, height: u32) -> Result<(), String> {
    for frame in frames {
        if frame.visible != (0, 0, width, height)
            || frame.pixels.width != width
            || frame.pixels.height != height
        {
            return Err(format!(
                "visible {:?}, read back {}×{}, expected {width}×{height}",
                frame.visible, frame.pixels.width, frame.pixels.height
            ));
        }
        if frame.sample_aspect != (1, 1) {
            return Err(format!("sample aspect {:?}", frame.sample_aspect));
        }
    }
    Ok(())
}

fn mp4_with_b_frames(device: &VideoDevice) -> Result<(), String> {
    let frames = decode_and_compare(device, &Spec::new(Encoder::X264, Container::Mp4))?;
    visible_size(&frames, 256, 144)
}

fn mp4_without_b_frames(device: &VideoDevice) -> Result<(), String> {
    let frames = decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Mp4).no_b_frames(),
    )?;
    visible_size(&frames, 256, 144)
}

fn matroska_with_b_frames(device: &VideoDevice) -> Result<(), String> {
    let frames = decode_and_compare(device, &Spec::new(Encoder::X264, Container::Matroska))?;
    visible_size(&frames, 256, 144)
}

fn matroska_without_b_frames(device: &VideoDevice) -> Result<(), String> {
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Matroska).no_b_frames(),
    )
    .map(drop)
}

fn fragmented_mp4_gop4(device: &VideoDevice) -> Result<(), String> {
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::FragmentedMp4)
            .gop(4)
            .frames(16),
    )
    .map(drop)
}

fn cropped_size(device: &VideoDevice) -> Result<(), String> {
    // 200×90 is coded as 13×6 macroblocks (208×96) with frame cropping.
    let frames = decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Mp4).size(200, 90),
    )?;
    visible_size(&frames, 200, 90)
}

fn long_stream(device: &VideoDevice) -> Result<(), String> {
    // x264 codes 240 frames of 128×64 with log2_max_frame_num 4 and
    // log2_max_pic_order_cnt_lsb 6 (both wrap many times), two reference
    // frames (the sliding window) and MMCO 1 for its B-pyramid.
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .size(128, 64)
        .frames(240);
    let frames = decode_and_compare(device, &spec)?;
    if frames.len() != 240 {
        return Err(format!("{} frames", frames.len()));
    }
    Ok(())
}

fn p_frames_across_the_frame_num_wrap(device: &VideoDevice) -> Result<(), String> {
    // x264 without B-frames: P slices without list modification whose two
    // references straddle the wrap of frame_num (log2_max_frame_num 4)
    // every 16 frames.
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Mp4)
            .no_b_frames()
            .frames(60),
    )
    .map(drop)
}

fn many_references(device: &VideoDevice) -> Result<(), String> {
    // Six reference frames, three B-frames in a pyramid: a DPB of several
    // short-term frames across many frame_num wraps.
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Mp4)
            .frames(150)
            .arg("-refs")
            .arg("6")
            .arg("-bf")
            .arg("3"),
    )
    .map(drop)
}

fn many_references_p_frames(device: &VideoDevice) -> Result<(), String> {
    // Eight reference frames, P only: long initial lists across the wrap.
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Mp4)
            .frames(150)
            .no_b_frames()
            .arg("-refs")
            .arg("8"),
    )
    .map(drop)
}

fn ten_bit(device: &VideoDevice) -> Result<(), String> {
    let spec = Spec::new(Encoder::X264, Container::Mp4).bits(10);
    if device.capabilities().find(Codec::H264, 110, 10).is_none() {
        let path = encode(&spec)?;
        let (track, _) = demux(&path)?;
        match create_decoder(device, &DecoderConfig::new(track)) {
            Err(DecodeError::Unsupported(reason)) => {
                assert_eq!(reason, "the graphics hardware cannot decode H.264 High 10");
                return Ok(());
            }
            Err(other) => return Err(format!("H.264 High 10: {other}")),
            Ok(_) => return Err("H.264 High 10 decodes without the profile".to_owned()),
        }
    }
    let frames = decode_and_compare(device, &spec)?;
    if frames.iter().any(|f| f.pixels.bit_depth != 10) {
        return Err("a frame is not 10-bit".to_owned());
    }
    Ok(())
}

fn ten_bit_matroska_without_b_frames(device: &VideoDevice) -> Result<(), String> {
    if device.capabilities().find(Codec::H264, 110, 10).is_none() {
        return Ok(());
    }
    decode_and_compare(
        device,
        &Spec::new(Encoder::X264, Container::Matroska)
            .bits(10)
            .no_b_frames(),
    )
    .map(drop)
}

/// Decodes packets `[0, split)`, flushes, resets, decodes `[resume, ..)`.
fn decode_with_reset(
    device: &VideoDevice,
    track: &TrackInfo,
    packets: &[hypertk_video::Packet],
    split: usize,
    resume: usize,
) -> Result<(Vec<Frame>, Box<dyn Decoder>), String> {
    let mut decoder =
        create_decoder(device, &DecoderConfig::new(track.clone())).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    for packet in &packets[..split] {
        decoder.decode(packet).map_err(|e| e.to_string())?;
        drain(decoder.as_mut(), &mut frames)?;
    }
    decoder.flush().map_err(|e| e.to_string())?;
    drain(decoder.as_mut(), &mut frames)?;
    decoder.reset();
    if decoder.next_frame().is_some() {
        return Err("a frame after reset".to_owned());
    }
    for packet in &packets[resume..] {
        decoder.decode(packet).map_err(|e| e.to_string())?;
        drain(decoder.as_mut(), &mut frames)?;
    }
    decoder.flush().map_err(|e| e.to_string())?;
    drain(decoder.as_mut(), &mut frames)?;
    Ok((frames, decoder))
}

fn reset_after_packet_4(device: &VideoDevice) -> Result<(), String> {
    let spec = Spec::new(Encoder::X264, Container::Mp4).gop(4).frames(16);
    let path = encode(&spec)?;
    let (track, packets) = demux(&path)?;
    if !packets[4].keyframe {
        return Err("packet 4 of a gop(4) stream is not a keyframe".to_owned());
    }
    let (frames, _) = decode_with_reset(device, &track, &packets, 4, 4)?;
    let raw = support::decode_raw(&path, 8)?;
    compare(&frames, &raw)?;
    let pts: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    if pts != sorted_pts(&path)? {
        return Err(format!("timestamps {pts:?}"));
    }
    // decode_index restarts after the reset.
    if frames.iter().filter(|f| f.decode_index == 0).count() != 2 {
        return Err("decode_index does not restart at the reset".to_owned());
    }
    Ok(())
}

fn loop_twice(device: &VideoDevice) -> Result<(), String> {
    let spec = Spec::new(Encoder::X264, Container::Matroska).frames(16);
    let path = encode(&spec)?;
    let (track, packets) = demux(&path)?;
    let (frames, decoder) = decode_with_reset(device, &track, &packets, packets.len(), 0)?;
    let raw = support::decode_raw(&path, 8)?;
    let twice: Vec<Vec<u8>> = raw.iter().chain(&raw).cloned().collect();
    compare(&frames, &twice)?;
    if decoder.format().map(|f| f.codec) != Some(Codec::H264) {
        return Err("no format after decoding".to_owned());
    }
    Ok(())
}

fn reset_mid_gop_waits_for_an_idr(device: &VideoDevice) -> Result<(), String> {
    // A reset followed by packets that start inside a GOP: the pictures
    // before the next IDR are skipped, the rest is exact.
    let spec = Spec::new(Encoder::X264, Container::Mp4).gop(4).frames(16);
    let path = encode(&spec)?;
    let (track, packets) = demux(&path)?;
    let (frames, _) = decode_with_reset(device, &track, &packets, 0, 5)?;
    let raw = support::decode_raw(&path, 8)?;
    // The first IDR at or after packet 5 is packet 8 (gop 4).
    let idr = (5..packets.len())
        .find(|&i| packets[i].keyframe)
        .ok_or("no keyframe after packet 5")?;
    let skipped_pts: Vec<i64> = packets[..idr].iter().map(|p| p.pts).collect();
    let all_pts = sorted_pts(&path)?;
    let expected: Vec<Vec<u8>> = raw
        .iter()
        .zip(&all_pts)
        .filter(|(_, pts)| !skipped_pts.contains(pts))
        .map(|(frame, _)| frame.clone())
        .collect();
    compare(&frames, &expected)
}

fn open_gop_spec() -> Spec {
    // x264's open GOPs: every 8th picture an intra picture with a recovery
    // point SEI (recovery_frame_cnt 0) instead of an IDR, followed in
    // decoding order by leading B pictures that reference the previous GOP.
    Spec::new(Encoder::X264, Container::Mp4)
        .frames(24)
        .arg("-x264-params")
        .arg("open-gop=1:keyint=8:min-keyint=8:scenecut=0")
}

fn open_gop(device: &VideoDevice) -> Result<(), String> {
    let frames = decode_and_compare(device, &open_gop_spec())?;
    if frames.iter().filter(|f| f.keyframe).count() < 3 {
        return Err("the recovery points are not keyframes".to_owned());
    }
    Ok(())
}

fn open_gop_starts_at_a_recovery_point(device: &VideoDevice) -> Result<(), String> {
    // Decoding starts at the second keyframe (not an IDR): the pictures
    // from it on in output order are exact; the leading pictures that
    // follow it in decoding order are not shown.
    let spec = open_gop_spec();
    let path = encode(&spec)?;
    let (track, packets) = demux(&path)?;
    let start = (1..packets.len())
        .find(|&i| packets[i].keyframe)
        .ok_or("no second keyframe")?;
    let start_pts = packets[start].pts;
    let (frames, _) = decode_with_reset(device, &track, &packets, 0, start)?;
    let raw = support::decode_raw(&path, 8)?;
    let all_pts = sorted_pts(&path)?;
    let expected: Vec<Vec<u8>> = raw
        .iter()
        .zip(&all_pts)
        .filter(|(_, pts)| **pts >= start_pts)
        .map(|(frame, _)| frame.clone())
        .collect();
    compare(&frames, &expected)?;
    if frames
        .first()
        .is_none_or(|f| f.pts != start_pts || !f.keyframe)
    {
        return Err("the first frame is not the recovery point".to_owned());
    }
    Ok(())
}

fn format_from_the_record(device: &VideoDevice) -> Result<(), String> {
    let path = encode(&Spec::new(Encoder::X264, Container::Mp4))?;
    let (track, _) = demux(&path)?;
    let decoder = create_decoder(device, &DecoderConfig::new(track)).map_err(|e| e.to_string())?;
    let format = decoder.format().ok_or("no format from the avcC record")?;
    let stream = support::probe_stream(&path)?;
    assert_eq!(decoder.codec(), Codec::H264);
    assert_eq!(format.codec, Codec::H264);
    assert_eq!(
        i64::from(format.profile),
        match stream.get("profile") {
            Some("High") => 100,
            Some("Main") => 77,
            Some("Constrained Baseline") | Some("Baseline") => 66,
            other => return Err(format!("ffprobe profile {other:?}")),
        }
    );
    assert_eq!(Some(i64::from(format.level)), stream.int("level"));
    assert_eq!(format.bit_depth, 8);
    assert_eq!((format.coded_width, format.coded_height), (256, 144));
    assert!(!format.interlaced);
    // Capacity before any decode.
    assert!(decoder.wait_for_capacity(Duration::ZERO));
    Ok(())
}

fn in_band_parameter_sets(device: &VideoDevice) -> Result<(), String> {
    // The avcC's parameter sets moved into the first packet (as an `avc3`
    // track carries them): the decoder creates its session at the first
    // picture and the frames are the same.
    let path = encode(&Spec::new(Encoder::X264, Container::Mp4))?;
    let (mut track, mut packets) = demux(&path)?;
    let record = std::mem::take(&mut track.codec_config);
    // AVCDecoderConfigurationRecord (ISO/IEC 14496-15 5.3.3.1): 5 bytes,
    // numOfSequenceParameterSets in the low 5 bits of byte 5, then
    // 16-bit lengths and units; numOfPictureParameterSets; units.
    let length_size = usize::from(record[4] & 3) + 1;
    let mut prefix = Vec::new();
    let mut at = 5;
    for count_mask in [0x1f_u8, 0xff] {
        let count = record[at] & count_mask;
        at += 1;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes([record[at], record[at + 1]]));
            at += 2;
            prefix.extend_from_slice(&(len as u32).to_be_bytes()[4 - length_size..]);
            prefix.extend_from_slice(&record[at..at + len]);
            at += len;
        }
    }
    if length_size != 4 {
        return Err(format!(
            "x264 in MP4 uses {length_size}-byte lengths, not 4"
        ));
    }
    prefix.extend_from_slice(&packets[0].data);
    packets[0].data = prefix;
    let frames = decode_packets(device, &track, &packets)?;
    let raw = support::decode_raw(&path, 8)?;
    compare(&frames, &raw)
}

fn stalls_when_the_consumer_holds_every_picture(device: &VideoDevice) -> Result<(), String> {
    let path = encode(&Spec::new(Encoder::X264, Container::Mp4).no_b_frames())?;
    let (track, packets) = demux(&path)?;
    let mut config = DecoderConfig::new(track);
    config.extra_pictures = 0;
    let mut decoder = create_decoder(device, &config).map_err(|e| e.to_string())?;
    let mut held: Vec<DecodedFrame> = Vec::new();
    let mut stalled = false;
    for packet in &packets {
        match decoder.decode(packet) {
            Ok(()) => {}
            Err(DecodeError::Stalled) => {
                stalled = true;
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
        while let Some(frame) = decoder.next_frame() {
            held.push(frame);
        }
    }
    if !stalled {
        return Err(format!("{} pictures held and no stall", held.len()));
    }
    if decoder.wait_for_capacity(Duration::from_millis(20)) {
        return Err("capacity while every picture is held".to_owned());
    }
    let ids: Vec<u64> = held.iter().map(|f| f.picture.id()).collect();
    held.clear();
    if !decoder.wait_for_capacity(Duration::from_secs(1)) {
        return Err("no capacity after the pictures were dropped".to_owned());
    }
    // The pool hands the same pictures out again.
    decoder.reset();
    decoder.decode(&packets[0]).map_err(|e| e.to_string())?;
    decoder.flush().map_err(|e| e.to_string())?;
    let frame = decoder.next_frame().ok_or("no frame after the stall")?;
    if !ids.contains(&frame.picture.id()) {
        return Err("a new picture instead of a pooled one".to_owned());
    }
    Ok(())
}

/// How a packet is damaged (the decoder module's docs, **Errors**).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Damage {
    /// Every byte 0xFF: a NAL length past the packet, it cannot parse.
    Garbage,
    /// The first half only, as a file cut in the middle of a packet.
    Truncated,
    /// Left out: the next pictures miss a reference (a `frame_num` gap).
    Dropped,
}

/// A closed-GOP stream without B-frames (an IDR every 4 pictures) with
/// one non-IDR packet damaged: every `decode` returns `Ok`, the frames
/// before the damage and from the next IDR on equal ffmpeg's decoding of
/// the undamaged file; a packet that cannot parse and a lost reference
/// drop the pictures up to that IDR (a truncated packet may still parse,
/// then its pictures show whatever was decoded).
fn recovers_from(device: &VideoDevice, damage: Damage) -> Result<(), String> {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .no_b_frames()
        .gop(4)
        .frames(16)
        .arg("-x264-params")
        .arg("scenecut=0:min-keyint=4");
    let path = encode(&spec)?;
    let (track, packets) = demux(&path)?;
    let index = (1..packets.len().saturating_sub(2))
        .find(|&i| {
            !packets[i].keyframe
                && !packets[i + 1].keyframe
                && packets[i + 2..].iter().any(|p| p.keyframe)
        })
        .ok_or("no packet to damage before a later IDR")?;
    let resume = (index + 2..packets.len())
        .find(|&i| packets[i].keyframe)
        .ok_or("no later IDR")?;
    let mut decoder =
        create_decoder(device, &DecoderConfig::new(track)).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        let mut packet = packet.clone();
        if i == index {
            match damage {
                Damage::Dropped => continue,
                Damage::Garbage => packet.data.iter_mut().for_each(|b| *b = 0xFF),
                Damage::Truncated => packet.data.truncate(packet.data.len() / 2),
            }
        }
        decoder
            .decode(&packet)
            .map_err(|e| format!("packet {i} after a {damage:?} packet {index}: {e}"))?;
        drain(decoder.as_mut(), &mut frames)?;
    }
    decoder.flush().map_err(|e| format!("flush: {e}"))?;
    drain(decoder.as_mut(), &mut frames)?;

    let raw = support::decode_raw(&path, 8)?;
    let all_pts = sorted_pts(&path)?;
    let (damaged_pts, resume_pts) = (packets[index].pts, packets[resume].pts);
    let got: Vec<i64> = frames.iter().map(|f| f.pts).collect();
    if !got.windows(2).all(|w| w[0] < w[1]) || !got.iter().all(|p| all_pts.contains(p)) {
        return Err(format!("{damage:?}: timestamps {got:?}"));
    }
    for (expected, &pts) in raw.iter().zip(&all_pts) {
        let frame = frames.iter().find(|f| f.pts == pts);
        if pts < damaged_pts || pts >= resume_pts {
            let frame = frame.ok_or_else(|| format!("{damage:?}: no frame at pts {pts}"))?;
            compare(std::slice::from_ref(frame), std::slice::from_ref(expected))
                .map_err(|e| format!("{damage:?}, pts {pts}: {e}"))?;
        } else if damage != Damage::Truncated && frame.is_some() {
            return Err(format!(
                "{damage:?}: the frame at pts {pts} was shown although its picture or a \
                 reference was lost; got {got:?}"
            ));
        }
    }
    Ok(())
}

fn arbitrary_slice_order_is_unsupported(device: &VideoDevice) -> Result<(), String> {
    let spec = Spec::new(Encoder::X264, Container::Mp4)
        .no_b_frames()
        .arg("-x264-params")
        .arg("slices=2");
    // In order, the two-slice pictures decode exactly.
    decode_and_compare(device, &spec)?;
    let (track, mut packets) = demux(&encode(&spec)?)?;
    // AVCDecoderConfigurationRecord: lengthSizeMinusOne in the low 2 bits
    // of byte 4 (ISO/IEC 14496-15 5.3.3.1).
    let length_size = usize::from(track.codec_config[4] & 3) + 1;
    let data = &packets[0].data;
    let mut others = Vec::new();
    let mut slices = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let len = data[at..at + length_size]
            .iter()
            .fold(0usize, |acc, &b| acc << 8 | usize::from(b));
        let unit = &data[at..at + length_size + len];
        // nal_unit_type 5: a slice of an IDR picture.
        if unit[length_size] & 0x1f == 5 {
            slices.push(unit);
        } else {
            others.push(unit);
        }
        at += length_size + len;
    }
    if slices.len() != 2 {
        return Err(format!("x264 wrote {} IDR slices, not 2", slices.len()));
    }
    // Macroblocks from the second slice's first_mb_in_slice on, then
    // macroblock 0 on: decreasing first_mb_in_slice in one picture.
    let swapped: Vec<u8> = others
        .into_iter()
        .chain(slices.into_iter().rev())
        .flatten()
        .copied()
        .collect();
    packets[0].data = swapped;
    let mut decoder =
        create_decoder(device, &DecoderConfig::new(track)).map_err(|e| e.to_string())?;
    match decoder.decode(&packets[0]) {
        Err(DecodeError::Unsupported(what))
            if what == "H.264 arbitrary slice order is not supported" =>
        {
            Ok(())
        }
        other => Err(format!(
            "slices in decreasing order: {other:?}, not the unsupported notice"
        )),
    }
}

fn main() {
    let Some(real) = decode_support::select_device() else {
        return;
    };
    hypertk_core::log::init_for_tests();
    let ctx = decode_support::context(real);
    let device = VideoDevice::new(&ctx).expect("the video device");
    if device.decode_queue().is_none() {
        support::skip("no Vulkan video decode queue");
        return;
    }
    if device.capabilities().find(Codec::H264, 100, 8).is_none() {
        support::skip("the device does not decode H.264 High");
        return;
    }
    if support::require_tools().is_none() {
        return;
    }
    println!("decode_h264 on {}", ctx.info().name);
    let cases: Vec<Case<'_>> = vec![
        ("mp4_with_b_frames", Box::new(|| mp4_with_b_frames(&device))),
        (
            "mp4_without_b_frames",
            Box::new(|| mp4_without_b_frames(&device)),
        ),
        (
            "matroska_with_b_frames",
            Box::new(|| matroska_with_b_frames(&device)),
        ),
        (
            "matroska_without_b_frames",
            Box::new(|| matroska_without_b_frames(&device)),
        ),
        (
            "fragmented_mp4_gop4",
            Box::new(|| fragmented_mp4_gop4(&device)),
        ),
        ("cropped_size", Box::new(|| cropped_size(&device))),
        ("long_stream", Box::new(|| long_stream(&device))),
        (
            "p_frames_across_the_frame_num_wrap",
            Box::new(|| p_frames_across_the_frame_num_wrap(&device)),
        ),
        ("ten_bit", Box::new(|| ten_bit(&device))),
        ("many_references", Box::new(|| many_references(&device))),
        (
            "many_references_p_frames",
            Box::new(|| many_references_p_frames(&device)),
        ),
        (
            "ten_bit_matroska_without_b_frames",
            Box::new(|| ten_bit_matroska_without_b_frames(&device)),
        ),
        (
            "reset_after_packet_4",
            Box::new(|| reset_after_packet_4(&device)),
        ),
        ("loop_twice", Box::new(|| loop_twice(&device))),
        (
            "reset_mid_gop_waits_for_an_idr",
            Box::new(|| reset_mid_gop_waits_for_an_idr(&device)),
        ),
        (
            "garbage_packet_is_dropped",
            Box::new(|| recovers_from(&device, Damage::Garbage)),
        ),
        (
            "truncated_packet_recovers",
            Box::new(|| recovers_from(&device, Damage::Truncated)),
        ),
        (
            "missing_reference_waits_for_an_idr",
            Box::new(|| recovers_from(&device, Damage::Dropped)),
        ),
        ("open_gop", Box::new(|| open_gop(&device))),
        (
            "open_gop_starts_at_a_recovery_point",
            Box::new(|| open_gop_starts_at_a_recovery_point(&device)),
        ),
        (
            "format_from_the_record",
            Box::new(|| format_from_the_record(&device)),
        ),
        (
            "in_band_parameter_sets",
            Box::new(|| in_band_parameter_sets(&device)),
        ),
        (
            "stalls_when_the_consumer_holds_every_picture",
            Box::new(|| stalls_when_the_consumer_holds_every_picture(&device)),
        ),
        (
            "arbitrary_slice_order_is_unsupported",
            Box::new(|| arbitrary_slice_order_is_unsupported(&device)),
        ),
    ];
    let failed = run_cases(&cases);
    drop(cases);
    drop(device);
    drop(ctx);
    if failed > 0 {
        std::process::exit(1);
    }
}
