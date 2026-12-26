//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/hct/cam16.ts, viewing_conditions.ts, hct.ts, hct_solver.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: `Hct` is a `Copy` value with setters taking `&mut self`;
//! `ViewingConditions::standard()` is computed once (a `LazyLock`).

use std::f64::consts::PI;
use std::sync::LazyLock;

use crate::utils::color as utils;
use crate::utils::math;

/// `Math.max(0, x)` of JavaScript (a NaN stays NaN).
fn js_max0(x: f64) -> f64 {
    if x.is_nan() { x } else { x.max(0.0) }
}

/// The CAM16 colour appearance model of a colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cam16 {
    pub hue: f64,
    pub chroma: f64,
    pub j: f64,
    pub q: f64,
    pub m: f64,
    pub s: f64,
    pub jstar: f64,
    pub astar: f64,
    pub bstar: f64,
}

impl Cam16 {
    /// CAM16-UCS distance.
    pub fn distance(&self, other: &Cam16) -> f64 {
        let d_j = self.jstar - other.jstar;
        let d_a = self.astar - other.astar;
        let d_b = self.bstar - other.bstar;
        let d_e_prime = (d_j * d_j + d_a * d_a + d_b * d_b).sqrt();
        1.41 * d_e_prime.powf(0.63)
    }

    /// In the default viewing conditions.
    pub fn from_int(argb: u32) -> Cam16 {
        Cam16::from_int_in_viewing_conditions(argb, ViewingConditions::standard())
    }

    /// In the given viewing conditions.
    pub fn from_int_in_viewing_conditions(argb: u32, vc: &ViewingConditions) -> Cam16 {
        let red = (argb & 0x00ff_0000) >> 16;
        let green = (argb & 0x0000_ff00) >> 8;
        let blue = argb & 0x0000_00ff;
        let red_l = utils::linearized(red as u8);
        let green_l = utils::linearized(green as u8);
        let blue_l = utils::linearized(blue as u8);
        let x = 0.41233895 * red_l + 0.35762064 * green_l + 0.18051042 * blue_l;
        let y = 0.2126 * red_l + 0.7152 * green_l + 0.0722 * blue_l;
        let z = 0.01932141 * red_l + 0.11916382 * green_l + 0.95034478 * blue_l;

        let r_c = 0.401288 * x + 0.650173 * y - 0.051461 * z;
        let g_c = -0.250268 * x + 1.204414 * y + 0.045854 * z;
        let b_c = -0.002079 * x + 0.048952 * y + 0.953127 * z;

        let r_d = vc.rgb_d[0] * r_c;
        let g_d = vc.rgb_d[1] * g_c;
        let b_d = vc.rgb_d[2] * b_c;

        let r_af = ((vc.fl * r_d.abs()) / 100.0).powf(0.42);
        let g_af = ((vc.fl * g_d.abs()) / 100.0).powf(0.42);
        let b_af = ((vc.fl * b_d.abs()) / 100.0).powf(0.42);

        let r_a = (f64::from(math::signum(r_d)) * 400.0 * r_af) / (r_af + 27.13);
        let g_a = (f64::from(math::signum(g_d)) * 400.0 * g_af) / (g_af + 27.13);
        let b_a = (f64::from(math::signum(b_d)) * 400.0 * b_af) / (b_af + 27.13);

        let a = (11.0 * r_a + -12.0 * g_a + b_a) / 11.0;
        let b = (r_a + g_a - 2.0 * b_a) / 9.0;

        let u = (20.0 * r_a + 20.0 * g_a + 21.0 * b_a) / 20.0;
        let p2 = (40.0 * r_a + 20.0 * g_a + b_a) / 20.0;

        let atan2 = b.atan2(a);
        let atan_degrees = (atan2 * 180.0) / PI;
        let hue = math::sanitize_degrees_double(atan_degrees);
        let hue_radians = (hue * PI) / 180.0;

        let ac = p2 * vc.nbb;
        let j = 100.0 * (ac / vc.aw).powf(vc.c * vc.z);
        let q = (4.0 / vc.c) * (j / 100.0).sqrt() * (vc.aw + 4.0) * vc.f_l_root;
        let hue_prime = if hue < 20.14 { hue + 360.0 } else { hue };
        let e_hue = 0.25 * ((hue_prime * PI / 180.0 + 2.0).cos() + 3.8);
        let p1 = (50000.0 / 13.0) * e_hue * vc.nc * vc.ncb;
        let t = (p1 * (a * a + b * b).sqrt()) / (u + 0.305);
        let alpha = t.powf(0.9) * (1.64 - 0.29f64.powf(vc.n)).powf(0.73);
        let c = alpha * (j / 100.0).sqrt();
        let m = c * vc.f_l_root;
        let s = 50.0 * ((alpha * vc.c) / (vc.aw + 4.0)).sqrt();
        let jstar = ((1.0 + 100.0 * 0.007) * j) / (1.0 + 0.007 * j);
        let mstar = (1.0 / 0.0228) * (1.0 + 0.0228 * m).ln();
        let astar = mstar * hue_radians.cos();
        let bstar = mstar * hue_radians.sin();
        Cam16 {
            hue,
            chroma: c,
            j,
            q,
            m,
            s,
            jstar,
            astar,
            bstar,
        }
    }

    /// From lightness, chroma and hue.
    pub fn from_jch(j: f64, c: f64, h: f64) -> Cam16 {
        Cam16::from_jch_in_viewing_conditions(j, c, h, ViewingConditions::standard())
    }

    /// From J, C, h in the given viewing conditions.
    pub fn from_jch_in_viewing_conditions(j: f64, c: f64, h: f64, vc: &ViewingConditions) -> Cam16 {
        let q = (4.0 / vc.c) * (j / 100.0).sqrt() * (vc.aw + 4.0) * vc.f_l_root;
        let m = c * vc.f_l_root;
        let alpha = c / (j / 100.0).sqrt();
        let s = 50.0 * ((alpha * vc.c) / (vc.aw + 4.0)).sqrt();

        let hue_radians = (h * PI) / 180.0;
        let jstar = ((1.0 + 100.0 * 0.007) * j) / (1.0 + 0.007 * j);
        let mstar = (1.0 / 0.0228) * (1.0 + 0.0228 * m).ln();
        let astar = mstar * hue_radians.cos();
        let bstar = mstar * hue_radians.sin();
        Cam16 {
            hue: h,
            chroma: c,
            j,
            q,
            m,
            s,
            jstar,
            astar,
            bstar,
        }
    }

    /// From CAM16-UCS coordinates.
    pub fn from_ucs(jstar: f64, astar: f64, bstar: f64) -> Cam16 {
        Cam16::from_ucs_in_viewing_conditions(jstar, astar, bstar, ViewingConditions::standard())
    }

    /// From CAM16-UCS coordinates in the given viewing conditions.
    pub fn from_ucs_in_viewing_conditions(
        jstar: f64,
        astar: f64,
        bstar: f64,
        vc: &ViewingConditions,
    ) -> Cam16 {
        let a = astar;
        let b = bstar;
        let m = (a * a + b * b).sqrt();
        let big_m = ((m * 0.0228).exp() - 1.0) / 0.0228;
        let c = big_m / vc.f_l_root;
        let mut h = b.atan2(a) * (180.0 / PI);
        if h < 0.0 {
            h += 360.0;
        }
        let j = jstar / (1.0 - (jstar - 100.0) * 0.007);
        Cam16::from_jch_in_viewing_conditions(j, c, h, vc)
    }

    /// ARGB in the default viewing conditions.
    pub fn to_int(&self) -> u32 {
        self.viewed(ViewingConditions::standard())
    }

    /// ARGB in the given viewing conditions.
    pub fn viewed(&self, vc: &ViewingConditions) -> u32 {
        let [x, y, z] = self.xyz_in_viewing_conditions(vc);
        utils::argb_from_xyz(x, y, z)
    }

    /// From XYZ in the given viewing conditions.
    pub fn from_xyz_in_viewing_conditions(x: f64, y: f64, z: f64, vc: &ViewingConditions) -> Cam16 {
        // Transform XYZ to 'cone'/'rgb' responses.
        let r_c = 0.401288 * x + 0.650173 * y - 0.051461 * z;
        let g_c = -0.250268 * x + 1.204414 * y + 0.045854 * z;
        let b_c = -0.002079 * x + 0.048952 * y + 0.953127 * z;

        // Discount illuminant.
        let r_d = vc.rgb_d[0] * r_c;
        let g_d = vc.rgb_d[1] * g_c;
        let b_d = vc.rgb_d[2] * b_c;

        // Chromatic adaptation.
        let r_af = (vc.fl * r_d.abs() / 100.0).powf(0.42);
        let g_af = (vc.fl * g_d.abs() / 100.0).powf(0.42);
        let b_af = (vc.fl * b_d.abs() / 100.0).powf(0.42);
        let r_a = f64::from(math::signum(r_d)) * 400.0 * r_af / (r_af + 27.13);
        let g_a = f64::from(math::signum(g_d)) * 400.0 * g_af / (g_af + 27.13);
        let b_a = f64::from(math::signum(b_d)) * 400.0 * b_af / (b_af + 27.13);

        // Redness-greenness.
        let a = (11.0 * r_a + -12.0 * g_a + b_a) / 11.0;
        // Yellowness-blueness.
        let b = (r_a + g_a - 2.0 * b_a) / 9.0;

        // Auxiliary components.
        let u = (20.0 * r_a + 20.0 * g_a + 21.0 * b_a) / 20.0;
        let p2 = (40.0 * r_a + 20.0 * g_a + b_a) / 20.0;

        // Hue.
        let atan2 = b.atan2(a);
        let atan_degrees = atan2 * 180.0 / PI;
        let hue = if atan_degrees < 0.0 {
            atan_degrees + 360.0
        } else if atan_degrees >= 360.0 {
            atan_degrees - 360.0
        } else {
            atan_degrees
        };
        let hue_radians = hue * PI / 180.0;

        // Achromatic response to color.
        let ac = p2 * vc.nbb;

        // CAM16 lightness and brightness.
        let big_j = 100.0 * (ac / vc.aw).powf(vc.c * vc.z);
        let big_q = (4.0 / vc.c) * (big_j / 100.0).sqrt() * (vc.aw + 4.0) * vc.f_l_root;

        let hue_prime = if hue < 20.14 { hue + 360.0 } else { hue };
        let e_hue = (1.0 / 4.0) * ((hue_prime * PI / 180.0 + 2.0).cos() + 3.8);
        let p1 = 50000.0 / 13.0 * e_hue * vc.nc * vc.ncb;
        let t = p1 * (a * a + b * b).sqrt() / (u + 0.305);
        let alpha = t.powf(0.9) * (1.64 - 0.29f64.powf(vc.n)).powf(0.73);
        // CAM16 chroma, colorfulness, saturation.
        let big_c = alpha * (big_j / 100.0).sqrt();
        let big_m = big_c * vc.f_l_root;
        let s = 50.0 * ((alpha * vc.c) / (vc.aw + 4.0)).sqrt();

        // CAM16-UCS components.
        let jstar = (1.0 + 100.0 * 0.007) * big_j / (1.0 + 0.007 * big_j);
        let mstar = (1.0 + 0.0228 * big_m).ln() / 0.0228;
        let astar = mstar * hue_radians.cos();
        let bstar = mstar * hue_radians.sin();
        Cam16 {
            hue,
            chroma: big_c,
            j: big_j,
            q: big_q,
            m: big_m,
            s,
            jstar,
            astar,
            bstar,
        }
    }

    /// XYZ in the given viewing conditions.
    pub fn xyz_in_viewing_conditions(&self, vc: &ViewingConditions) -> [f64; 3] {
        let alpha = if self.chroma == 0.0 || self.j == 0.0 {
            0.0
        } else {
            self.chroma / (self.j / 100.0).sqrt()
        };

        let t = (alpha / (1.64 - 0.29f64.powf(vc.n)).powf(0.73)).powf(1.0 / 0.9);
        let h_rad = self.hue * PI / 180.0;

        let e_hue = 0.25 * ((h_rad + 2.0).cos() + 3.8);
        let ac = vc.aw * (self.j / 100.0).powf(1.0 / vc.c / vc.z);
        let p1 = e_hue * (50000.0 / 13.0) * vc.nc * vc.ncb;
        let p2 = ac / vc.nbb;

        let h_sin = h_rad.sin();
        let h_cos = h_rad.cos();

        let gamma = 23.0 * (p2 + 0.305) * t / (23.0 * p1 + 11.0 * t * h_cos + 108.0 * t * h_sin);
        let a = gamma * h_cos;
        let b = gamma * h_sin;
        let r_a = (460.0 * p2 + 451.0 * a + 288.0 * b) / 1403.0;
        let g_a = (460.0 * p2 - 891.0 * a - 261.0 * b) / 1403.0;
        let b_a = (460.0 * p2 - 220.0 * a - 6300.0 * b) / 1403.0;

        let r_c_base = js_max0((27.13 * r_a.abs()) / (400.0 - r_a.abs()));
        let r_c = f64::from(math::signum(r_a)) * (100.0 / vc.fl) * r_c_base.powf(1.0 / 0.42);
        let g_c_base = js_max0((27.13 * g_a.abs()) / (400.0 - g_a.abs()));
        let g_c = f64::from(math::signum(g_a)) * (100.0 / vc.fl) * g_c_base.powf(1.0 / 0.42);
        let b_c_base = js_max0((27.13 * b_a.abs()) / (400.0 - b_a.abs()));
        let b_c = f64::from(math::signum(b_a)) * (100.0 / vc.fl) * b_c_base.powf(1.0 / 0.42);
        let r_f = r_c / vc.rgb_d[0];
        let g_f = g_c / vc.rgb_d[1];
        let b_f = b_c / vc.rgb_d[2];

        let x = 1.86206786 * r_f - 1.01125463 * g_f + 0.14918677 * b_f;
        let y = 0.38752654 * r_f + 0.62144744 * g_f - 0.00897398 * b_f;
        let z = -0.01584150 * r_f - 0.03412294 * g_f + 1.04996444 * b_f;
        [x, y, z]
    }
}

/// CAM16 viewing conditions, with upstream's field names in snake case.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewingConditions {
    pub n: f64,
    pub aw: f64,
    pub nbb: f64,
    pub ncb: f64,
    pub c: f64,
    pub nc: f64,
    pub rgb_d: [f64; 3],
    pub fl: f64,
    pub f_l_root: f64,
    pub z: f64,
}

static STANDARD_VIEWING_CONDITIONS: LazyLock<ViewingConditions> = LazyLock::new(|| {
    ViewingConditions::make(
        utils::white_point_d65(),
        (200.0 / PI) * utils::y_from_lstar(50.0) / 100.0,
        50.0,
        2.0,
        false,
    )
});

impl ViewingConditions {
    /// Upstream `ViewingConditions.make`.
    pub fn make(
        white_point: [f64; 3],
        adapting_luminance: f64,
        background_lstar: f64,
        surround: f64,
        discounting_illuminant: bool,
    ) -> ViewingConditions {
        let xyz = white_point;
        let r_w = xyz[0] * 0.401288 + xyz[1] * 0.650173 + xyz[2] * -0.051461;
        let g_w = xyz[0] * -0.250268 + xyz[1] * 1.204414 + xyz[2] * 0.045854;
        let b_w = xyz[0] * -0.002079 + xyz[1] * 0.048952 + xyz[2] * 0.953127;
        let f = 0.8 + surround / 10.0;
        let c = if f >= 0.9 {
            math::lerp(0.59, 0.69, (f - 0.9) * 10.0)
        } else {
            math::lerp(0.525, 0.59, (f - 0.8) * 10.0)
        };
        let mut d = if discounting_illuminant {
            1.0
        } else {
            f * (1.0 - (1.0 / 3.6) * ((-adapting_luminance - 42.0) / 92.0).exp())
        };
        d = d.clamp(0.0, 1.0);
        let nc = f;
        let rgb_d = [
            d * (100.0 / r_w) + 1.0 - d,
            d * (100.0 / g_w) + 1.0 - d,
            d * (100.0 / b_w) + 1.0 - d,
        ];
        let k = 1.0 / (5.0 * adapting_luminance + 1.0);
        let k4 = k * k * k * k;
        let k4_f = 1.0 - k4;
        let fl = k4 * adapting_luminance + 0.1 * k4_f * k4_f * (5.0 * adapting_luminance).cbrt();
        let n = utils::y_from_lstar(background_lstar) / white_point[1];
        let z = 1.48 + n.sqrt();
        let nbb = 0.725 / n.powf(0.2);
        let ncb = nbb;
        let rgb_a_factors = [
            (fl * rgb_d[0] * r_w / 100.0).powf(0.42),
            (fl * rgb_d[1] * g_w / 100.0).powf(0.42),
            (fl * rgb_d[2] * b_w / 100.0).powf(0.42),
        ];

        let rgb_a = [
            (400.0 * rgb_a_factors[0]) / (rgb_a_factors[0] + 27.13),
            (400.0 * rgb_a_factors[1]) / (rgb_a_factors[1] + 27.13),
            (400.0 * rgb_a_factors[2]) / (rgb_a_factors[2] + 27.13),
        ];

        let aw = (2.0 * rgb_a[0] + rgb_a[1] + 0.05 * rgb_a[2]) * nbb;
        ViewingConditions {
            n,
            aw,
            nbb,
            ncb,
            c,
            nc,
            rgb_d,
            fl,
            f_l_root: fl.powf(0.25),
            z,
        }
    }

    /// Upstream `ViewingConditions.DEFAULT` (`make()` with its defaults).
    pub fn standard() -> &'static ViewingConditions {
        &STANDARD_VIEWING_CONDITIONS
    }
}

impl Default for ViewingConditions {
    fn default() -> ViewingConditions {
        *ViewingConditions::standard()
    }
}

/// Hue, chroma, tone: CAM16 hue and chroma with L* as tone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hct {
    argb: u32,
    hue: f64,
    chroma: f64,
    tone: f64,
}

impl Hct {
    fn from_argb(argb: u32) -> Hct {
        let cam = Cam16::from_int(argb);
        Hct {
            argb,
            hue: cam.hue,
            chroma: cam.chroma,
            tone: utils::lstar_from_argb(argb),
        }
    }

    /// The closest sRGB colour to that HCT.
    pub fn from(hue: f64, chroma: f64, tone: f64) -> Hct {
        Hct::from_argb(HctSolver::solve_to_int(hue, chroma, tone))
    }

    /// The HCT of an ARGB colour.
    pub fn from_int(argb: u32) -> Hct {
        Hct::from_argb(argb)
    }

    /// ARGB.
    pub fn to_int(&self) -> u32 {
        self.argb
    }

    /// Hue in degrees.
    pub fn hue(&self) -> f64 {
        self.hue
    }

    /// Chroma.
    pub fn chroma(&self) -> f64 {
        self.chroma
    }

    /// Tone (L*).
    pub fn tone(&self) -> f64 {
        self.tone
    }

    /// Upstream `set hue`: re-solved, chroma may drop.
    pub fn set_hue(&mut self, hue: f64) {
        *self = Hct::from_argb(HctSolver::solve_to_int(hue, self.chroma, self.tone));
    }

    /// Upstream `set chroma`.
    pub fn set_chroma(&mut self, chroma: f64) {
        *self = Hct::from_argb(HctSolver::solve_to_int(self.hue, chroma, self.tone));
    }

    /// Upstream `set tone`.
    pub fn set_tone(&mut self, tone: f64) {
        *self = Hct::from_argb(HctSolver::solve_to_int(self.hue, self.chroma, tone));
    }

    /// Upstream `Hct.isBlue`.
    pub fn is_blue(hue: f64) -> bool {
        (250.0..270.0).contains(&hue)
    }

    /// Upstream `Hct.isYellow`.
    pub fn is_yellow(hue: f64) -> bool {
        (105.0..125.0).contains(&hue)
    }

    /// Upstream `Hct.isCyan`.
    pub fn is_cyan(hue: f64) -> bool {
        (170.0..207.0).contains(&hue)
    }

    /// This colour as seen in other viewing conditions.
    pub fn in_viewing_conditions(&self, vc: &ViewingConditions) -> Hct {
        // 1. Use CAM16 to find XYZ coordinates of color in specified VC.
        let cam = Cam16::from_int(self.to_int());
        let viewed_in_vc = cam.xyz_in_viewing_conditions(vc);

        // 2. Create CAM16 of those XYZ coordinates in default VC.
        let recast_in_vc = Cam16::from_xyz_in_viewing_conditions(
            viewed_in_vc[0],
            viewed_in_vc[1],
            viewed_in_vc[2],
            ViewingConditions::standard(),
        );

        // 3. Create HCT from:
        // - CAM16 using default VC with XYZ coordinates in specified VC.
        // - L* converted from Y in XYZ coordinates in specified VC.
        Hct::from(
            recast_in_vc.hue,
            recast_in_vc.chroma,
            utils::lstar_from_y(viewed_in_vc[1]),
        )
    }
}

const SCALED_DISCOUNT_FROM_LINRGB: [[f64; 3]; 3] = [
    [
        0.001200833568784504,
        0.002389694492170889,
        0.0002795742885861124,
    ],
    [
        0.0005891086651375999,
        0.0029785502573438758,
        0.0003270666104008398,
    ],
    [
        0.00010146692491640572,
        0.0005364214359186694,
        0.0032979401770712076,
    ],
];

const LINRGB_FROM_SCALED_DISCOUNT: [[f64; 3]; 3] = [
    [1373.2198709594231, -1100.4251190754821, -7.278681089101213],
    [-271.815969077903, 559.6580465940733, -32.46047482791194],
    [1.9622899599665666, -57.173814538844006, 308.7233197812385],
];

const Y_FROM_LINRGB: [f64; 3] = [0.2126, 0.7152, 0.0722];

const CRITICAL_PLANES: [f64; 255] = [
    0.015176349177441876,
    0.045529047532325624,
    0.07588174588720938,
    0.10623444424209313,
    0.13658714259697685,
    0.16693984095186062,
    0.19729253930674434,
    0.2276452376616281,
    0.2579979360165119,
    0.28835063437139563,
    0.3188300904430532,
    0.350925934958123,
    0.3848314933096426,
    0.42057480301049466,
    0.458183274052838,
    0.4976837250274023,
    0.5391024159806381,
    0.5824650784040898,
    0.6277969426914107,
    0.6751227633498623,
    0.7244668422128921,
    0.775853049866786,
    0.829304845476233,
    0.8848452951698498,
    0.942497089126609,
    1.0022825574869039,
    1.0642236851973577,
    1.1283421258858297,
    1.1946592148522128,
    1.2631959812511864,
    1.3339731595349034,
    1.407011200216447,
    1.4823302800086415,
    1.5599503113873272,
    1.6398909516233677,
    1.7221716113234105,
    1.8068114625156377,
    1.8938294463134073,
    1.9832442801866852,
    2.075074464868551,
    2.1693382909216234,
    2.2660538449872063,
    2.36523901573795,
    2.4669114995532007,
    2.5710888059345764,
    2.6777882626779785,
    2.7870270208169257,
    2.898822059350997,
    3.0131901897720907,
    3.1301480604002863,
    3.2497121605402226,
    3.3718988244681087,
    3.4967242352587946,
    3.624204428461639,
    3.754355295633311,
    3.887192587735158,
    4.022731918402185,
    4.160988767090289,
    4.301978482107941,
    4.445716283538092,
    4.592217266055746,
    4.741496401646282,
    4.893568542229298,
    5.048448422192488,
    5.20615066083972,
    5.3666897647573375,
    5.5300801301023865,
    5.696336044816294,
    5.865471690767354,
    6.037501145825082,
    6.212438385869475,
    6.390297286737924,
    6.571091626112461,
    6.7548350853498045,
    6.941541251256611,
    7.131223617812143,
    7.323895587840543,
    7.5195704746346665,
    7.7182615035334345,
    7.919981813454504,
    8.124744458384042,
    8.332562408825165,
    8.543448553206703,
    8.757415699253682,
    8.974476575321063,
    9.194643831691977,
    9.417930041841839,
    9.644347703669503,
    9.873909240696694,
    10.106627003236781,
    10.342513269534024,
    10.58158024687427,
    10.8238400726681,
    11.069304815507364,
    11.317986476196008,
    11.569896988756009,
    11.825048221409341,
    12.083451977536606,
    12.345119996613247,
    12.610063955123938,
    12.878295467455942,
    13.149826086772048,
    13.42466730586372,
    13.702830557985108,
    13.984327217668513,
    14.269168601521828,
    14.55736596900856,
    14.848930523210871,
    15.143873411576273,
    15.44220572664832,
    15.743938506781891,
    16.04908273684337,
    16.35764934889634,
    16.66964922287304,
    16.985093187232053,
    17.30399201960269,
    17.62635644741625,
    17.95219714852476,
    18.281524751807332,
    18.614349837764564,
    18.95068293910138,
    19.290534541298456,
    19.633915083172692,
    19.98083495742689,
    20.331304511189067,
    20.685334046541502,
    21.042933821039977,
    21.404114048223256,
    21.76888489811322,
    22.137256497705877,
    22.50923893145328,
    22.884842241736916,
    23.264076429332462,
    23.6469514538663,
    24.033477234264016,
    24.42366364919083,
    24.817520537484558,
    25.21505769858089,
    25.61628489293138,
    26.021211842414342,
    26.429848230738664,
    26.842203703840827,
    27.258287870275353,
    27.678110301598522,
    28.10168053274597,
    28.529008062403893,
    28.96010235337422,
    29.39497283293396,
    29.83362889318845,
    30.276079891419332,
    30.722335150426627,
    31.172403958865512,
    31.62629557157785,
    32.08401920991837,
    32.54558406207592,
    33.010999283389665,
    33.4802739966603,
    33.953417292456834,
    34.430438229418264,
    34.911345834551085,
    35.39614910352207,
    35.88485700094671,
    36.37747846067349,
    36.87402238606382,
    37.37449765026789,
    37.87891309649659,
    38.38727753828926,
    38.89959975977785,
    39.41588851594697,
    39.93615253289054,
    40.460400508064545,
    40.98864111053629,
    41.520882981230194,
    42.05713473317016,
    42.597404951718396,
    43.141702194811224,
    43.6900349931913,
    44.24241185063697,
    44.798841244188324,
    45.35933162437017,
    45.92389141541209,
    46.49252901546552,
    47.065252796817916,
    47.64207110610409,
    48.22299226451468,
    48.808024568002054,
    49.3971762874833,
    49.9904556690408,
    50.587870934119984,
    51.189430279724725,
    51.79514187861014,
    52.40501387947288,
    53.0190544071392,
    53.637271562750364,
    54.259673423945976,
    54.88626804504493,
    55.517063457223934,
    56.15206766869424,
    56.79128866487574,
    57.43473440856916,
    58.08241284012621,
    58.734331877617365,
    59.39049941699807,
    60.05092333227251,
    60.715611475655585,
    61.38457167773311,
    62.057811747619894,
    62.7353394731159,
    63.417162620860914,
    64.10328893648692,
    64.79372614476921,
    65.48848194977529,
    66.18756403501224,
    66.89098006357258,
    67.59873767827808,
    68.31084450182222,
    69.02730813691093,
    69.74813616640164,
    70.47333615344107,
    71.20291564160104,
    71.93688215501312,
    72.67524319850172,
    73.41800625771542,
    74.16517879925733,
    74.9167682708136,
    75.67278210128072,
    76.43322770089146,
    77.1981124613393,
    77.96744375590167,
    78.74122893956174,
    79.51947534912904,
    80.30219030335869,
    81.08938110306934,
    81.88105503125999,
    82.67721935322541,
    83.4778813166706,
    84.28304815182372,
    85.09272707154808,
    85.90692527145302,
    86.72564993000343,
    87.54890820862819,
    88.3767072518277,
    89.2090541872801,
    90.04595612594655,
    90.88742016217518,
    91.73345337380438,
    92.58406282226491,
    93.43925555268066,
    94.29903859396902,
    95.16341895893969,
    96.03240364439274,
    96.9059996312159,
    97.78421388448044,
    98.6670533535366,
    99.55452497210776,
];

/// Upstream `HctSolver`: HCT to sRGB.
pub struct HctSolver;

impl HctSolver {
    /// Upstream `sanitizeRadians`.
    fn sanitize_radians(angle: f64) -> f64 {
        (angle + PI * 8.0) % (PI * 2.0)
    }

    /// Delinearizes an RGB component, returning a floating-point number.
    fn true_delinearized(rgb_component: f64) -> f64 {
        let normalized = rgb_component / 100.0;
        let delinearized = if normalized <= 0.0031308 {
            normalized * 12.92
        } else {
            1.055 * normalized.powf(1.0 / 2.4) - 0.055
        };
        delinearized * 255.0
    }

    fn chromatic_adaptation(component: f64) -> f64 {
        let af = component.abs().powf(0.42);
        f64::from(math::signum(component)) * 400.0 * af / (af + 27.13)
    }

    /// The hue of a linear RGB colour, in radians.
    fn hue_of(linrgb: [f64; 3]) -> f64 {
        let scaled_discount = math::matrix_multiply(linrgb, &SCALED_DISCOUNT_FROM_LINRGB);
        let r_a = HctSolver::chromatic_adaptation(scaled_discount[0]);
        let g_a = HctSolver::chromatic_adaptation(scaled_discount[1]);
        let b_a = HctSolver::chromatic_adaptation(scaled_discount[2]);
        // Redness-greenness.
        let a = (11.0 * r_a + -12.0 * g_a + b_a) / 11.0;
        // Yellowness-blueness.
        let b = (r_a + g_a - 2.0 * b_a) / 9.0;
        b.atan2(a)
    }

    fn are_in_cyclic_order(a: f64, b: f64, c: f64) -> bool {
        let delta_ab = HctSolver::sanitize_radians(b - a);
        let delta_ac = HctSolver::sanitize_radians(c - a);
        delta_ab < delta_ac
    }

    /// Solves the lerp equation.
    fn intercept(source: f64, mid: f64, target: f64) -> f64 {
        (mid - source) / (target - source)
    }

    fn lerp_point(source: [f64; 3], t: f64, target: [f64; 3]) -> [f64; 3] {
        [
            source[0] + (target[0] - source[0]) * t,
            source[1] + (target[1] - source[1]) * t,
            source[2] + (target[2] - source[2]) * t,
        ]
    }

    /// Intersects a segment with a plane.
    fn set_coordinate(
        source: [f64; 3],
        coordinate: f64,
        target: [f64; 3],
        axis: usize,
    ) -> [f64; 3] {
        let t = HctSolver::intercept(source[axis], coordinate, target[axis]);
        HctSolver::lerp_point(source, t, target)
    }

    fn is_bounded(x: f64) -> bool {
        (0.0..=100.0).contains(&x)
    }

    /// Returns the nth possible vertex of the polygonal intersection.
    fn nth_vertex(y: f64, n: u32) -> [f64; 3] {
        let k_r = Y_FROM_LINRGB[0];
        let k_g = Y_FROM_LINRGB[1];
        let k_b = Y_FROM_LINRGB[2];
        let coord_a = if n % 4 <= 1 { 0.0 } else { 100.0 };
        let coord_b = if n.is_multiple_of(2) { 0.0 } else { 100.0 };
        if n < 4 {
            let g = coord_a;
            let b = coord_b;
            let r = (y - g * k_g - b * k_b) / k_r;
            if HctSolver::is_bounded(r) {
                [r, g, b]
            } else {
                [-1.0, -1.0, -1.0]
            }
        } else if n < 8 {
            let b = coord_a;
            let r = coord_b;
            let g = (y - r * k_r - b * k_b) / k_g;
            if HctSolver::is_bounded(g) {
                [r, g, b]
            } else {
                [-1.0, -1.0, -1.0]
            }
        } else {
            let r = coord_a;
            let g = coord_b;
            let b = (y - r * k_r - g * k_g) / k_b;
            if HctSolver::is_bounded(b) {
                [r, g, b]
            } else {
                [-1.0, -1.0, -1.0]
            }
        }
    }

    /// Finds the segment containing the desired colour.
    fn bisect_to_segment(y: f64, target_hue: f64) -> [[f64; 3]; 2] {
        let mut left = [-1.0, -1.0, -1.0];
        let mut right = left;
        let mut left_hue = 0.0;
        let mut right_hue = 0.0;
        let mut initialized = false;
        let mut uncut = true;
        for n in 0..12 {
            let mid = HctSolver::nth_vertex(y, n);
            if mid[0] < 0.0 {
                continue;
            }
            let mid_hue = HctSolver::hue_of(mid);
            if !initialized {
                left = mid;
                right = mid;
                left_hue = mid_hue;
                right_hue = mid_hue;
                initialized = true;
                continue;
            }
            if uncut || HctSolver::are_in_cyclic_order(left_hue, mid_hue, right_hue) {
                uncut = false;
                if HctSolver::are_in_cyclic_order(left_hue, target_hue, mid_hue) {
                    right = mid;
                    right_hue = mid_hue;
                } else {
                    left = mid;
                    left_hue = mid_hue;
                }
            }
        }
        [left, right]
    }

    fn midpoint(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [
            (a[0] + b[0]) / 2.0,
            (a[1] + b[1]) / 2.0,
            (a[2] + b[2]) / 2.0,
        ]
    }

    fn critical_plane_below(x: f64) -> f64 {
        (x - 0.5).floor()
    }

    fn critical_plane_above(x: f64) -> f64 {
        (x - 0.5).ceil()
    }

    /// Finds a colour with the given Y and hue on the boundary of the cube.
    fn bisect_to_limit(y: f64, target_hue: f64) -> [f64; 3] {
        let segment = HctSolver::bisect_to_segment(y, target_hue);
        let mut left = segment[0];
        let mut left_hue = HctSolver::hue_of(left);
        let mut right = segment[1];
        for axis in 0..3 {
            if left[axis] != right[axis] {
                let mut l_plane;
                let mut r_plane;
                if left[axis] < right[axis] {
                    l_plane =
                        HctSolver::critical_plane_below(HctSolver::true_delinearized(left[axis]));
                    r_plane =
                        HctSolver::critical_plane_above(HctSolver::true_delinearized(right[axis]));
                } else {
                    l_plane =
                        HctSolver::critical_plane_above(HctSolver::true_delinearized(left[axis]));
                    r_plane =
                        HctSolver::critical_plane_below(HctSolver::true_delinearized(right[axis]));
                }
                for _ in 0..8 {
                    if (r_plane - l_plane).abs() <= 1.0 {
                        break;
                    }
                    let m_plane = ((l_plane + r_plane) / 2.0).floor();
                    // JavaScript's out-of-range array read is `undefined`.
                    let mid_plane_coordinate = if m_plane >= 0.0 {
                        CRITICAL_PLANES
                            .get(m_plane as usize)
                            .copied()
                            .unwrap_or(f64::NAN)
                    } else {
                        f64::NAN
                    };
                    let mid = HctSolver::set_coordinate(left, mid_plane_coordinate, right, axis);
                    let mid_hue = HctSolver::hue_of(mid);
                    if HctSolver::are_in_cyclic_order(left_hue, target_hue, mid_hue) {
                        right = mid;
                        r_plane = m_plane;
                    } else {
                        left = mid;
                        left_hue = mid_hue;
                        l_plane = m_plane;
                    }
                }
            }
        }
        HctSolver::midpoint(left, right)
    }

    fn inverse_chromatic_adaptation(adapted: f64) -> f64 {
        let adapted_abs = adapted.abs();
        let base = js_max0(27.13 * adapted_abs / (400.0 - adapted_abs));
        f64::from(math::signum(adapted)) * base.powf(1.0 / 0.42)
    }

    /// Finds a colour with the given hue, chroma, and Y by iterating J.
    /// Returns 0 when the colour is out of gamut.
    fn find_result_by_j(hue_radians: f64, chroma: f64, y: f64) -> u32 {
        // Initial estimate of j.
        let mut j = y.sqrt() * 11.0;
        // Operations inlined from Cam16 to avoid repeated calculation.
        let vc = ViewingConditions::standard();
        let t_inner_coeff = 1.0 / (1.64 - 0.29f64.powf(vc.n)).powf(0.73);
        let e_hue = 0.25 * ((hue_radians + 2.0).cos() + 3.8);
        let p1 = e_hue * (50000.0 / 13.0) * vc.nc * vc.ncb;
        let h_sin = hue_radians.sin();
        let h_cos = hue_radians.cos();
        for iteration_round in 0..5 {
            let j_normalized = j / 100.0;
            let alpha = if chroma == 0.0 || j == 0.0 {
                0.0
            } else {
                chroma / j_normalized.sqrt()
            };
            let t = (alpha * t_inner_coeff).powf(1.0 / 0.9);
            let ac = vc.aw * j_normalized.powf(1.0 / vc.c / vc.z);
            let p2 = ac / vc.nbb;
            let gamma =
                23.0 * (p2 + 0.305) * t / (23.0 * p1 + 11.0 * t * h_cos + 108.0 * t * h_sin);
            let a = gamma * h_cos;
            let b = gamma * h_sin;
            let r_a = (460.0 * p2 + 451.0 * a + 288.0 * b) / 1403.0;
            let g_a = (460.0 * p2 - 891.0 * a - 261.0 * b) / 1403.0;
            let b_a = (460.0 * p2 - 220.0 * a - 6300.0 * b) / 1403.0;
            let r_c_scaled = HctSolver::inverse_chromatic_adaptation(r_a);
            let g_c_scaled = HctSolver::inverse_chromatic_adaptation(g_a);
            let b_c_scaled = HctSolver::inverse_chromatic_adaptation(b_a);
            let linrgb = math::matrix_multiply(
                [r_c_scaled, g_c_scaled, b_c_scaled],
                &LINRGB_FROM_SCALED_DISCOUNT,
            );
            if linrgb[0] < 0.0 || linrgb[1] < 0.0 || linrgb[2] < 0.0 {
                return 0;
            }
            let k_r = Y_FROM_LINRGB[0];
            let k_g = Y_FROM_LINRGB[1];
            let k_b = Y_FROM_LINRGB[2];
            let fnj = k_r * linrgb[0] + k_g * linrgb[1] + k_b * linrgb[2];
            if fnj <= 0.0 {
                return 0;
            }
            if iteration_round == 4 || (fnj - y).abs() < 0.002 {
                if linrgb[0] > 100.01 || linrgb[1] > 100.01 || linrgb[2] > 100.01 {
                    return 0;
                }
                return utils::argb_from_linrgb(linrgb);
            }
            // Iterates with Newton method, using 2 * fn(j) / j as the
            // approximation of fn'(j).
            j -= (fnj - y) * j / (2.0 * fnj);
        }
        0
    }

    /// The ARGB closest to the HCT.
    pub fn solve_to_int(hue_degrees: f64, chroma: f64, lstar: f64) -> u32 {
        if chroma < 0.0001 || lstar < 0.0001 || lstar > 99.9999 {
            return utils::argb_from_lstar(lstar);
        }
        let hue_degrees = math::sanitize_degrees_double(hue_degrees);
        let hue_radians = hue_degrees / 180.0 * PI;
        let y = utils::y_from_lstar(lstar);
        let exact_answer = HctSolver::find_result_by_j(hue_radians, chroma, y);
        if exact_answer != 0 {
            return exact_answer;
        }
        let linrgb = HctSolver::bisect_to_limit(y, hue_radians);
        utils::argb_from_linrgb(linrgb)
    }

    /// The CAM16 of [`HctSolver::solve_to_int`].
    pub fn solve_to_cam(hue_degrees: f64, chroma: f64, lstar: f64) -> Cam16 {
        Cam16::from_int(HctSolver::solve_to_int(hue_degrees, chroma, lstar))
    }
}
