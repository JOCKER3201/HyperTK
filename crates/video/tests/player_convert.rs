// HyperTK, no upstream counterpart: the player's converter
// (src/player/convert.rs, src/player/peak.rs) on uploaded pictures with
// known Y′CbCr values, on lavapipe (the real GPU with
// HYPERTK_TEST_REAL_GPU=1). Expected values come from tests/player_support
// (H.273, BT.709, BT.2020, BT.2087, ST 2084, BT.2100, BT.2390 written out
// independently). `harness = false`: the cases run one after another in
// `main`, after lavapipe was selected.

mod player_support;

use hypertk_render::testing::Driver;
use hypertk_video::decode::{PlanarFrame, VideoDevice, upload_picture};
use hypertk_video::player::convert::TARGET_FORMATS;
use hypertk_video::player::{
    ConvertParams, Converter, FillMode, HdrMode, HdrSettings, OutputPath, ToneMapping,
};
use hypertk_video::{
    ChromaLocation, ColorInfo, ColorPrimaries, ContentLightLevel, HdrMetadata, MatrixCoefficients,
    TransferCharacteristics,
};
use hyperwm_vulkan::{Context, ContextOptions, vk};
use player_support::*;

struct Gpu {
    device: VideoDevice,
    converter: Converter,
}

impl Gpu {
    fn convert(
        &mut self,
        frame: &PlanarFrame,
        params: &ConvertParams,
        size: (u32, u32),
        format: vk::Format,
    ) -> Vec<u8> {
        let picture = upload_picture(&self.device, frame).expect("upload");
        let pixels = self
            .converter
            .convert_to_pixels(&picture, params, size.0, size.1, format)
            .expect("convert");
        assert_eq!(pixels.len(), (size.0 * size.1 * 4) as usize);
        pixels
    }
}

fn color(
    primaries: ColorPrimaries,
    transfer: TransferCharacteristics,
    matrix: MatrixCoefficients,
    full_range: bool,
) -> ColorInfo {
    ColorInfo {
        primaries,
        transfer,
        matrix,
        full_range,
        chroma_location: ChromaLocation::Left,
    }
}

fn bt709() -> ColorInfo {
    color(
        ColorPrimaries::Bt709,
        TransferCharacteristics::Bt709,
        MatrixCoefficients::Bt709,
        false,
    )
}

fn pq(peak: Option<u16>) -> (ColorInfo, HdrMetadata) {
    (
        color(
            ColorPrimaries::Bt2020,
            TransferCharacteristics::Pq,
            MatrixCoefficients::Bt2020Ncl,
            false,
        ),
        HdrMetadata {
            mastering: None,
            content_light: peak.map(|max_cll| ContentLightLevel {
                max_cll,
                max_fall: 0,
            }),
        },
    )
}

fn params(color: ColorInfo, path: OutputPath) -> ConvertParams {
    ConvertParams {
        color,
        hdr: HdrMetadata::default(),
        path,
        settings: HdrSettings {
            peak_detection: false,
            ..HdrSettings::default()
        },
        fill: FillMode::Stretch,
        sample_aspect: (1, 1),
        dither: false,
    }
}

const TEN: vk::Format = vk::Format::A2B10G10R10_UNORM_PACK32;
const EIGHT: vk::Format = vk::Format::R8G8B8A8_UNORM;

/// Four quadrants of 32×32 with their own colour: H.273 limited range,
/// BT.709 matrix, into each 8-bit and 10-bit target format.
fn quadrants_bt709(gpu: &mut Gpu) {
    let colours: [(u16, u16, u16); 4] = [
        (180, 100, 160),
        (60, 200, 90),
        (235, 128, 128),
        (16, 128, 128),
    ];
    let quadrant = |x: u32, y: u32| ((y / 32) * 2 + x / 32) as usize;
    let frame = frame(
        64,
        64,
        8,
        |x, y| colours[quadrant(x, y)].0,
        |cx, cy| {
            let c = colours[quadrant(cx * 2, cy * 2)];
            (c.1, c.2)
        },
    );
    for format in TARGET_FORMATS {
        let bits = if format == EIGHT || format == vk::Format::B8G8R8A8_UNORM {
            8
        } else {
            10
        };
        let pixels = gpu.convert(&frame, &params(bt709(), OutputPath::Sdr), (64, 64), format);
        for (index, &ycc) in colours.iter().enumerate() {
            let rgb = to_rgb(normalise(ycc, 8, false, false), BT709.0, BT709.1);
            let want = rgb.map(|v| code(v, bits));
            let (x0, y0) = ((index as u32 % 2) * 32, (index as u32 / 2) * 32);
            // The quadrant's inside (chroma is interpolated at the edges).
            for y in (y0 + 3)..(y0 + 29) {
                for x in (x0 + 3)..(x0 + 29) {
                    let got = pixel(&pixels, 64, x, y, format);
                    assert_near(
                        got,
                        want,
                        1,
                        &format!("{format:?} quadrant {index} at ({x}, {y})"),
                    );
                    assert_eq!(got[3], if bits == 8 { 255 } else { 3 }, "alpha");
                }
            }
        }
    }
}

/// Small pictures without a matrix use BT.601; full range.
fn unspecified_full_range_is_bt601(gpu: &mut Gpu) {
    let ycc = (140, 90, 170);
    let info = color(
        ColorPrimaries::Unspecified,
        TransferCharacteristics::Unspecified,
        MatrixCoefficients::Unspecified,
        true,
    );
    let pixels = gpu.convert(
        &uniform(32, 32, 8, ycc),
        &params(info, OutputPath::Sdr),
        (32, 32),
        TEN,
    );
    let want = to_rgb(normalise(ycc, 8, true, false), BT601.0, BT601.1).map(|v| code(v, 10));
    for (x, y) in [(0, 0), (16, 16), (31, 31)] {
        assert_near(pixel(&pixels, 32, x, y, TEN), want, 1, "BT.601 full range");
    }
}

/// The identity matrix reads G, B, R (all three quantised as luma).
fn identity_matrix(gpu: &mut Gpu) {
    let ycc = (200, 50, 120); // G, B, R
    let info = color(
        ColorPrimaries::Bt709,
        TransferCharacteristics::Bt709,
        MatrixCoefficients::Identity,
        false,
    );
    let pixels = gpu.convert(
        &uniform(16, 16, 8, ycc),
        &params(info, OutputPath::Sdr),
        (16, 16),
        TEN,
    );
    let [g, b, r] = normalise(ycc, 8, false, true);
    let want = [r, g, b].map(|v| code(v, 10));
    assert_near(pixel(&pixels, 16, 8, 8, TEN), want, 1, "identity");
}

/// 10-bit BT.2020 SDR content: BT.2020 → BT.709 in linear light (BT.1886
/// gamma 2.4).
fn bt2020_sdr_ten_bit(gpu: &mut Gpu) {
    let ycc = (500, 400, 640);
    let info = color(
        ColorPrimaries::Bt2020,
        TransferCharacteristics::Bt2020Ten,
        MatrixCoefficients::Bt2020Ncl,
        false,
    );
    for format in [TEN, vk::Format::A2R10G10B10_UNORM_PACK32] {
        let pixels = gpu.convert(
            &uniform(32, 32, 10, ycc),
            &params(info, OutputPath::Sdr),
            (32, 32),
            format,
        );
        let rgb = to_rgb(normalise(ycc, 10, false, false), BT2020.0, BT2020.1);
        let linear = bt2020_to_bt709(rgb.map(|v| v.max(0.0).powf(2.4)));
        let want = linear.map(|v| code(v.max(0.0).powf(1.0 / 2.4), 10));
        assert_near(pixel(&pixels, 32, 16, 16, format), want, 1, "BT.2020 SDR");
    }
}

/// Fit, crop and stretch of a 16:9 picture in a 4:3 target, and the
/// sample aspect ratio.
fn fill_modes(gpu: &mut Gpu) {
    let red = (63, 102, 240); // BT.709 limited red
    let frame = uniform(64, 36, 8, red);
    let mut p = params(bt709(), OutputPath::Sdr);
    let red_code = to_rgb(normalise(red, 8, false, false), BT709.0, BT709.1).map(|v| code(v, 8));
    let check = |pixels: &[u8], picture_rows: std::ops::Range<u32>| {
        for y in 0..48 {
            for x in [0u32, 31, 63] {
                let got = pixel(pixels, 64, x, y, EIGHT);
                if picture_rows.contains(&y) {
                    if y > picture_rows.start && y + 1 < picture_rows.end {
                        assert_near(got, red_code, 1, &format!("picture at ({x}, {y})"));
                    }
                } else {
                    assert_eq!(got, [0, 0, 0, 255], "bar at ({x}, {y})");
                }
            }
        }
    };
    p.fill = FillMode::Fit;
    check(&gpu.convert(&frame, &p, (64, 48), EIGHT), 6..42);
    p.fill = FillMode::Crop;
    check(&gpu.convert(&frame, &p, (64, 48), EIGHT), 0..48);
    p.fill = FillMode::Stretch;
    check(&gpu.convert(&frame, &p, (64, 48), EIGHT), 0..48);
    // 48×36 samples of 4:3 show as 64×36.
    p.fill = FillMode::Fit;
    p.sample_aspect = (4, 3);
    check(
        &gpu.convert(&uniform(48, 36, 8, red), &p, (64, 48), EIGHT),
        6..42,
    );
    // A tall target: bars left and right.
    p.sample_aspect = (1, 1);
    let pixels = gpu.convert(&frame, &p, (32, 64), EIGHT);
    // 64×36 into 32×64: 32×18 at y = 23.
    assert_eq!(pixel(&pixels, 32, 16, 10, EIGHT), [0, 0, 0, 255]);
    assert_near(
        pixel(&pixels, 32, 16, 31, EIGHT),
        red_code,
        1,
        "tall target",
    );
    assert_eq!(pixel(&pixels, 32, 16, 50, EIGHT), [0, 0, 0, 255]);
}

/// 4×4 ordered dithering of 8-bit targets.
fn dither_pattern(gpu: &mut Gpu) {
    // Y′ = (100 − 16) / 219 → 97.808 on 8 bits.
    let grey = (100, 128, 128);
    let value = (100.0 - 16.0) / 219.0 * 255.0;
    let bayer = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut p = params(bt709(), OutputPath::Sdr);
    p.dither = true;
    let pixels = gpu.convert(&uniform(16, 16, 8, grey), &p, (16, 16), EIGHT);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let offset = (f64::from(bayer[(y % 4) as usize][(x % 4) as usize]) + 0.5) / 16.0 - 0.5;
            let want = (value + offset).round() as u32;
            let got = pixel(&pixels, 16, x, y, EIGHT);
            assert_eq!(got[..3], [want; 3], "({x}, {y})");
        }
    }
    // Without dithering: the nearest code everywhere; 10-bit targets are
    // never dithered.
    p.dither = false;
    let pixels = gpu.convert(&uniform(16, 16, 8, grey), &p, (16, 16), EIGHT);
    assert!(pixels.chunks(4).all(|px| px[..3] == [98, 98, 98]));
    p.dither = true;
    let pixels = gpu.convert(&uniform(16, 16, 8, grey), &p, (16, 16), TEN);
    let want = code((100.0 - 16.0) / 219.0, 10);
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(pixel(&pixels, 16, x, y, TEN)[..3], [want; 3]);
        }
    }
}

/// A ramp of PQ greys: one 8-pixel bar per luminance.
const RAMP: [f64; 8] = [0.5, 10.0, 50.0, 100.0, 203.0, 500.0, 1000.0, 3000.0];

fn ramp_frame() -> PlanarFrame {
    frame(
        64,
        8,
        10,
        |x, _| pq_code(RAMP[(x / 8) as usize]),
        |_, _| (512, 512),
    )
}

/// HDR content tone mapped to SDR: every curve, the metadata's peak.
fn tone_mapped_pq_ramp(gpu: &mut Gpu) {
    let (info, hdr) = pq(Some(1000));
    for (curve, name) in [
        (ToneMapping::Auto, "bt.2390"),
        (ToneMapping::Bt2390, "bt.2390"),
        (ToneMapping::Reinhard, "reinhard"),
        (ToneMapping::Hable, "hable"),
        (ToneMapping::Clip, "clip"),
    ] {
        let mut p = params(info, OutputPath::ToneMapped);
        p.hdr = hdr;
        p.settings.tone_mapping = curve;
        let pixels = gpu.convert(&ramp_frame(), &p, (64, 8), TEN);
        for (bar, &nits) in RAMP.iter().enumerate() {
            let actual = pq_code_nits(pq_code(nits));
            let mapped = tone(actual, name, 1000.0, 203.0);
            let rgb = bt2020_to_bt709([mapped; 3]);
            let want = rgb.map(|v| code((v.max(0.0) / 203.0).powf(1.0 / 2.2), 10));
            let x = bar as u32 * 8 + 4;
            assert_near(
                pixel(&pixels, 64, x, 4, TEN),
                want,
                1,
                &format!("{name}, {nits} cd/m²"),
            );
        }
    }
}

/// HDR passthrough: PQ out, compressed to the target peak with BT.2390 when
/// the content is brighter; HLG converted to PQ.
fn passthrough(gpu: &mut Gpu) {
    let settings = HdrSettings {
        mode: HdrMode::Passthrough,
        peak_nits: 1000,
        tone_mapping: ToneMapping::Auto,
        peak_detection: false,
    };
    // Content within the target: the codes pass unchanged.
    let (info, hdr) = pq(Some(1000));
    let mut p = params(info, OutputPath::Passthrough);
    p.hdr = hdr;
    p.settings = settings;
    let pixels = gpu.convert(&ramp_frame(), &p, (64, 8), TEN);
    for (bar, &nits) in RAMP.iter().enumerate() {
        let d = pq_code(nits);
        let want = code((f64::from(d) - 64.0) / 876.0, 10);
        assert_near(
            pixel(&pixels, 64, bar as u32 * 8 + 4, 4, TEN),
            [want; 3],
            1,
            &format!("passthrough {nits} cd/m²"),
        );
    }
    // 4000 cd/m² content on a 1000 cd/m² target.
    let (info, hdr) = pq(Some(4000));
    p.color = info;
    p.hdr = hdr;
    let pixels = gpu.convert(&ramp_frame(), &p, (64, 8), TEN);
    for (bar, &nits) in RAMP.iter().enumerate() {
        let actual = pq_code_nits(pq_code(nits));
        let want = code(nits_to_pq(bt2390(actual, 4000.0, 1000.0)), 10);
        assert_near(
            pixel(&pixels, 64, bar as u32 * 8 + 4, 4, TEN),
            [want; 3],
            1,
            &format!("compressed {nits} cd/m²"),
        );
    }
    // HLG: inverse OETF, OOTF for 1000 cd/m², PQ.
    let signals: [f64; 6] = [0.1, 0.3, 0.5, 0.75, 0.9, 1.0];
    let hlg = frame(
        48,
        8,
        10,
        |x, _| (64.0 + 876.0 * signals[(x / 8) as usize]).round() as u16,
        |_, _| (512, 512),
    );
    p.color = color(
        ColorPrimaries::Bt2020,
        TransferCharacteristics::Hlg,
        MatrixCoefficients::Bt2020Ncl,
        false,
    );
    p.hdr = HdrMetadata::default();
    let pixels = gpu.convert(&hlg, &p, (48, 8), TEN);
    for (bar, &signal) in signals.iter().enumerate() {
        let d = (64.0 + 876.0 * signal).round();
        let nits = hlg_grey_to_nits((d - 64.0) / 876.0);
        let want = code(nits_to_pq(nits), 10);
        assert_near(
            pixel(&pixels, 48, bar as u32 * 8 + 4, 4, TEN),
            [want; 3],
            1,
            &format!("HLG {signal}"),
        );
    }
}

/// Peak detection on synthetic frames: block maxima, averages, smoothing,
/// scene changes and resets.
fn peak_detection(gpu: &mut Gpu) {
    let (info, hdr) = pq(Some(1000));
    let mut p = params(info, OutputPath::ToneMapped);
    p.hdr = hdr;
    p.settings.peak_detection = true;
    // `bright` in the 8×8 block at (1, 2), `base` elsewhere.
    let scene = |base: f64, bright: f64, width: u32, height: u32| {
        frame(
            width,
            height,
            10,
            move |x, y| {
                if x / 8 == 1 && y / 8 == 2 {
                    pq_code(bright)
                } else {
                    pq_code(base)
                }
            },
            |_, _| (512, 512),
        )
    };
    let expect = |base: f64, bright: f64, width: u32, height: u32| {
        let (b, h) = (pq_code_nits(pq_code(base)), pq_code_nits(pq_code(bright)));
        let pixels = f64::from(width * height);
        (h.max(b), (64.0 * h + (pixels - 64.0) * b) / pixels)
    };
    let rel = |a: f32, b: f64| (f64::from(a) - b).abs() <= b.abs() * 2e-3 + 1e-3;

    gpu.converter.reset_peak();
    gpu.convert(&scene(100.0, 1000.0, 64, 64), &p, (64, 64), TEN);
    let state = gpu.converter.peak().expect("peak");
    let (fp, fa) = expect(100.0, 1000.0, 64, 64);
    assert!(rel(state.frame_peak, fp), "{state:?} vs {fp}");
    assert!(rel(state.frame_average, fa), "{state:?} vs {fa}");
    assert!(rel(state.peak, fp) && rel(state.average, fa), "{state:?}");
    assert_eq!(state.frames, 1);

    // A similar frame: exponential smoothing over 20 frames.
    gpu.convert(&scene(110.0, 500.0, 64, 64), &p, (64, 64), TEN);
    let second = gpu.converter.peak().expect("peak");
    let (fp2, fa2) = expect(110.0, 500.0, 64, 64);
    assert!(
        rel(second.frame_peak, fp2) && rel(second.frame_average, fa2),
        "{second:?}"
    );
    assert!(rel(second.peak, fp + (fp2 - fp) / 20.0), "{second:?}");
    assert!(rel(second.average, fa + (fa2 - fa) / 20.0), "{second:?}");
    assert_eq!(second.frames, 2);

    // The same picture again is not measured twice.
    let picture = upload_picture(&gpu.device, &scene(110.0, 500.0, 64, 64)).expect("upload");
    for _ in 0..2 {
        gpu.converter
            .convert_to_pixels(&picture, &p, 64, 64, TEN)
            .expect("convert");
    }
    assert_eq!(gpu.converter.peak().expect("peak").frames, 3);

    // A scene change (the average more than doubles): taken as measured.
    gpu.convert(&scene(1000.0, 1000.0, 64, 64), &p, (64, 64), TEN);
    let change = gpu.converter.peak().expect("peak");
    let (fp3, fa3) = expect(1000.0, 1000.0, 64, 64);
    assert!(
        rel(change.peak, fp3) && rel(change.average, fa3),
        "{change:?}"
    );

    // A reset: the next frame sets the state.
    gpu.converter.reset_peak();
    gpu.convert(&scene(20.0, 300.0, 64, 64), &p, (64, 64), TEN);
    let reset = gpu.converter.peak().expect("peak");
    let (fp4, fa4) = expect(20.0, 300.0, 64, 64);
    assert!(rel(reset.peak, fp4) && rel(reset.average, fa4), "{reset:?}");
    assert_eq!(reset.frames, 1);

    // Partial blocks at the right and bottom edges average what they have:
    // a 60×60 picture whose last four columns are bright.
    gpu.converter.reset_peak();
    let edge = frame(
        60,
        60,
        10,
        |x, _| {
            if x >= 56 {
                pq_code(800.0)
            } else {
                pq_code(50.0)
            }
        },
        |_, _| (512, 512),
    );
    gpu.convert(&edge, &p, (60, 60), TEN);
    let state = gpu.converter.peak().expect("peak");
    let (dim, lit) = (pq_code_nits(pq_code(50.0)), pq_code_nits(pq_code(800.0)));
    assert!(rel(state.frame_peak, lit), "{state:?}");
    assert!(
        rel(state.frame_average, (4.0 * lit + 56.0 * dim) / 60.0),
        "{state:?}"
    );

    // The detected peak is the tone curve's source peak: a frame whose
    // brightest block is 400 cd/m² maps 400 to SDR white (BT.2390).
    gpu.converter.reset_peak();
    let flat = scene(400.0, 400.0, 64, 64);
    let pixels = gpu.convert(&flat, &p, (64, 64), TEN);
    let actual = pq_code_nits(pq_code(400.0));
    let mapped = tone(actual, "bt.2390", actual, 203.0);
    let want = bt2020_to_bt709([mapped; 3]).map(|v| code((v / 203.0).powf(1.0 / 2.2), 10));
    assert_near(pixel(&pixels, 64, 40, 40, TEN), want, 2, "detected peak");
}

/// Wrong target formats and empty sizes.
fn arguments(gpu: &mut Gpu) {
    let picture = upload_picture(&gpu.device, &uniform(8, 8, 8, (128, 128, 128))).expect("upload");
    let p = params(bt709(), OutputPath::Sdr);
    assert!(
        gpu.converter
            .convert_to_pixels(&picture, &p, 8, 8, vk::Format::R16G16B16A16_SFLOAT)
            .is_err()
    );
    assert!(
        gpu.converter
            .convert_to_pixels(&picture, &p, 0, 8, EIGHT)
            .expect("empty")
            .is_empty()
    );
}

fn main() {
    // SAFETY: first in main, while the process is single-threaded.
    let real = match unsafe { hypertk_render::testing::select_driver() } {
        Driver::RealGpu => true,
        Driver::Lavapipe => false,
        Driver::Missing => {
            println!("skipped: lavapipe (Mesa's software Vulkan) is not installed");
            return;
        }
    };
    let ctx = match Context::new(&ContextOptions {
        application_name: "hypertk-video converter tests".into(),
        allow_software: !real,
        ..ContextOptions::default()
    }) {
        Ok(ctx) => ctx,
        Err(e) => {
            println!("skipped: no Vulkan device ({e})");
            return;
        }
    };
    println!("device: {}", ctx.info().name);
    let device = match VideoDevice::new(&ctx) {
        Ok(device) => device,
        Err(e) => {
            println!("skipped: no video device ({e})");
            return;
        }
    };
    let converter = Converter::new(&device).expect("converter");
    let mut gpu = Gpu { device, converter };
    let mut results = Results::default();
    results.run("quadrants_bt709", || quadrants_bt709(&mut gpu));
    results.run("unspecified_full_range_is_bt601", || {
        unspecified_full_range_is_bt601(&mut gpu)
    });
    results.run("identity_matrix", || identity_matrix(&mut gpu));
    results.run("bt2020_sdr_ten_bit", || bt2020_sdr_ten_bit(&mut gpu));
    results.run("fill_modes", || fill_modes(&mut gpu));
    results.run("dither_pattern", || dither_pattern(&mut gpu));
    results.run("tone_mapped_pq_ramp", || tone_mapped_pq_ramp(&mut gpu));
    results.run("passthrough", || passthrough(&mut gpu));
    results.run("peak_detection", || peak_detection(&mut gpu));
    results.run("arguments", || arguments(&mut gpu));
    drop(gpu);
    results.finish();
}
