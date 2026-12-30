// HyperTK, no upstream counterpart: an integration test of the video
// device (`harness = false`). Owner: video-decode-core.
//
// On lavapipe (no video decode queue): device creation, empty
// capabilities, no decoder, timeline waits, and `upload_picture` +
// `read_back` round trips of NV12 and P010 pictures (even and odd sizes,
// several layouts in a row). With HYPERTK_TEST_REAL_GPU=1 on the real GPU:
// the same, plus the capabilities compared with what `vulkaninfo
// --show-video-props` (the system's tool) reports for the device, the
// `check` reasons with the device's sizes, and a session for every
// supported profile.

mod decode_support;
mod support;

use std::time::Duration;

use hypertk_video::decode::{
    DecodeCapabilities, DecodeSession, DecoderConfig, PlanarFrame, SessionConfig, VideoDevice,
    create_decoder, h264::H264Decoder, upload_picture,
};
use hypertk_video::types::{ChromaFormat, StreamFormat, TimeBase, TrackInfo};
use hypertk_video::{Codec, DecodeError};
use hyperwm_vulkan::{Context, vk};

use decode_support::{Case, VulkaninfoProfile, run_cases};

/// A deterministic test pattern (an LCG; no randomness between runs).
fn pattern(width: u32, height: u32, bit_depth: u8, seed: u32) -> PlanarFrame {
    let (luma_size, chroma_size) = PlanarFrame::plane_sizes(width, height, bit_depth);
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut next = || {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) as u16
    };
    let mut plane = |size: usize| -> Vec<u8> {
        if bit_depth > 8 {
            // p010le: 10 significant bits in the upper bits of each u16.
            (0..size / 2)
                .flat_map(|_| ((next() & 0x3ff) << 6).to_le_bytes())
                .collect()
        } else {
            (0..size).map(|_| next() as u8).collect()
        }
    };
    let luma = plane(luma_size);
    let chroma = plane(chroma_size);
    PlanarFrame {
        width,
        height,
        bit_depth,
        luma,
        chroma,
    }
}

fn h264_track() -> TrackInfo {
    TrackInfo {
        id: 1,
        video: true,
        codec: Some(Codec::H264),
        codec_id: "avc1".to_owned(),
        codec_config: Vec::new(),
        width: 256,
        height: 144,
        time_base: TimeBase::new(1, 12800),
        duration: None,
        frame_count: None,
        default_frame_duration: None,
        color: None,
        hdr: Default::default(),
        sample_aspect: None,
    }
}

fn device_creation(ctx: &Context, device: &VideoDevice, real: bool) -> Result<(), String> {
    let graphics = device.graphics_queue();
    graphics
        .wait_idle()
        .map_err(|e| format!("graphics wait_idle: {e}"))?;
    device.wait_idle().map_err(|e| format!("wait_idle: {e}"))?;
    assert_eq!(device.physical_device(), ctx.physical_device());
    let features = device.features();
    eprintln!(
        "  {} graphics family {}, decode family {:?}, {features:?}",
        ctx.info().name,
        graphics.family(),
        device.decode_queue().map(|q| q.family())
    );
    if real {
        let decode = device
            .decode_queue()
            .ok_or("the real GPU has no video decode queue")?;
        decode
            .wait_idle()
            .map_err(|e| format!("decode wait_idle: {e}"))?;
        assert!(device.video_queue_fns().is_some());
        assert!(device.video_decode_fns().is_some());
        assert!(!device.capabilities().profiles.is_empty());
        assert_eq!(
            device.capabilities(),
            &DecodeCapabilities::query(ctx),
            "the device's capabilities are the instance-level query's"
        );
    } else {
        assert!(device.decode_queue().is_none(), "lavapipe decodes nothing");
        assert!(device.capabilities().profiles.is_empty());
        assert!(DecodeCapabilities::query(ctx).profiles.is_empty());
        assert!(device.video_queue_fns().is_none());
        assert!(device.video_decode_fns().is_none());
    }
    // A memory type of every kind the crate allocates.
    assert!(
        device
            .memory_type_index(u32::MAX, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .is_some()
    );
    assert!(
        device
            .memory_type_index(
                u32::MAX,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
            )
            .is_some()
    );
    assert_eq!(
        device.memory_type_index(0, vk::MemoryPropertyFlags::empty()),
        None
    );
    // Clones share the device.
    let clone = device.clone();
    assert_eq!(clone.device().handle(), device.device().handle());
    Ok(())
}

fn no_decoder_without_decode_queue(device: &VideoDevice) -> Result<(), String> {
    let config = DecoderConfig::new(h264_track());
    assert!(matches!(
        create_decoder(device, &config),
        Err(DecodeError::NoVideoDecode)
    ));
    assert!(matches!(
        H264Decoder::new(device, &config),
        Err(DecodeError::NoVideoDecode)
    ));
    let session = DecodeSession::new(
        device,
        &SessionConfig {
            codec: Codec::H264,
            profile: 100,
            bit_depth: 8,
            max_coded_extent: (256, 144),
            dpb_slots: 5,
            max_active_references: 4,
            output_pictures: 9,
            film_grain: false,
        },
    );
    assert!(matches!(session, Err(DecodeError::NoVideoDecode)));
    // A track of a codec the crate does not decode names its codec id.
    let mut vp9 = h264_track();
    vp9.codec = None;
    vp9.codec_id = "vp09".to_owned();
    match create_decoder(device, &DecoderConfig::new(vp9)) {
        Err(DecodeError::Unsupported(reason)) => assert!(reason.contains("vp09"), "{reason}"),
        Err(other) => return Err(format!("a VP9 track gave {other}")),
        Ok(_) => return Err("a VP9 track gave a decoder".to_owned()),
    }
    Ok(())
}

fn round_trip(device: &VideoDevice, width: u32, height: u32, bit_depth: u8) -> Result<(), String> {
    let frame = pattern(width, height, bit_depth, width * 31 + height);
    let picture = upload_picture(device, &frame).map_err(|e| format!("upload: {e}"))?;
    let expected_format = if bit_depth > 8 {
        vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
    } else {
        vk::Format::G8_B8R8_2PLANE_420_UNORM
    };
    assert_eq!(picture.format(), expected_format);
    assert_eq!(picture.bit_depth(), bit_depth);
    assert_eq!(
        picture.extent(),
        vk::Extent2D {
            width: width.next_multiple_of(2),
            height: height.next_multiple_of(2)
        }
    );
    let visible = picture.visible();
    assert_eq!(
        (
            visible.offset.x,
            visible.offset.y,
            visible.extent.width,
            visible.extent.height
        ),
        (0, 0, width, height)
    );
    assert_eq!(picture.layout(), vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    assert_ne!(picture.ready().semaphore, vk::Semaphore::null());
    // The upload's point passes by itself.
    let ready = picture.ready();
    if !device
        .wait_semaphore(ready.semaphore, ready.value, Some(Duration::from_secs(10)))
        .map_err(|e| format!("wait: {e}"))?
    {
        return Err("the upload did not finish".to_owned());
    }
    let back = picture.read_back().map_err(|e| format!("read_back: {e}"))?;
    assert_eq!(picture.layout(), vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
    if back != frame {
        let at = support::first_difference(&back.to_bytes(), &frame.to_bytes());
        return Err(format!(
            "{width}×{height} at {bit_depth} bits: read back differs at byte {at:?}"
        ));
    }
    // A second read from the new layout, after a consumer's layout change.
    picture.set_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
    let again = picture.read_back().map_err(|e| format!("read_back: {e}"))?;
    assert_eq!(again, frame);
    // Pictures have distinct ids.
    let other = upload_picture(device, &frame).map_err(|e| format!("upload: {e}"))?;
    assert_ne!(other.id(), picture.id());
    Ok(())
}

fn uploads_round_trip(device: &VideoDevice) -> Result<(), String> {
    for (width, height) in [(256, 144), (34, 18), (33, 17), (2, 2), (1, 1)] {
        round_trip(device, width, height, 8)?;
        round_trip(device, width, height, 10)?;
    }
    Ok(())
}

fn uploads_reject_bad_frames(device: &VideoDevice) -> Result<(), String> {
    let mut frame = pattern(16, 16, 8, 1);
    frame.chroma.pop();
    assert!(matches!(
        upload_picture(device, &frame),
        Err(DecodeError::Unsupported(_))
    ));
    let mut frame = pattern(16, 16, 8, 1);
    frame.bit_depth = 12;
    assert!(matches!(
        upload_picture(device, &frame),
        Err(DecodeError::Unsupported(_))
    ));
    let frame = PlanarFrame {
        width: 0,
        height: 4,
        bit_depth: 8,
        luma: Vec::new(),
        chroma: Vec::new(),
    };
    assert!(matches!(
        upload_picture(device, &frame),
        Err(DecodeError::Unsupported(_))
    ));
    Ok(())
}

fn timeline_waits(device: &VideoDevice) -> Result<(), String> {
    let mut timeline = vk::SemaphoreTypeCreateInfo::default()
        .semaphore_type(vk::SemaphoreType::TIMELINE)
        .initial_value(0);
    let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
    // SAFETY: valid creation parameters on the test's device.
    let semaphore = unsafe { device.device().create_semaphore(&info, None) }
        .map_err(|e| format!("semaphore: {e}"))?;
    let result = (|| {
        if device
            .wait_semaphore(semaphore, 1, Some(Duration::ZERO))
            .map_err(|e| e.to_string())?
        {
            return Err("an unsignalled point counted as passed".to_owned());
        }
        if device
            .wait_semaphore(semaphore, 1, Some(Duration::from_millis(20)))
            .map_err(|e| e.to_string())?
        {
            return Err("an unsignalled point counted as passed".to_owned());
        }
        let signal = vk::SemaphoreSignalInfo::default()
            .semaphore(semaphore)
            .value(2);
        // SAFETY: a host signal of the test's own timeline.
        unsafe { device.device().signal_semaphore(&signal) }.map_err(|e| e.to_string())?;
        if !device
            .wait_semaphore(semaphore, 1, None)
            .map_err(|e| e.to_string())?
        {
            return Err("a signalled point did not pass".to_owned());
        }
        // A picture released on this timeline is destroyed once it passes.
        let picture = upload_picture(device, &pattern(8, 8, 8, 3)).map_err(|e| e.to_string())?;
        picture.add_release(hypertk_video::decode::SemaphorePoint {
            semaphore,
            value: 3,
        });
        picture.add_release(hypertk_video::decode::SemaphorePoint {
            semaphore,
            value: 2,
        });
        drop(picture);
        let signal = vk::SemaphoreSignalInfo::default()
            .semaphore(semaphore)
            .value(3);
        // SAFETY: as above.
        unsafe { device.device().signal_semaphore(&signal) }.map_err(|e| e.to_string())?;
        device.wait_idle().map_err(|e| e.to_string())?;
        Ok(())
    })();
    // SAFETY: nothing waits on it any more (the device is idle and the
    // picture's deferred destruction ran in wait_idle).
    unsafe { device.device().destroy_semaphore(semaphore, None) };
    result
}

/// The `StreamFormat::level` units of a vulkaninfo level name
/// (`STD_VIDEO_H264_LEVEL_IDC_5_2`, `STD_VIDEO_H265_LEVEL_IDC_6_1`,
/// `STD_VIDEO_AV1_LEVEL_7_3`).
fn vulkaninfo_level(codec: Codec, name: &str) -> Option<u8> {
    let mut parts = name.rsplit('_');
    let minor: u8 = parts.next()?.parse().ok()?;
    let major: u8 = parts.next()?.parse().ok()?;
    Some(match codec {
        Codec::H264 => major * 10 + minor,
        Codec::H265 => major * 30 + minor * 3,
        Codec::Av1 => (major - 2) * 4 + minor,
    })
}

fn capabilities_match_vulkaninfo(ctx: &Context, device: &VideoDevice) -> Result<(), String> {
    let caps = device.capabilities();
    for p in &caps.profiles {
        eprintln!(
            "  {} {} {}-bit: level ≤ {}, {:?}..{:?}, {} slots, {} refs, coincide {}, distinct {}, \
             separate {}, grain {}, {:?}/{:?}",
            p.codec,
            p.profile,
            p.bit_depth,
            p.max_level,
            p.min_coded_extent,
            p.max_coded_extent,
            p.max_dpb_slots,
            p.max_active_references,
            p.coincide,
            p.distinct,
            p.separate_reference_images,
            p.film_grain,
            p.output_format,
            p.dpb_format
        );
        let format = if p.bit_depth > 8 {
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
        } else {
            vk::Format::G8_B8R8_2PLANE_420_UNORM
        };
        assert_eq!(p.output_format, format);
        assert_eq!(p.dpb_format, format);
        assert!(p.coincide || p.distinct);
    }
    // Every codec decodes at 8 bits, and H.265 and AV1 at 10 bits, on the
    // GPUs this crate targets; what is listed must come from the driver.
    for (codec, profile, bits) in [
        (Codec::H264, 100, 8),
        (Codec::H265, 1, 8),
        (Codec::H265, 2, 10),
        (Codec::Av1, 0, 8),
        (Codec::Av1, 0, 10),
    ] {
        if caps.find(codec, profile, bits).is_none() {
            return Err(format!(
                "{codec} profile {profile} at {bits} bits is not listed"
            ));
        }
    }
    let Some(listed) = decode_support::vulkaninfo_profiles(&ctx.info().name) else {
        support::skip("vulkaninfo is missing or lists nothing for the device (comparison)");
        return Ok(());
    };
    let find =
        |title: &str| -> Option<&VulkaninfoProfile> { listed.iter().find(|p| p.title == title) };
    for (codec, profile, bits) in [
        (Codec::H264, 66, 8),
        (Codec::H264, 77, 8),
        (Codec::H264, 100, 8),
        (Codec::H264, 110, 10),
        (Codec::H265, 1, 8),
        (Codec::H265, 2, 10),
        (Codec::Av1, 0, 8),
        (Codec::Av1, 0, 10),
    ] {
        let mut title = decode_support::vulkaninfo_title(codec, profile, bits)
            .ok_or("a profile without a title")?;
        let entry = caps.find(codec, profile, bits);
        if codec == Codec::Av1 && entry.is_some_and(|e| !e.film_grain) {
            title = title.replace("with film grain", "without film grain");
        }
        let reported = find(&title);
        match (entry, reported) {
            (None, None) => continue,
            (Some(_), None) => {
                return Err(format!("{title}: listed by the crate, not by vulkaninfo"));
            }
            (None, Some(_)) => {
                return Err(format!("{title}: listed by vulkaninfo, not by the crate"));
            }
            (Some(entry), Some(reported)) => {
                let number = |key: &str| -> Option<u32> { reported.values.get(key)?.parse().ok() };
                assert_eq!(Some(entry.max_dpb_slots), number("maxDpbSlots"), "{title}");
                assert_eq!(
                    Some(entry.max_active_references),
                    number("maxActiveReferencePictures"),
                    "{title}"
                );
                assert_eq!(entry.min_coded_extent, reported.min_coded_extent, "{title}");
                assert_eq!(entry.max_coded_extent, reported.max_coded_extent, "{title}");
                let has = |flag: &str| reported.flags.iter().any(|f| f == flag);
                assert_eq!(
                    entry.separate_reference_images,
                    has("VIDEO_CAPABILITY_SEPARATE_REFERENCE_IMAGES_BIT_KHR"),
                    "{title}"
                );
                assert_eq!(
                    entry.coincide,
                    has("VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_COINCIDE_BIT_KHR"),
                    "{title}"
                );
                assert_eq!(
                    entry.distinct,
                    has("VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_DISTINCT_BIT_KHR"),
                    "{title}"
                );
                let level_key = match codec {
                    Codec::Av1 => "maxLevel",
                    _ => "maxLevelIdc",
                };
                let level = reported
                    .values
                    .get(level_key)
                    .and_then(|name| vulkaninfo_level(codec, name));
                assert_eq!(Some(entry.max_level), level, "{title}");
                if codec == Codec::Av1 {
                    assert_eq!(
                        reported.values.get("filmGrainSupport").map(String::as_str),
                        Some(if entry.film_grain { "true" } else { "false" }),
                        "{title}"
                    );
                }
                eprintln!("  {title}: matches vulkaninfo");
            }
        }
    }
    Ok(())
}

fn check_reasons_on_the_device(device: &VideoDevice) -> Result<(), String> {
    let caps = device.capabilities();
    let high = caps.find(Codec::H264, 100, 8).ok_or("no H.264 High")?;
    let format = StreamFormat {
        codec: Codec::H264,
        profile: 100,
        level: 40,
        bit_depth: 8,
        chroma_format: ChromaFormat::Yuv420,
        coded_width: 1920,
        coded_height: 1088,
        interlaced: false,
    };
    assert_eq!(caps.check(&format).copied(), Ok(*high));
    let big = StreamFormat {
        coded_width: high.max_coded_extent.0 + 16,
        coded_height: high.max_coded_extent.1,
        ..format
    };
    assert_eq!(
        caps.check(&big).unwrap_err(),
        format!(
            "{}×{} is outside the graphics hardware's sizes for H.264 ({}×{} to {}×{})",
            big.coded_width,
            big.coded_height,
            high.min_coded_extent.0,
            high.min_coded_extent.1,
            high.max_coded_extent.0,
            high.max_coded_extent.1
        )
    );
    let interlaced = StreamFormat {
        interlaced: true,
        ..format
    };
    assert_eq!(
        caps.check(&interlaced).unwrap_err(),
        "interlaced video is not supported"
    );
    let high444 = StreamFormat {
        profile: 244,
        chroma_format: ChromaFormat::Yuv420,
        ..format
    };
    assert_eq!(
        caps.check(&high444).unwrap_err(),
        "the graphics hardware cannot decode H.264 High 4:4:4 at 8 bits"
    );
    let above = StreamFormat {
        level: high.max_level + 1,
        ..format
    };
    if above.level <= 62 {
        let reason = caps.check(&above).unwrap_err();
        assert!(reason.starts_with("the graphics hardware cannot decode H.264 at level "));
    }
    // Baseline streams use the (constrained) Baseline entry.
    let baseline = StreamFormat {
        profile: 66,
        ..format
    };
    assert_eq!(caps.check(&baseline).map(|p| p.profile), Ok(66));
    Ok(())
}

fn sessions_for_every_profile(device: &VideoDevice) -> Result<(), String> {
    let caps = device.capabilities().clone();
    for p in &caps.profiles {
        let dpb_slots = p.max_dpb_slots.min(9);
        let config = SessionConfig {
            codec: p.codec,
            profile: p.profile,
            bit_depth: p.bit_depth,
            max_coded_extent: (250.max(p.min_coded_extent.0), 140.max(p.min_coded_extent.1)),
            dpb_slots,
            max_active_references: (dpb_slots - 1).min(p.max_active_references),
            output_pictures: dpb_slots + 4,
            film_grain: false,
        };
        let session = DecodeSession::new(device, &config)
            .map_err(|e| format!("{} {} {}-bit: {e}", p.codec, p.profile, p.bit_depth))?;
        assert_eq!(session.config(), &config);
        assert_eq!(session.free_outputs(), config.output_pictures);
        assert!(session.wait_for_output(Duration::ZERO));
        session.wait_idle().map_err(|e| e.to_string())?;
        drop(session);
        // Limits of the profile are refused.
        let too_many = SessionConfig {
            dpb_slots: p.max_dpb_slots + 1,
            ..config
        };
        assert!(matches!(
            DecodeSession::new(device, &too_many),
            Err(DecodeError::Unsupported(_))
        ));
        let too_big = SessionConfig {
            max_coded_extent: (p.max_coded_extent.0 + 64, p.max_coded_extent.1),
            ..config
        };
        assert!(matches!(
            DecodeSession::new(device, &too_big),
            Err(DecodeError::Unsupported(_))
        ));
    }
    let unknown = SessionConfig {
        codec: Codec::H264,
        profile: 244,
        bit_depth: 8,
        max_coded_extent: (256, 144),
        dpb_slots: 5,
        max_active_references: 4,
        output_pictures: 9,
        film_grain: false,
    };
    match DecodeSession::new(device, &unknown) {
        Err(DecodeError::Unsupported(reason)) => {
            assert!(reason.contains("H.264 High 4:4:4"), "{reason}");
        }
        other => return Err(format!("H.264 High 4:4:4 gave {:?}", other.map(|_| ()))),
    }
    device.wait_idle().map_err(|e| e.to_string())?;
    Ok(())
}

fn main() {
    let Some(real) = decode_support::select_device() else {
        return;
    };
    hypertk_core::log::init_for_tests();
    let ctx = decode_support::context(real);
    let device = VideoDevice::new(&ctx).expect("the video device");
    println!(
        "decode_device on {} ({})",
        ctx.info().name,
        if real { "real GPU" } else { "lavapipe" }
    );
    let mut cases: Vec<Case<'_>> = vec![
        (
            "device_creation",
            Box::new(|| device_creation(&ctx, &device, real)),
        ),
        (
            "uploads_round_trip",
            Box::new(|| uploads_round_trip(&device)),
        ),
        (
            "uploads_reject_bad_frames",
            Box::new(|| uploads_reject_bad_frames(&device)),
        ),
        ("timeline_waits", Box::new(|| timeline_waits(&device))),
    ];
    if real {
        cases.push((
            "capabilities_match_vulkaninfo",
            Box::new(|| capabilities_match_vulkaninfo(&ctx, &device)),
        ));
        cases.push((
            "check_reasons_on_the_device",
            Box::new(|| check_reasons_on_the_device(&device)),
        ));
        cases.push((
            "sessions_for_every_profile",
            Box::new(|| sessions_for_every_profile(&device)),
        ));
    } else {
        cases.push((
            "no_decoder_without_decode_queue",
            Box::new(|| no_decoder_without_decode_queue(&device)),
        ));
    }
    let failed = run_cases(&cases);
    drop(cases);
    drop(device);
    drop(ctx);
    if failed > 0 {
        std::process::exit(1);
    }
}
