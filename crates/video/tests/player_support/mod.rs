// HyperTK, no upstream counterpart: helpers of the player's GPU tests
// (player_convert, player_playback): synthetic 4:2:0 frames, the
// expected conversions written out from ITU-T H.273, BT.709, BT.2020,
// BT.2087, SMPTE ST 2084, BT.2100 and BT.2390 (independently of
// src/player), and the unpacking of the converter's pixels.

// Each test binary uses a part of these helpers.
#![allow(dead_code)]

use hypertk_video::decode::PlanarFrame;
use hyperwm_vulkan::vk;

/// Results of a `harness = false` test, printed in libtest's format.
#[derive(Default)]
pub struct Results {
    pub passed: u32,
    pub failed: Vec<String>,
}

impl Results {
    /// Runs one case; a panic is a failure.
    pub fn run(&mut self, name: &str, case: impl FnOnce()) {
        let filter: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .collect();
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            return;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
            Ok(()) => {
                println!("test {name} ... ok");
                self.passed += 1;
            }
            Err(_) => {
                println!("test {name} ... FAILED");
                self.failed.push(name.to_owned());
            }
        }
    }

    /// Prints the summary line and exits with 1 on failures.
    pub fn finish(self) {
        let status = if self.failed.is_empty() {
            "ok"
        } else {
            "FAILED"
        };
        println!(
            "test result: {status}. {} passed; {} failed; 0 ignored; 0 measured; 0 filtered out",
            self.passed,
            self.failed.len()
        );
        if !self.failed.is_empty() {
            println!("failures: {:?}", self.failed);
            std::process::exit(1);
        }
    }
}

/// A 4:2:0 frame whose luma sample at (x, y) is `luma(x, y)` and whose
/// chroma pair of the 2×2 block at (cx, cy) is `chroma(cx, cy)`, packed as
/// `PlanarFrame` wants (10-bit values in the upper bits of LE u16).
pub fn frame(
    width: u32,
    height: u32,
    bit_depth: u8,
    luma: impl Fn(u32, u32) -> u16,
    chroma: impl Fn(u32, u32) -> (u16, u16),
) -> PlanarFrame {
    let ten = bit_depth > 8;
    let mut y_plane = Vec::new();
    let mut c_plane = Vec::new();
    let put = |out: &mut Vec<u8>, value: u16| {
        if ten {
            out.extend_from_slice(&(value << 6).to_le_bytes());
        } else {
            out.push(value as u8);
        }
    };
    for y in 0..height {
        for x in 0..width {
            put(&mut y_plane, luma(x, y));
        }
    }
    for cy in 0..height.div_ceil(2) {
        for cx in 0..width.div_ceil(2) {
            let (cb, cr) = chroma(cx, cy);
            put(&mut c_plane, cb);
            put(&mut c_plane, cr);
        }
    }
    PlanarFrame {
        width,
        height,
        bit_depth,
        luma: y_plane,
        chroma: c_plane,
    }
}

/// A frame of one colour.
pub fn uniform(width: u32, height: u32, bit_depth: u8, ycc: (u16, u16, u16)) -> PlanarFrame {
    frame(
        width,
        height,
        bit_depth,
        |_, _| ycc.0,
        |_, _| (ycc.1, ycc.2),
    )
}

/// H.273: codes to normalised Y′, Cb, Cr (limited or full range).
pub fn normalise(ycc: (u16, u16, u16), bit_depth: u8, full: bool, identity: bool) -> [f64; 3] {
    let n = i32::from(bit_depth);
    let scale = f64::from(1u32 << (n - 8));
    let max = f64::from((1u32 << n) - 1);
    let (y, cb, cr) = (f64::from(ycc.0), f64::from(ycc.1), f64::from(ycc.2));
    if full {
        let half = f64::from(1u32 << (n - 1));
        if identity {
            return [y / max, cb / max, cr / max];
        }
        [y / max, (cb - half) / max, (cr - half) / max]
    } else if identity {
        let f = |d: f64| (d - 16.0 * scale) / (219.0 * scale);
        [f(y), f(cb), f(cr)]
    } else {
        [
            (y - 16.0 * scale) / (219.0 * scale),
            (cb - 128.0 * scale) / (224.0 * scale),
            (cr - 128.0 * scale) / (224.0 * scale),
        ]
    }
}

/// Y′CbCr to R′G′B′ with the matrix `(kr, kb)` (H.273 equations).
pub fn to_rgb(ycc: [f64; 3], kr: f64, kb: f64) -> [f64; 3] {
    let [y, cb, cr] = ycc;
    let kg = 1.0 - kr - kb;
    let r = y + (2.0 - 2.0 * kr) * cr;
    let b = y + (2.0 - 2.0 * kb) * cb;
    let g = (y - kr * r - kb * b) / kg;
    [r, g, b]
}

pub const BT709: (f64, f64) = (0.2126, 0.0722);
pub const BT601: (f64, f64) = (0.299, 0.114);
pub const BT2020: (f64, f64) = (0.2627, 0.0593);

/// BT.2087's BT.2020 to BT.709 matrix.
pub fn bt2020_to_bt709(c: [f64; 3]) -> [f64; 3] {
    [
        1.6605 * c[0] - 0.5876 * c[1] - 0.0728 * c[2],
        -0.1246 * c[0] + 1.1329 * c[1] - 0.0083 * c[2],
        -0.0182 * c[0] - 0.1006 * c[1] + 1.1187 * c[2],
    ]
}

/// SMPTE ST 2084: signal to cd/m².
pub fn pq_to_nits(e: f64) -> f64 {
    let (m1, m2) = (0.1593017578125, 78.84375);
    let (c1, c2, c3) = (0.8359375, 18.8515625, 18.6875);
    let p = e.clamp(0.0, 1.0).powf(1.0 / m2);
    10000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

/// SMPTE ST 2084: cd/m² to signal.
pub fn nits_to_pq(l: f64) -> f64 {
    let (m1, m2) = (0.1593017578125, 78.84375);
    let (c1, c2, c3) = (0.8359375, 18.8515625, 18.6875);
    let y = (l / 10000.0).clamp(0.0, 1.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

/// BT.2100 HLG: signal to display light (cd/m²) of a neutral grey on a
/// 1000 cd/m² display (system gamma 1.2).
pub fn hlg_grey_to_nits(e: f64) -> f64 {
    let a: f64 = 0.17883277;
    let b = 1.0 - 4.0 * a;
    let c = 0.5 - a * (4.0 * a).ln();
    let scene = if e <= 0.5 {
        e * e / 3.0
    } else {
        (((e - c) / a).exp() + b) / 12.0
    };
    1000.0 * scene.powf(1.2)
}

/// The BT.2390 EETF on luminances with zero black levels.
pub fn bt2390(nits: f64, source: f64, target: f64) -> f64 {
    let pb = nits_to_pq(0.0);
    let pw = nits_to_pq(source);
    let e1 = ((nits_to_pq(nits) - pb) / (pw - pb)).clamp(0.0, 1.0);
    let max_lum = (nits_to_pq(target) - pb) / (pw - pb);
    let ks = 1.5 * max_lum - 0.5;
    let e2 = if e1 < ks {
        e1
    } else {
        let t = (e1 - ks) / (1.0 - ks);
        (2.0 * t.powi(3) - 3.0 * t.powi(2) + 1.0) * ks
            + (t.powi(3) - 2.0 * t.powi(2) + t) * (1.0 - ks)
            + (-2.0 * t.powi(3) + 3.0 * t.powi(2)) * max_lum
    };
    pq_to_nits(e2 * (pw - pb) + pb).min(target)
}

/// The tone curves on luminances (identity when nothing needs
/// compressing).
pub fn tone(nits: f64, curve: &str, source: f64, target: f64) -> f64 {
    if nits <= 0.0 {
        return 0.0;
    }
    if source <= target {
        return nits;
    }
    let nits = nits.min(source);
    let x = nits / target;
    let w = source / target;
    let hable = |x: f64| {
        let (a, b, c, d, e, f) = (0.15, 0.50, 0.10, 0.20, 0.02, 0.30);
        (x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f) - e / f
    };
    match curve {
        "reinhard" => target * x * (1.0 + x / (w * w)) / (1.0 + x),
        "hable" => target * hable(x) / hable(w),
        "clip" => nits.min(target),
        _ => bt2390(nits, source, target),
    }
}

/// A normalised value as a code of `bits` bits.
pub fn code(value: f64, bits: u32) -> u32 {
    let max = f64::from((1u32 << bits) - 1);
    (value.clamp(0.0, 1.0) * max).round() as u32
}

/// The 10-bit PQ code (limited range) of a luminance.
pub fn pq_code(nits: f64) -> u16 {
    (64.0 + 876.0 * nits_to_pq(nits)).round() as u16
}

/// The luminance a 10-bit limited-range PQ code stands for.
pub fn pq_code_nits(code: u16) -> f64 {
    pq_to_nits((f64::from(code) - 64.0) / 876.0)
}

/// One pixel of the converter's output as (r, g, b, a) codes.
pub fn pixel(pixels: &[u8], width: u32, x: u32, y: u32, format: vk::Format) -> [u32; 4] {
    let i = ((y * width + x) * 4) as usize;
    let p = &pixels[i..i + 4];
    match format {
        vk::Format::R8G8B8A8_UNORM => [p[0], p[1], p[2], p[3]].map(u32::from),
        vk::Format::B8G8R8A8_UNORM => [p[2], p[1], p[0], p[3]].map(u32::from),
        vk::Format::A2B10G10R10_UNORM_PACK32 => {
            let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            [v & 1023, (v >> 10) & 1023, (v >> 20) & 1023, v >> 30]
        }
        vk::Format::A2R10G10B10_UNORM_PACK32 => {
            let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            [(v >> 20) & 1023, (v >> 10) & 1023, v & 1023, v >> 30]
        }
        other => panic!("unexpected format {other:?}"),
    }
}

/// Asserts that every channel of `got` is within `tolerance` of `want`.
pub fn assert_near(got: [u32; 4], want: [u32; 3], tolerance: u32, what: &str) {
    for c in 0..3 {
        assert!(
            got[c].abs_diff(want[c]) <= tolerance,
            "{what}: got {got:?}, want {want:?}"
        );
    }
}
