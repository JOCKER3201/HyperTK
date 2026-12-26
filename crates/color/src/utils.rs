//! Ported from Material Color Utilities (Apache-2.0):
//!   typescript/utils/color_utils.ts, math_utils.ts, string_utils.ts
//! Copyright 2021 Google LLC. See LICENSE (Apache-2.0) and NOTICE.
//!
//! PORT: three submodules of free functions; ARGB is `u32`, 8-bit channels
//! are `u8`; `argb_from_hex` returns `None` where upstream throws (or, for
//! digits that are not hexadecimal, silently produces zero channels).

/// Colour conversions (upstream `color_utils`).
pub mod color {
    use super::math;

    const SRGB_TO_XYZ: [[f64; 3]; 3] = [
        [0.41233895, 0.35762064, 0.18051042],
        [0.2126, 0.7152, 0.0722],
        [0.01932141, 0.11916382, 0.95034478],
    ];

    const XYZ_TO_SRGB: [[f64; 3]; 3] = [
        [
            3.2413774792388685,
            -1.5376652402851851,
            -0.49885366846268053,
        ],
        [-0.9691452513005321, 1.8758853451067872, 0.04156585616912061],
        [
            0.05562093689691305,
            -0.20395524564742123,
            1.0571799111220335,
        ],
    ];

    const WHITE_POINT_D65: [f64; 3] = [95.047, 100.0, 108.883];

    /// sRGB channels to ARGB, opaque.
    pub fn argb_from_rgb(red: u8, green: u8, blue: u8) -> u32 {
        0xff00_0000 | (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue)
    }

    /// Linear RGB (0..100 per channel) to ARGB.
    pub fn argb_from_linrgb(linrgb: [f64; 3]) -> u32 {
        let r = delinearized(linrgb[0]);
        let g = delinearized(linrgb[1]);
        let b = delinearized(linrgb[2]);
        argb_from_rgb(r, g, b)
    }

    /// Alpha channel.
    pub fn alpha_from_argb(argb: u32) -> u8 {
        (argb >> 24) as u8
    }

    /// Red channel.
    pub fn red_from_argb(argb: u32) -> u8 {
        (argb >> 16) as u8
    }

    /// Green channel.
    pub fn green_from_argb(argb: u32) -> u8 {
        (argb >> 8) as u8
    }

    /// Blue channel.
    pub fn blue_from_argb(argb: u32) -> u8 {
        argb as u8
    }

    /// Whether alpha is 255.
    pub fn is_opaque(argb: u32) -> bool {
        alpha_from_argb(argb) == 255
    }

    /// XYZ (D65, 0..100) to ARGB.
    pub fn argb_from_xyz(x: f64, y: f64, z: f64) -> u32 {
        let matrix = &XYZ_TO_SRGB;
        let linear_r = matrix[0][0] * x + matrix[0][1] * y + matrix[0][2] * z;
        let linear_g = matrix[1][0] * x + matrix[1][1] * y + matrix[1][2] * z;
        let linear_b = matrix[2][0] * x + matrix[2][1] * y + matrix[2][2] * z;
        let r = delinearized(linear_r);
        let g = delinearized(linear_g);
        let b = delinearized(linear_b);
        argb_from_rgb(r, g, b)
    }

    /// ARGB to XYZ.
    pub fn xyz_from_argb(argb: u32) -> [f64; 3] {
        let r = linearized(red_from_argb(argb));
        let g = linearized(green_from_argb(argb));
        let b = linearized(blue_from_argb(argb));
        math::matrix_multiply([r, g, b], &SRGB_TO_XYZ)
    }

    /// L*a*b* to ARGB.
    pub fn argb_from_lab(l: f64, a: f64, b: f64) -> u32 {
        let white_point = WHITE_POINT_D65;
        let fy = (l + 16.0) / 116.0;
        let fx = a / 500.0 + fy;
        let fz = fy - b / 200.0;
        let x_normalized = lab_invf(fx);
        let y_normalized = lab_invf(fy);
        let z_normalized = lab_invf(fz);
        let x = x_normalized * white_point[0];
        let y = y_normalized * white_point[1];
        let z = z_normalized * white_point[2];
        argb_from_xyz(x, y, z)
    }

    /// ARGB to L*a*b*.
    pub fn lab_from_argb(argb: u32) -> [f64; 3] {
        let linear_r = linearized(red_from_argb(argb));
        let linear_g = linearized(green_from_argb(argb));
        let linear_b = linearized(blue_from_argb(argb));
        let matrix = &SRGB_TO_XYZ;
        let x = matrix[0][0] * linear_r + matrix[0][1] * linear_g + matrix[0][2] * linear_b;
        let y = matrix[1][0] * linear_r + matrix[1][1] * linear_g + matrix[1][2] * linear_b;
        let z = matrix[2][0] * linear_r + matrix[2][1] * linear_g + matrix[2][2] * linear_b;
        let white_point = WHITE_POINT_D65;
        let x_normalized = x / white_point[0];
        let y_normalized = y / white_point[1];
        let z_normalized = z / white_point[2];
        let fx = lab_f(x_normalized);
        let fy = lab_f(y_normalized);
        let fz = lab_f(z_normalized);
        let l = 116.0 * fy - 16.0;
        let a = 500.0 * (fx - fy);
        let b = 200.0 * (fy - fz);
        [l, a, b]
    }

    /// The grey of that L*.
    pub fn argb_from_lstar(lstar: f64) -> u32 {
        let y = y_from_lstar(lstar);
        let component = delinearized(y);
        argb_from_rgb(component, component, component)
    }

    /// L* of a colour.
    pub fn lstar_from_argb(argb: u32) -> f64 {
        let y = xyz_from_argb(argb)[1];
        116.0 * lab_f(y / 100.0) - 16.0
    }

    /// Y (0..100) from L*.
    pub fn y_from_lstar(lstar: f64) -> f64 {
        100.0 * lab_invf((lstar + 16.0) / 116.0)
    }

    /// L* from Y (0..100).
    pub fn lstar_from_y(y: f64) -> f64 {
        lab_f(y / 100.0) * 116.0 - 16.0
    }

    /// An 8-bit sRGB component to linear (0..100).
    pub fn linearized(rgb_component: u8) -> f64 {
        let normalized = f64::from(rgb_component) / 255.0;
        if normalized <= 0.040449936 {
            normalized / 12.92 * 100.0
        } else {
            ((normalized + 0.055) / 1.055).powf(2.4) * 100.0
        }
    }

    /// A linear component (0..100) to 8-bit sRGB, rounded and clamped.
    pub fn delinearized(rgb_component: f64) -> u8 {
        let normalized = rgb_component / 100.0;
        let delinearized = if normalized <= 0.0031308 {
            normalized * 12.92
        } else {
            1.055 * normalized.powf(1.0 / 2.4) - 0.055
        };
        // PORT: `Math.round` is round half up; `clampInt(0, 255, ..)`.
        let rounded = math::js_round(delinearized * 255.0);
        math::clamp_double(0.0, 255.0, rounded) as u8
    }

    /// The D65 white point in XYZ.
    pub fn white_point_d65() -> [f64; 3] {
        WHITE_POINT_D65
    }

    fn lab_f(t: f64) -> f64 {
        let e = 216.0 / 24389.0;
        let kappa = 24389.0 / 27.0;
        if t > e {
            t.powf(1.0 / 3.0)
        } else {
            (kappa * t + 16.0) / 116.0
        }
    }

    fn lab_invf(ft: f64) -> f64 {
        let e = 216.0 / 24389.0;
        let kappa = 24389.0 / 27.0;
        let ft3 = ft * ft * ft;
        if ft3 > e {
            ft3
        } else {
            (116.0 * ft - 16.0) / kappa
        }
    }
}

/// Numeric helpers (upstream `math_utils`).
pub mod math {
    /// JavaScript's `Math.round`: halves round towards positive infinity.
    pub(crate) fn js_round(x: f64) -> f64 {
        (x + 0.5).floor()
    }

    /// -1, 0 or 1.
    pub fn signum(num: f64) -> i32 {
        if num < 0.0 {
            -1
        } else if num == 0.0 {
            0
        } else {
            1
        }
    }

    /// Linear interpolation.
    pub fn lerp(start: f64, stop: f64, amount: f64) -> f64 {
        (1.0 - amount) * start + amount * stop
    }

    /// Clamps an integer.
    pub fn clamp_int(min: i32, max: i32, input: i32) -> i32 {
        if input < min {
            min
        } else if input > max {
            max
        } else {
            input
        }
    }

    /// Clamps a float.
    pub fn clamp_double(min: f64, max: f64, input: f64) -> f64 {
        if input < min {
            min
        } else if input > max {
            max
        } else {
            input
        }
    }

    /// Degrees into 0..360 (integer).
    pub fn sanitize_degrees_int(degrees: i32) -> i32 {
        let degrees = degrees % 360;
        if degrees < 0 { degrees + 360 } else { degrees }
    }

    /// Degrees into 0..360.
    pub fn sanitize_degrees_double(degrees: f64) -> f64 {
        let degrees = degrees % 360.0;
        if degrees < 0.0 {
            degrees + 360.0
        } else {
            degrees
        }
    }

    /// 1.0 or -1.0: the shorter way round from `from` to `to`.
    pub fn rotation_direction(from: f64, to: f64) -> f64 {
        let increasing_difference = sanitize_degrees_double(to - from);
        if increasing_difference <= 180.0 {
            1.0
        } else {
            -1.0
        }
    }

    /// The distance of two angles in degrees (0..180).
    pub fn difference_degrees(a: f64, b: f64) -> f64 {
        180.0 - ((a - b).abs() - 180.0).abs()
    }

    /// A row vector times a 3x3 matrix.
    pub fn matrix_multiply(row: [f64; 3], matrix: &[[f64; 3]; 3]) -> [f64; 3] {
        let a = row[0] * matrix[0][0] + row[1] * matrix[0][1] + row[2] * matrix[0][2];
        let b = row[0] * matrix[1][0] + row[1] * matrix[1][1] + row[2] * matrix[1][2];
        let c = row[0] * matrix[2][0] + row[1] * matrix[2][1] + row[2] * matrix[2][2];
        [a, b, c]
    }
}

/// Hex strings (upstream `string_utils`).
pub mod string {
    use super::color;

    /// `#rrggbb`, lowercase.
    pub fn hex_from_argb(argb: u32) -> String {
        let r = color::red_from_argb(argb);
        let g = color::green_from_argb(argb);
        let b = color::blue_from_argb(argb);
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// `#rgb`, `#rrggbb` or `#aarrggbb` (the leading `#` optional) to ARGB,
    /// always opaque (upstream drops the first two digits of eight); `None`
    /// for any other length or for characters that are not hexadecimal.
    pub fn argb_from_hex(hex: &str) -> Option<u32> {
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if !hex.is_ascii() {
            return None;
        }
        let digits = hex.as_bytes();
        let (r, g, b) = match digits.len() {
            3 => (
                parse_hex(&[digits[0], digits[0]])?,
                parse_hex(&[digits[1], digits[1]])?,
                parse_hex(&[digits[2], digits[2]])?,
            ),
            6 => (
                parse_hex(&digits[0..2])?,
                parse_hex(&digits[2..4])?,
                parse_hex(&digits[4..6])?,
            ),
            8 => (
                parse_hex(&digits[2..4])?,
                parse_hex(&digits[4..6])?,
                parse_hex(&digits[6..8])?,
            ),
            _ => return None,
        };
        Some(color::argb_from_rgb(r, g, b))
    }

    fn parse_hex(digits: &[u8]) -> Option<u8> {
        let text = std::str::from_utf8(digits).ok()?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u8::from_str_radix(text, 16).ok()
    }
}
