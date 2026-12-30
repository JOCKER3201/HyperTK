// HyperTK, no upstream counterpart: HDR output rules and curves. The rules
// follow mpvbackground (MIT, DESIGN.md "HDR path" and "Colour management";
// see LICENSES/MIT-mpvbackground.txt); the curves are written from SMPTE ST
// 2084, ITU-R BT.2100-2, BT.2390-11 (section 5.4.1, the EETF), BT.2408-7
// (203 cd/m² reference white), BT.2087 (the BT.2020 to BT.709 matrix),
// E. Reinhard et al., "Photographic Tone Reproduction for Digital Images"
// (2002, equation 4) and J. Hable, "Uncharted 2: HDR Lighting" (GDC 2010).
// Owner: video-player.
//! HDR: settings, which output path a stream takes, image descriptions and
//! the transfer and tone curves (pure functions; the shaders implement the
//! same formulas).
//!
//! **Paths** ([`choose_path`]). SDR content: [`OutputPath::Sdr`] (shown
//! with its encoded values, BT.2020 SDR content converted to BT.709 in
//! linear light with the BT.1886 gamma 2.4). HDR content (PQ or HLG) on a
//! subsurface: [`OutputPath::Passthrough`] when the settings say
//! [`HdrMode::Passthrough`], the output is HDR ([`DisplayColor::hdr`]: its
//! description's transfer is PQ), the compositor's colour manager has the
//! parametric creator, `set_luminances`, PQ and BT.2020
//! ([`ColorSupport`]), and the surface got a 10-bit format; otherwise
//! [`OutputPath::ToneMapped`]. The scene texture is always SDR (the
//! interface is sRGB): HDR content is tone mapped there.
//!
//! **Passthrough** writes PQ-encoded BT.2020 R′G′B′ (HLG content converted:
//! inverse OETF, OOTF for a 1000 cd/m² display, PQ) with the image
//! description [`passthrough_description`]: PQ, BT.2020,
//! `set_luminances(min 0.005, max = peak_nits, reference 203)`
//! (mpvbackground's `set_luminances(50, peak, 203)` in the protocol's
//! units). Content brighter than `peak_nits` is compressed to it with the
//! selected curve (mpv's `target-peak`).
//!
//! **Target peak.** [`HdrSettings::peak_nits`] is an explicit target (100
//! to 10000 cd/m²); 0 follows the display: the shared-image output takes
//! the peak of the output it is shown on
//! (`SharedOutput::set_display_peak`, [`HdrSettings::for_display`]), and
//! [`DEFAULT_TARGET_PEAK`] stands in while that is unknown.
//!
//! **Frame peak** ([`output_peak`]): the brightest luminance a target's
//! frames can hold, which their description names so that the compositor
//! neither compresses them again nor clips them. Passthrough: the content's
//! peak (HLG: [`HLG_DISPLAY_PEAK`]; PQ: `HdrMetadata::peak_luminance`, else
//! the target with peak detection and [`DEFAULT_CONTENT_PEAK`] without),
//! never above the target peak the player compresses it to. Every other
//! path: SDR white.
//!
//! **Tone mapping** to SDR: linear light in cd/m² (PQ EOTF; HLG through
//! its OOTF at 1000 cd/m²), the curve maps the source peak to SDR white =
//! [`SDR_REFERENCE_WHITE`] (203 cd/m², BT.2408), applied to
//! `max(R, G, B)` with the ratio scaling all three (hue preserving), then
//! BT.2020 → BT.709 in linear light (negative components clipped), divided
//! by 203, encoded with the pure power 1/2.2 (hypertk-present describes
//! SDR surfaces as gamma 2.2 with sRGB primaries; the shared-image output
//! labels such frames `SharedColor::Gamma22`). The source peak is the
//! detected peak with [`HdrSettings::peak_detection`] (peak.rs), else
//! `HdrMetadata::peak_luminance`, else [`DEFAULT_CONTENT_PEAK`]; HLG
//! content's peak is [`HLG_DISPLAY_PEAK`].

use hypertk_present::{ImageDescription, TransferFunction};

use crate::types::{ColorInfo, HdrMetadata, TransferCharacteristics};

/// SDR reference white in HDR terms (BT.2408): SDR 100 % = 203 cd/m².
pub const SDR_REFERENCE_WHITE: f64 = 203.0;
/// The minimum luminance of passthrough descriptions (0.005 cd/m²,
/// mpvbackground's `min = 50` in 0.0001 cd/m² units).
pub const PASSTHROUGH_MIN_LUMINANCE: f64 = 0.005;
/// The content peak assumed without metadata (BT.2408's typical mastering
/// display).
pub const DEFAULT_CONTENT_PEAK: f64 = 1000.0;
/// The nominal display peak HLG is rendered for (BT.2100 reference).
pub const HLG_DISPLAY_PEAK: f64 = 1000.0;
/// The target peak of settings that follow the display
/// ([`HdrSettings::peak_nits`] = 0) while the display's peak is unknown
/// (mpvbackground's default `peak_nits`).
pub const DEFAULT_TARGET_PEAK: f64 = 1000.0;

/// Keep HDR on HDR outputs, or tone map everywhere (mpvbackground's
/// `HdrMode`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum HdrMode {
    /// HDR outputs get PQ / BT.2020; SDR outputs a tone-mapped picture.
    #[default]
    Passthrough,
    /// Every output gets a tone-mapped SDR picture.
    ToneMap,
}

/// The tone curve.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ToneMapping {
    /// BT.2390.
    #[default]
    Auto,
    /// The BT.2390 EETF (in PQ space).
    Bt2390,
    /// Extended Reinhard with the source peak as white.
    Reinhard,
    /// Hable's filmic curve with the source peak as white.
    Hable,
    /// Clipping at the target peak.
    Clip,
}

impl ToneMapping {
    /// Every curve, in settings order.
    pub const ALL: [ToneMapping; 5] = [
        ToneMapping::Auto,
        ToneMapping::Bt2390,
        ToneMapping::Reinhard,
        ToneMapping::Hable,
        ToneMapping::Clip,
    ];

    /// From mpvbackground's / mpv's name (`auto`, `bt.2390`, `reinhard`,
    /// `hable`, `clip`); mpv curves without a counterpart here (`spline`,
    /// `bt.2446a`, `st2094-40`, `st2094-10`, `mobius`) and unknown names
    /// give [`ToneMapping::Auto`].
    pub fn from_mpv_name(name: &str) -> ToneMapping {
        match name {
            "bt.2390" => ToneMapping::Bt2390,
            "reinhard" => ToneMapping::Reinhard,
            "hable" => ToneMapping::Hable,
            "clip" => ToneMapping::Clip,
            _ => ToneMapping::Auto,
        }
    }

    /// mpv's name.
    pub fn mpv_name(self) -> &'static str {
        match self {
            ToneMapping::Auto => "auto",
            ToneMapping::Bt2390 => "bt.2390",
            ToneMapping::Reinhard => "reinhard",
            ToneMapping::Hable => "hable",
            ToneMapping::Clip => "clip",
        }
    }

    /// The settings label.
    pub fn label(self) -> &'static str {
        match self {
            ToneMapping::Auto => "Automatic",
            ToneMapping::Bt2390 => "BT.2390",
            ToneMapping::Reinhard => "Reinhard",
            ToneMapping::Hable => "Hable",
            ToneMapping::Clip => "Clip",
        }
    }
}

/// A function's HDR settings (mpvbackground's `HdrSettings`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct HdrSettings {
    /// Passthrough or tone mapping.
    pub mode: HdrMode,
    /// Target peak in cd/m² for HDR output (100 to 10000; values outside
    /// are limited to it). 0 follows the display: the peak of the output a
    /// shared-image output is shown on (`SharedOutput::set_display_peak`),
    /// [`DEFAULT_TARGET_PEAK`] while that is unknown.
    pub peak_nits: u32,
    /// The curve.
    pub tone_mapping: ToneMapping,
    /// Measure each frame's peak instead of trusting the metadata.
    pub peak_detection: bool,
}

impl Default for HdrSettings {
    /// Passthrough, 1000 cd/m², automatic curve, peak detection on.
    fn default() -> HdrSettings {
        HdrSettings {
            mode: HdrMode::Passthrough,
            peak_nits: 1000,
            tone_mapping: ToneMapping::Auto,
            peak_detection: true,
        }
    }
}

impl HdrSettings {
    /// `self` with `display_peak` (cd/m², the output's maximum luminance) as
    /// the target peak when the settings follow the display
    /// (`peak_nits` = 0), rounded and limited to 100 to 10000 cd/m²;
    /// unchanged for an explicit target, or when `display_peak` is `None`,
    /// not finite or not positive.
    pub fn for_display(self, display_peak: Option<f64>) -> HdrSettings {
        match display_peak {
            Some(peak) if self.peak_nits == 0 && peak.is_finite() && peak > 0.0 => HdrSettings {
                peak_nits: peak.round().clamp(100.0, 10_000.0) as u32,
                ..self
            },
            _ => self,
        }
    }
}

/// What the compositor's `wp_color_manager_v1` supports (its
/// `supported_feature`, `supported_tf_named`, `supported_primaries_named`
/// events).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ColorSupport {
    /// The manager exists.
    pub available: bool,
    /// Feature `parametric`.
    pub parametric: bool,
    /// Feature `set_luminances`.
    pub set_luminances: bool,
    /// Transfer `st2084_pq`.
    pub pq: bool,
    /// Primaries `bt2020`.
    pub bt2020: bool,
}

/// An output's colour capability, from its image description
/// (`hypertk_svc_wayland::color::OutputColor`): HDR when its transfer
/// function is PQ.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct DisplayColor {
    /// The output's transfer function is PQ.
    pub hdr: bool,
}

/// How a target shows the stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OutputPath {
    /// SDR content, as is.
    Sdr,
    /// HDR content tone mapped to SDR.
    ToneMapped,
    /// HDR content as PQ / BT.2020 on an HDR output.
    Passthrough,
}

/// The path of content `color` on a target (module docs). `display` is
/// `None` for the scene texture; `ten_bit` whether the target's format has
/// at least 10 bits per channel.
pub fn choose_path(
    color: &ColorInfo,
    settings: &HdrSettings,
    display: Option<&DisplayColor>,
    support: &ColorSupport,
    ten_bit: bool,
) -> OutputPath {
    if !color.is_hdr() {
        return OutputPath::Sdr;
    }
    let Some(display) = display else {
        return OutputPath::ToneMapped;
    };
    let compositor = support.available
        && support.parametric
        && support.set_luminances
        && support.pq
        && support.bt2020;
    if settings.mode == HdrMode::Passthrough && display.hdr && compositor && ten_bit {
        OutputPath::Passthrough
    } else {
        OutputPath::ToneMapped
    }
}

/// The target peak of HDR output in cd/m²: [`HdrSettings::peak_nits`]
/// within its range (100 to 10000), [`DEFAULT_TARGET_PEAK`] for settings
/// that follow a display whose peak is not known
/// ([`HdrSettings::for_display`] puts it in when it is).
pub fn target_peak(settings: &HdrSettings) -> f64 {
    if settings.peak_nits == 0 {
        DEFAULT_TARGET_PEAK
    } else {
        f64::from(settings.peak_nits.clamp(100, 10_000))
    }
}

/// The brightest luminance in cd/m² that frames of content `color` with
/// the stream's `metadata` hold on a target with `path` (module docs,
/// "Frame peak"). [`OutputPath::Passthrough`]: the content's peak (HLG:
/// [`HLG_DISPLAY_PEAK`]; PQ: `metadata.peak_luminance()` within 1 to
/// 10000 cd/m², else the target peak with peak detection, whose measured
/// peak is not known here, and [`DEFAULT_CONTENT_PEAK`] without), at most
/// [`target_peak`], to which the player compresses anything brighter.
/// Tone-mapped and SDR frames: [`SDR_REFERENCE_WHITE`] (their signal 1.0 is
/// SDR white).
pub fn output_peak(
    path: OutputPath,
    color: &ColorInfo,
    metadata: &HdrMetadata,
    settings: &HdrSettings,
) -> f64 {
    if path != OutputPath::Passthrough {
        return SDR_REFERENCE_WHITE;
    }
    let target = target_peak(settings);
    let content = if color.transfer == TransferCharacteristics::Hlg {
        HLG_DISPLAY_PEAK
    } else {
        match metadata.peak_luminance() {
            Some(peak) => peak.clamp(1.0, 10_000.0),
            None if settings.peak_detection => target,
            None => DEFAULT_CONTENT_PEAK,
        }
    };
    content.min(target)
}

/// The image description of a passthrough surface: PQ, BT.2020, minimum
/// 0.005, maximum `peak_nits`, reference 203 cd/m².
pub fn passthrough_description(settings: &HdrSettings) -> ImageDescription {
    ImageDescription {
        transfer: TransferFunction::Pq,
        bt2020: true,
        min_luminance: PASSTHROUGH_MIN_LUMINANCE as f32,
        max_luminance: target_peak(settings) as f32,
        reference_luminance: SDR_REFERENCE_WHITE as f32,
    }
}

/// The image description of an SDR surface (sRGB/gamma 2.2, sRGB
/// primaries; hypertk-present's default).
pub fn sdr_description() -> ImageDescription {
    ImageDescription::default()
}

/// The transfer and tone curves (SMPTE ST 2084, BT.2100, BT.2390, Reinhard,
/// Hable). Luminances in cd/m²; signals normalised to `0..=1`.
pub mod curves {
    const PQ_M1: f64 = 2610.0 / 16384.0;
    const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
    const PQ_C1: f64 = 3424.0 / 4096.0;
    const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
    const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;
    /// The luminance of PQ signal 1.
    const PQ_PEAK: f64 = 10_000.0;
    const HLG_A: f64 = 0.178_832_77;
    const HLG_B: f64 = 1.0 - 4.0 * HLG_A;
    // c = 0.5 − a·ln(4a) (BT.2100 table 5): 0.559 910 73.
    const HLG_C: f64 = 0.559_910_729_529_562;

    /// The BT.2020 (and BT.2100) luminance coefficients of R, G and B.
    pub(crate) const BT2020_LUMA: [f64; 3] = [0.2627, 0.6780, 0.0593];

    /// Hable's curve without normalisation.
    fn hable_raw(x: f64) -> f64 {
        const A: f64 = 0.15;
        const B: f64 = 0.50;
        const C: f64 = 0.10;
        const D: f64 = 0.20;
        const E: f64 = 0.02;
        const F: f64 = 0.30;
        (x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F) - E / F
    }

    /// The PQ EOTF: signal → cd/m² (ST 2084, `m1 = 2610/16384`, `m2 =
    /// 2523/4096 × 128`, `c1 = 3424/4096`, `c2 = 2413/4096 × 32`, `c3 =
    /// 2392/4096 × 32`).
    pub fn pq_eotf(signal: f64) -> f64 {
        let e = signal.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
        let y = ((e - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * e)).powf(1.0 / PQ_M1);
        PQ_PEAK * y
    }

    /// The inverse PQ EOTF: cd/m² → signal.
    pub fn pq_inverse_eotf(nits: f64) -> f64 {
        let y = (nits / PQ_PEAK).clamp(0.0, 1.0).powf(PQ_M1);
        ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
    }

    /// The HLG OETF (BT.2100: `a = 0.17883277`, `b = 1 − 4a`, `c = 0.5 −
    /// a·ln(4a)`): scene light `0..=1` → signal.
    pub fn hlg_oetf(scene: f64) -> f64 {
        let e = scene.clamp(0.0, 1.0);
        if e <= 1.0 / 12.0 {
            (3.0 * e).sqrt()
        } else {
            HLG_A * (12.0 * e - HLG_B).ln() + HLG_C
        }
    }

    /// The inverse HLG OETF: signal → scene light `0..=1`.
    pub fn hlg_inverse_oetf(signal: f64) -> f64 {
        let e = signal.clamp(0.0, 1.0);
        if e <= 0.5 {
            e * e / 3.0
        } else {
            (((e - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
        }
    }

    /// The HLG system gamma for a display peak (BT.2100: `1.2 + 0.42 ·
    /// log10(Lw / 1000)`).
    pub fn hlg_system_gamma(display_peak: f64) -> f64 {
        1.2 + 0.42 * (display_peak.max(f64::MIN_POSITIVE) / 1000.0).log10()
    }

    /// The HLG OOTF on BT.2020 scene light: `Lw · Ys^(γ−1) · rgb` with `Ys`
    /// the BT.2020 luminance of `rgb`; result in cd/m².
    pub fn hlg_ootf(rgb: [f64; 3], display_peak: f64) -> [f64; 3] {
        let ys = BT2020_LUMA[0] * rgb[0] + BT2020_LUMA[1] * rgb[1] + BT2020_LUMA[2] * rgb[2];
        if ys <= 0.0 {
            return [0.0; 3];
        }
        let gain = display_peak * ys.powf(hlg_system_gamma(display_peak) - 1.0);
        rgb.map(|c| gain * c)
    }

    /// The BT.2390 EETF on PQ signals: maps the source range
    /// `[source_min, source_max]` cd/m² onto `[target_min, target_max]`
    /// (knee start `KS = 1.5·maxLum − 0.5`, Hermite spline above it,
    /// black level lift `b·(1 − E2)^4`); the identity when the target holds
    /// the source.
    pub fn bt2390_eetf(
        signal: f64,
        source_min: f64,
        source_max: f64,
        target_min: f64,
        target_max: f64,
    ) -> f64 {
        if target_max >= source_max && target_min <= source_min {
            return signal;
        }
        let black = pq_inverse_eotf(source_min);
        let white = pq_inverse_eotf(source_max);
        let range = white - black;
        if range <= 0.0 {
            return signal;
        }
        let e1 = ((signal - black) / range).clamp(0.0, 1.0);
        let min_lum = (pq_inverse_eotf(target_min) - black) / range;
        let max_lum = ((pq_inverse_eotf(target_max) - black) / range).min(1.0);
        let ks = 1.5 * max_lum - 0.5;
        let e2 = if e1 < ks || ks >= 1.0 {
            e1
        } else {
            let t = (e1 - ks) / (1.0 - ks);
            let (t2, t3) = (t * t, t * t * t);
            (2.0 * t3 - 3.0 * t2 + 1.0) * ks
                + (t3 - 2.0 * t2 + t) * (1.0 - ks)
                + (-2.0 * t3 + 3.0 * t2) * max_lum
        };
        let e3 = if min_lum > 0.0 {
            e2 + min_lum * (1.0 - e2).powi(4)
        } else {
            e2
        };
        e3 * range + black
    }

    /// Extended Reinhard: `x·(1 + x/w²)/(1 + x)` with `x` and `w` relative
    /// to the target peak.
    pub fn reinhard(x: f64, white: f64) -> f64 {
        let x = x.max(0.0);
        let w = white.max(f64::MIN_POSITIVE);
        x * (1.0 + x / (w * w)) / (1.0 + x)
    }

    /// Hable's curve `f(x) = (x(Ax+CB)+DE)/(x(Ax+B)+DF) − E/F` (A 0.15, B
    /// 0.50, C 0.10, D 0.20, E 0.02, F 0.30) normalised by `f(white)`.
    pub fn hable(x: f64, white: f64) -> f64 {
        let w = hable_raw(white.max(f64::MIN_POSITIVE));
        if w <= 0.0 {
            return 0.0;
        }
        hable_raw(x.max(0.0)) / w
    }

    /// Linear → the pure power 1/2.2 (negative values give 0).
    pub fn gamma22_encode(linear: f64) -> f64 {
        if linear <= 0.0 {
            0.0
        } else {
            linear.powf(1.0 / 2.2)
        }
    }

    /// The BT.1886 EOTF with a zero black level: signal^2.4.
    pub fn bt1886_eotf(signal: f64) -> f64 {
        signal.max(0.0).powf(2.4)
    }

    /// BT.2020 → BT.709 primaries in linear light (BT.2087).
    pub const BT2020_TO_BT709: [[f64; 3]; 3] = [
        [1.6605, -0.5876, -0.0728],
        [-0.1246, 1.1329, -0.0083],
        [-0.0182, -0.1006, 1.1187],
    ];
}

/// The tone curve applied to one luminance in cd/m²: maps
/// `[0, source_peak]` into `[0, target_peak]` with `curve` (BT.2390 via
/// PQ with zero black levels; Reinhard and Hable relative to the target;
/// clip: `min`). Values at or below the target peak are unchanged by
/// BT.2390 and Clip when `source_peak ≤ target_peak`.
///
/// Every curve is the identity when `source_peak ≤ target_peak` (nothing
/// needs compressing: mpv and libplacebo skip tone mapping then too), and
/// the input is limited to `[0, source_peak]` first.
pub fn tone_map(nits: f64, curve: ToneMapping, source_peak: f64, target_peak: f64) -> f64 {
    // NaN and non-positive luminances give 0.
    if nits.is_nan() || nits <= 0.0 || target_peak <= 0.0 {
        return 0.0;
    }
    if source_peak <= target_peak {
        return nits;
    }
    let nits = nits.min(source_peak);
    match curve {
        ToneMapping::Auto | ToneMapping::Bt2390 => curves::pq_eotf(curves::bt2390_eetf(
            curves::pq_inverse_eotf(nits),
            0.0,
            source_peak,
            0.0,
            target_peak,
        ))
        .min(target_peak),
        ToneMapping::Reinhard => {
            target_peak * curves::reinhard(nits / target_peak, source_peak / target_peak)
        }
        ToneMapping::Hable => {
            target_peak * curves::hable(nits / target_peak, source_peak / target_peak)
        }
        ToneMapping::Clip => nits.min(target_peak),
    }
}
