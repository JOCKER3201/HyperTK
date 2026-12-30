// HyperTK, no upstream counterpart: the player's HDR rules and curves
// (src/player/hdr.rs). Expected values: the anchors of ITU-R BT.2100 and
// BT.2408 (PQ 0.5081 ↔ 100 cd/m², 0.5807 ↔ 203, 0.7518 ↔ 1000; HLG 0.75 ↔
// 203 cd/m² on a 1000 cd/m² display), the equations of SMPTE ST 2084,
// BT.2100, BT.2390 (section 5.4.1), Reinhard et al. 2002 and Hable 2010
// implemented independently below, and mpvbackground's rules (DESIGN.md:
// HDR path only with PQ outputs, the colour manager's parametric creator,
// set_luminances, PQ and BT.2020; `set_luminances(50, peak, 203)` in the
// protocol's units).

use hypertk_present::TransferFunction;
use hypertk_video::player::hdr::{
    self, DEFAULT_CONTENT_PEAK, DEFAULT_TARGET_PEAK, HLG_DISPLAY_PEAK, PASSTHROUGH_MIN_LUMINANCE,
    SDR_REFERENCE_WHITE, curves,
};
use hypertk_video::player::{
    ColorSupport, DisplayColor, HdrMode, HdrSettings, OutputPath, ToneMapping, choose_path,
    output_peak,
};
use hypertk_video::{
    ColorInfo, ColorPrimaries, ContentLightLevel, HdrMetadata, MasteringDisplay,
    MatrixCoefficients, TransferCharacteristics,
};

/// SMPTE ST 2084, written out here from the standard.
fn pq_to_nits(e: f64) -> f64 {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let p = e.powf(1.0 / m2);
    10000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

fn nits_to_pq(l: f64) -> f64 {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let y = (l / 10000.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

/// The BT.2390 EETF (section 5.4.1), from the recommendation's text.
fn eetf(e: f64, lb: f64, lw: f64, lmin: f64, lmax: f64) -> f64 {
    let (pb, pw) = (nits_to_pq(lb), nits_to_pq(lw));
    let e1 = (e - pb) / (pw - pb);
    let min_lum = (nits_to_pq(lmin) - pb) / (pw - pb);
    let max_lum = (nits_to_pq(lmax) - pb) / (pw - pb);
    let ks = 1.5 * max_lum - 0.5;
    let b = min_lum;
    let e2 = if e1 < ks {
        e1
    } else {
        let t = (e1 - ks) / (1.0 - ks);
        (2.0 * t.powi(3) - 3.0 * t.powi(2) + 1.0) * ks
            + (t.powi(3) - 2.0 * t.powi(2) + t) * (1.0 - ks)
            + (-2.0 * t.powi(3) + 3.0 * t.powi(2)) * max_lum
    };
    let e3 = e2 + b * (1.0 - e2).powi(4);
    e3 * (pw - pb) + pb
}

fn close(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

#[test]
fn pq_matches_the_bt2100_anchors() {
    for (signal, nits) in [(0.5081, 100.0), (0.5807, 203.0), (0.7518, 1000.0)] {
        let encoded = curves::pq_inverse_eotf(nits);
        assert!(
            close(encoded, signal, 0.00005),
            "PQ({nits}) = {encoded:.5}, want {signal}"
        );
        let decoded = curves::pq_eotf(signal);
        assert!(
            close(decoded / nits, 1.0, 0.002),
            "PQ⁻¹({signal}) = {decoded}, want {nits}"
        );
    }
    assert!(close(curves::pq_eotf(1.0), 10000.0, 1e-6));
    assert!(curves::pq_eotf(0.0) < 1e-6);
    // Against the independent implementation, both ways.
    for i in 0..=100 {
        let e = f64::from(i) / 100.0;
        assert!(close(curves::pq_eotf(e), pq_to_nits(e), 1e-9 * 10000.0));
        let l = 10f64.powf(f64::from(i) / 25.0); // 1 to 10000 cd/m²
        assert!(close(curves::pq_inverse_eotf(l), nits_to_pq(l), 1e-12));
    }
}

#[test]
fn hlg_matches_bt2100_and_bt2408() {
    // 75 % HLG is 203 cd/m² on a 1000 cd/m² display (BT.2408).
    let scene = curves::hlg_inverse_oetf(0.75);
    let display = curves::hlg_ootf([scene; 3], 1000.0);
    for channel in display {
        assert!(close(channel, 203.0, 0.5), "{display:?}");
    }
    assert!(close(curves::hlg_system_gamma(1000.0), 1.2, 1e-12));
    assert!(close(
        curves::hlg_system_gamma(2000.0),
        1.2 + 0.42 * 2f64.log10(),
        1e-12
    ));
    // The OETF from BT.2100 table 5.
    let a: f64 = 0.17883277;
    let b = 1.0 - 4.0 * a;
    let c = 0.5 - a * (4.0 * a).ln();
    for i in 0..=120 {
        let e = f64::from(i) / 120.0;
        let want = if e <= 1.0 / 12.0 {
            (3.0 * e).sqrt()
        } else {
            a * (12.0 * e - b).ln() + c
        };
        assert!(close(curves::hlg_oetf(e), want, 1e-12), "{e}");
        assert!(close(curves::hlg_inverse_oetf(want), e, 1e-9), "{e}");
    }
    assert!(close(curves::hlg_oetf(1.0), 1.0, 1e-6));
    assert!(close(curves::hlg_oetf(1.0 / 12.0), 0.5, 1e-12));
    // The OOTF on a colour: Lw · Ys^(γ−1) · rgb.
    let rgb = [0.5, 0.25, 0.125];
    let ys: f64 = 0.2627 * 0.5 + 0.6780 * 0.25 + 0.0593 * 0.125;
    let out = curves::hlg_ootf(rgb, 1000.0);
    for (o, c) in out.iter().zip(rgb) {
        assert!(close(*o, 1000.0 * ys.powf(0.2) * c, 1e-9));
    }
    assert_eq!(curves::hlg_ootf([0.0; 3], 1000.0), [0.0; 3]);
}

#[test]
fn bt2390_follows_the_recommendation() {
    let cases = [
        (1000.0, 203.0),
        (4000.0, 1000.0),
        (10000.0, 600.0),
        (1000.0, 400.0),
    ];
    for (source, target) in cases {
        // The EETF's domain: from the source black (PQ(0) > 0) to its white.
        let (black, white) = (nits_to_pq(0.0), nits_to_pq(source));
        for i in 0..=50 {
            let e = black + (white - black) * f64::from(i) / 50.0;
            let got = curves::bt2390_eetf(e, 0.0, source, 0.0, target);
            let want = eetf(e, 0.0, source, 0.0, target);
            assert!(
                close(got, want, 1e-12),
                "{source}→{target} at {e}: {got} vs {want}"
            );
        }
        // The source peak lands on the target peak.
        let top = curves::bt2390_eetf(nits_to_pq(source), 0.0, source, 0.0, target);
        assert!(close(pq_to_nits(top), target, target * 1e-6));
    }
    // A raised target black lifts the shadows (b·(1 − E2)⁴).
    let e = nits_to_pq(0.01);
    let got = curves::bt2390_eetf(e, 0.0, 1000.0, 0.1, 500.0);
    assert!(close(got, eetf(e, 0.0, 1000.0, 0.1, 500.0), 1e-12));
    // The identity when the target holds the source.
    for e in [0.0, 0.3, 0.7518] {
        assert_eq!(curves::bt2390_eetf(e, 0.0, 1000.0, 0.0, 1000.0), e);
        assert_eq!(curves::bt2390_eetf(e, 0.01, 1000.0, 0.0, 4000.0), e);
    }
}

#[test]
fn reinhard_and_hable() {
    for (x, w) in [(0.5, 4.0), (1.0, 4.0), (4.0, 4.0), (2.0, 10.0)] {
        let want = x * (1.0 + x / (w * w)) / (1.0 + x);
        assert!(close(curves::reinhard(x, w), want, 1e-12));
    }
    assert!(close(curves::reinhard(4.0, 4.0), 1.0, 1e-12));
    let f = |x: f64| {
        let (a, b, c, d, e, f) = (0.15, 0.50, 0.10, 0.20, 0.02, 0.30);
        (x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f) - e / f
    };
    for (x, w) in [(0.5, 4.0), (1.0, 4.0), (4.0, 4.0), (2.0, 11.2)] {
        assert!(close(curves::hable(x, w), f(x) / f(w), 1e-12));
    }
    assert!(close(curves::hable(4.0, 4.0), 1.0, 1e-12));
}

#[test]
fn gamma_curves() {
    assert_eq!(curves::gamma22_encode(-0.5), 0.0);
    assert!(close(
        curves::gamma22_encode(0.5),
        0.5f64.powf(1.0 / 2.2),
        1e-15
    ));
    assert!(close(curves::bt1886_eotf(0.5), 0.5f64.powf(2.4), 1e-15));
    assert_eq!(curves::bt1886_eotf(-1.0), 0.0);
    // BT.2087's matrix keeps white white (rows sum to 1 within rounding).
    for row in curves::BT2020_TO_BT709 {
        assert!(close(row.iter().sum::<f64>(), 1.0, 0.0002), "{row:?}");
    }
}

#[test]
fn tone_map_applies_the_curves() {
    let (source, target) = (1000.0, SDR_REFERENCE_WHITE);
    for nits in [0.5, 10.0, 100.0, 203.0, 500.0, 1000.0] {
        let bt2390 = pq_to_nits(eetf(nits_to_pq(nits), 0.0, source, 0.0, target));
        let got = hdr::tone_map(nits, ToneMapping::Bt2390, source, target);
        assert!(
            close(got, bt2390, bt2390 * 1e-9 + 1e-9),
            "{nits}: {got} vs {bt2390}"
        );
        assert_eq!(hdr::tone_map(nits, ToneMapping::Auto, source, target), got);
        let x = nits / target;
        let w = source / target;
        let reinhard = target * x * (1.0 + x / (w * w)) / (1.0 + x);
        assert!(close(
            hdr::tone_map(nits, ToneMapping::Reinhard, source, target),
            reinhard,
            1e-9
        ));
        let hable = target * curves::hable(x, w);
        assert!(close(
            hdr::tone_map(nits, ToneMapping::Hable, source, target),
            hable,
            1e-9
        ));
        assert_eq!(
            hdr::tone_map(nits, ToneMapping::Clip, source, target),
            nits.min(target)
        );
    }
    // Every curve maps the source peak to the target peak (Clip trivially).
    for curve in ToneMapping::ALL {
        let top = hdr::tone_map(source, curve, source, target);
        assert!(close(top, target, 1e-6), "{curve:?}: {top}");
    }
    // Nothing to compress: unchanged.
    for curve in ToneMapping::ALL {
        for nits in [1.0, 150.0, 400.0] {
            assert_eq!(hdr::tone_map(nits, curve, 400.0, 1000.0), nits);
        }
    }
    assert_eq!(hdr::tone_map(-3.0, ToneMapping::Auto, source, target), 0.0);
    assert_eq!(
        hdr::tone_map(f64::NAN, ToneMapping::Auto, source, target),
        0.0
    );
    // Above the source peak: limited to it first.
    assert!(close(
        hdr::tone_map(5000.0, ToneMapping::Bt2390, source, target),
        target,
        1e-6
    ));
}

#[test]
fn curve_names_follow_mpv() {
    for curve in ToneMapping::ALL {
        assert_eq!(ToneMapping::from_mpv_name(curve.mpv_name()), curve);
    }
    for name in [
        "spline",
        "bt.2446a",
        "st2094-40",
        "st2094-10",
        "mobius",
        "nonsense",
    ] {
        assert_eq!(ToneMapping::from_mpv_name(name), ToneMapping::Auto);
    }
    assert_eq!(ToneMapping::Bt2390.label(), "BT.2390");
}

#[test]
fn defaults_follow_mpvbackground() {
    let settings = HdrSettings::default();
    assert_eq!(settings.mode, HdrMode::Passthrough);
    assert_eq!(settings.peak_nits, 1000);
    assert_eq!(settings.tone_mapping, ToneMapping::Auto);
    assert!(settings.peak_detection);
    assert_eq!(DEFAULT_CONTENT_PEAK, 1000.0);
    assert_eq!(HLG_DISPLAY_PEAK, 1000.0);
}

#[test]
fn passthrough_description_follows_the_luminance_rule() {
    for peak in [100u32, 600, 1000, 4000, 10000] {
        let settings = HdrSettings {
            peak_nits: peak,
            ..HdrSettings::default()
        };
        let description = hdr::passthrough_description(&settings);
        assert_eq!(description.transfer, TransferFunction::Pq);
        assert!(description.bt2020);
        assert_eq!(description.min_luminance, 0.005);
        assert_eq!(description.max_luminance, peak as f32);
        assert_eq!(description.reference_luminance, 203.0);
        // mpvbackground: set_luminances(min = 50 (0.0001 cd/m² units), max =
        // peak_nits, reference = 203); hypertk-present sends min × 10000,
        // max and reference as they are.
        let protocol = (
            (description.min_luminance * 10_000.0) as u32,
            description.max_luminance as u32,
            description.reference_luminance as u32,
        );
        assert_eq!(protocol, (50, peak, 203));
    }
    assert_eq!(PASSTHROUGH_MIN_LUMINANCE, 0.005);
    // Out of range peaks are limited to 100..=10000.
    let low = hdr::passthrough_description(&HdrSettings {
        peak_nits: 5,
        ..HdrSettings::default()
    });
    assert_eq!(low.max_luminance, 100.0);
    let high = hdr::passthrough_description(&HdrSettings {
        peak_nits: 50_000,
        ..HdrSettings::default()
    });
    assert_eq!(high.max_luminance, 10_000.0);
    let sdr = hdr::sdr_description();
    assert_eq!(sdr.transfer, TransferFunction::Srgb);
    assert!(!sdr.bt2020);
}

#[test]
fn a_zero_peak_follows_the_display() {
    let follow = HdrSettings {
        peak_nits: 0,
        ..HdrSettings::default()
    };
    // While the display's peak is unknown: mpvbackground's default.
    assert_eq!(DEFAULT_TARGET_PEAK, 1000.0);
    assert_eq!(hdr::target_peak(&follow), DEFAULT_TARGET_PEAK);
    assert_eq!(hdr::passthrough_description(&follow).max_luminance, 1000.0);
    assert_eq!(follow.for_display(None), follow);
    // The display's peak, rounded and within 100..=10000.
    assert_eq!(follow.for_display(Some(603.4)).peak_nits, 603);
    assert_eq!(hdr::target_peak(&follow.for_display(Some(603.4))), 603.0);
    assert_eq!(follow.for_display(Some(40.0)).peak_nits, 100);
    assert_eq!(follow.for_display(Some(20_000.0)).peak_nits, 10_000);
    // A broken peak is no peak.
    for broken in [0.0, -5.0, f64::NAN, f64::INFINITY] {
        assert_eq!(follow.for_display(Some(broken)), follow, "{broken}");
    }
    // An explicit target wins over the display.
    let explicit = HdrSettings {
        peak_nits: 800,
        ..HdrSettings::default()
    };
    assert_eq!(explicit.for_display(Some(1500.0)), explicit);
    assert_eq!(hdr::target_peak(&explicit.for_display(Some(1500.0))), 800.0);
}

fn content_light(max_cll: u16, max_fall: u16) -> HdrMetadata {
    HdrMetadata {
        mastering: None,
        content_light: Some(ContentLightLevel { max_cll, max_fall }),
    }
}

fn mastered(max_luminance: f64) -> HdrMetadata {
    HdrMetadata {
        mastering: Some(MasteringDisplay {
            primaries: [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)],
            white_point: (0.3127, 0.3290),
            max_luminance,
            min_luminance: 0.0001,
        }),
        content_light: None,
    }
}

#[test]
fn the_frame_peak_is_the_content_peak_within_the_target() {
    let pq = color(TransferCharacteristics::Pq);
    let settings = |peak_nits, peak_detection| HdrSettings {
        peak_nits,
        peak_detection,
        ..HdrSettings::default()
    };
    let passthrough = OutputPath::Passthrough;
    // Content within the target is shown as mastered: its own peak.
    assert_eq!(
        output_peak(
            passthrough,
            &pq,
            &content_light(600, 200),
            &settings(1000, true)
        ),
        600.0
    );
    assert_eq!(
        output_peak(passthrough, &pq, &mastered(1000.0), &settings(1500, false)),
        1000.0
    );
    // Brighter content is compressed to the target: the frames peak there.
    assert_eq!(
        output_peak(
            passthrough,
            &pq,
            &content_light(4000, 400),
            &settings(1000, true)
        ),
        1000.0
    );
    assert_eq!(
        output_peak(
            passthrough,
            &pq,
            &mastered(4000.0),
            &settings(0, false).for_display(Some(800.0))
        ),
        800.0
    );
    // MaxCLL before the mastering maximum, as the curve's source peak takes it.
    let both = HdrMetadata {
        content_light: Some(ContentLightLevel {
            max_cll: 700,
            max_fall: 100,
        }),
        ..mastered(4000.0)
    };
    assert_eq!(
        output_peak(passthrough, &pq, &both, &settings(1000, false)),
        700.0
    );
    // Without metadata: the assumed content peak without peak detection,
    // the target with it (the measured peak never exceeds what the target
    // compresses to).
    let none = HdrMetadata::default();
    assert_eq!(
        output_peak(passthrough, &pq, &none, &settings(4000, false)),
        DEFAULT_CONTENT_PEAK
    );
    assert_eq!(
        output_peak(passthrough, &pq, &none, &settings(600, false)),
        600.0
    );
    assert_eq!(
        output_peak(passthrough, &pq, &none, &settings(4000, true)),
        4000.0
    );
    // HLG is rendered for a 1000 cd/m² display.
    let hlg = color(TransferCharacteristics::Hlg);
    assert_eq!(
        output_peak(passthrough, &hlg, &none, &settings(4000, true)),
        HLG_DISPLAY_PEAK
    );
    assert_eq!(
        output_peak(passthrough, &hlg, &none, &settings(600, true)),
        600.0
    );
    // Tone-mapped and SDR frames peak at SDR white.
    for path in [OutputPath::ToneMapped, OutputPath::Sdr] {
        assert_eq!(
            output_peak(path, &pq, &content_light(4000, 400), &settings(1000, true)),
            SDR_REFERENCE_WHITE
        );
    }
}

fn color(transfer: TransferCharacteristics) -> ColorInfo {
    ColorInfo {
        primaries: ColorPrimaries::Bt2020,
        transfer,
        matrix: MatrixCoefficients::Bt2020Ncl,
        ..ColorInfo::UNSPECIFIED
    }
}

#[test]
fn choose_path_for_every_combination() {
    let transfers = [
        TransferCharacteristics::Bt709,
        TransferCharacteristics::Unspecified,
        TransferCharacteristics::Pq,
        TransferCharacteristics::Hlg,
    ];
    let mut count = 0;
    for transfer in transfers {
        let content = color(transfer);
        let hdr_content = matches!(
            transfer,
            TransferCharacteristics::Pq | TransferCharacteristics::Hlg
        );
        for mode in [HdrMode::Passthrough, HdrMode::ToneMap] {
            let settings = HdrSettings {
                mode,
                ..HdrSettings::default()
            };
            for display in [None, Some(false), Some(true)] {
                let display = display.map(|hdr| DisplayColor { hdr });
                for bits in 0..32u32 {
                    let support = ColorSupport {
                        available: bits & 1 != 0,
                        parametric: bits & 2 != 0,
                        set_luminances: bits & 4 != 0,
                        pq: bits & 8 != 0,
                        bt2020: bits & 16 != 0,
                    };
                    for ten_bit in [false, true] {
                        let want = if !hdr_content {
                            OutputPath::Sdr
                        } else if display.is_some_and(|d| d.hdr)
                            && mode == HdrMode::Passthrough
                            && bits == 31
                            && ten_bit
                        {
                            OutputPath::Passthrough
                        } else {
                            OutputPath::ToneMapped
                        };
                        let got =
                            choose_path(&content, &settings, display.as_ref(), &support, ten_bit);
                        assert_eq!(
                            got, want,
                            "{transfer:?} {mode:?} {display:?} {support:?} ten_bit {ten_bit}"
                        );
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 4 * 2 * 3 * 32 * 2);
}
