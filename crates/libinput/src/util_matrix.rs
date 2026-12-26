// Ported from libinput 1.31.3 (MIT):
//   src/util-matrix.h
// See LICENSES/libinput-MIT.txt.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Matrix {
    /// `[row][col]`
    pub val: [[f32; 3]; 3],
}

pub fn deg2rad(degree: i32) -> f64 {
    PI * degree as f64 / 180.0
}

pub fn rad2deg(rad: f64) -> f64 {
    180.0 / PI * rad
}

pub fn matrix_init_identity(m: &mut Matrix) {
    *m = Matrix::default();
    m.val[0][0] = 1.0;
    m.val[1][1] = 1.0;
    m.val[2][2] = 1.0;
}

pub fn matrix_from_farray6(m: &mut Matrix, values: &[f32; 6]) {
    matrix_init_identity(m);
    m.val[0][0] = values[0];
    m.val[0][1] = values[1];
    m.val[0][2] = values[2];
    m.val[1][0] = values[3];
    m.val[1][1] = values[4];
    m.val[1][2] = values[5];
}

pub fn matrix_init_scale(m: &mut Matrix, sx: f32, sy: f32) {
    matrix_init_identity(m);
    m.val[0][0] = sx;
    m.val[1][1] = sy;
}

pub fn matrix_init_translate(m: &mut Matrix, x: f32, y: f32) {
    matrix_init_identity(m);
    m.val[0][2] = x;
    m.val[1][2] = y;
}

pub fn matrix_init_rotate(m: &mut Matrix, degrees: i32) {
    let s = deg2rad(degrees).sin();
    let c = deg2rad(degrees).cos();
    matrix_init_identity(m);
    m.val[0][0] = c as f32;
    m.val[0][1] = -s as f32;
    m.val[1][0] = s as f32;
    m.val[1][1] = c as f32;
}

pub fn matrix_is_identity(m: &Matrix) -> bool {
    m.val[0][0] == 1.0
        && m.val[0][1] == 0.0
        && m.val[0][2] == 0.0
        && m.val[1][0] == 0.0
        && m.val[1][1] == 1.0
        && m.val[1][2] == 0.0
        && m.val[2][0] == 0.0
        && m.val[2][1] == 0.0
        && m.val[2][2] == 1.0
}

pub fn matrix_mult(dest: &mut Matrix, m1: &Matrix, m2: &Matrix) {
    let mut m = Matrix::default(); // allow for dest == m1 or dest == m2
    for row in 0..3 {
        for col in 0..3 {
            let mut v = 0.0f64;
            for i in 0..3 {
                v += (m1.val[row][i] * m2.val[i][col]) as f64;
            }
            m.val[row][col] = v as f32;
        }
    }
    *dest = m;
}

pub fn matrix_mult_vec(m: &Matrix, x: &mut i32, y: &mut i32) {
    let tx = *x as f32 * m.val[0][0] + *y as f32 * m.val[0][1] + m.val[0][2];
    let ty = *x as f32 * m.val[1][0] + *y as f32 * m.val[1][1] + m.val[1][2];
    *x = tx as i32;
    *y = ty as i32;
}

pub fn matrix_mult_vec_double(m: &Matrix, x: &mut f64, y: &mut f64) {
    let tx = *x * m.val[0][0] as f64 + *y * m.val[0][1] as f64 + m.val[0][2] as f64;
    let ty = *x * m.val[1][0] as f64 + *y * m.val[1][1] as f64 + m.val[1][2] as f64;
    *x = tx;
    *y = ty;
}

pub fn matrix_to_farray6(m: &Matrix, out: &mut [f32; 6]) {
    out[0] = m.val[0][0];
    out[1] = m.val[0][1];
    out[2] = m.val[0][2];
    out[3] = m.val[1][0];
    out[4] = m.val[1][1];
    out[5] = m.val[1][2];
}

pub fn matrix_to_relative(dest: &mut Matrix, src: &Matrix) {
    matrix_init_identity(dest);
    dest.val[0][0] = src.val[0][0];
    dest.val[0][1] = src.val[0][1];
    dest.val[1][0] = src.val[1][0];
    dest.val[1][1] = src.val[1][1];
}
