// Ported from libinput 1.31.3 (MIT):
//   src/libinput-versionsort.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: always the bundled implementation (musl has no versionsort); `versionsort` compares names.

use std::cmp::Ordering;

pub fn libinput_strverscmp(l0: &str, r0: &str) -> i32 {
    // NUL-terminated view
    let l: Vec<u8> = l0.bytes().chain(std::iter::once(0)).collect();
    let r: Vec<u8> = r0.bytes().chain(std::iter::once(0)).collect();
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);
    let mut dp = 0;
    let mut z = true;
    let mut i = 0;

    // Find maximal matching prefix and track its maximal digit
    // suffix and whether those digits are all zeros.
    while at(&l, i) == at(&r, i) {
        let c = at(&l, i);
        if c == 0 {
            return 0;
        }
        if !c.is_ascii_digit() {
            dp = i + 1;
            z = true;
        } else if c != b'0' {
            z = false;
        }
        i += 1;
    }

    if at(&l, dp) != b'0' && at(&r, dp) != b'0' {
        // If we're not looking at a digit sequence that began
        // with a zero, longest digit string is greater.
        let mut j = i;
        while at(&l, j).is_ascii_digit() {
            if !at(&r, j).is_ascii_digit() {
                return 1;
            }
            j += 1;
        }
        if at(&r, j).is_ascii_digit() {
            return -1;
        }
    } else if z && dp < i && (at(&l, i).is_ascii_digit() || at(&r, i).is_ascii_digit()) {
        // Otherwise, if common prefix of digit sequence is
        // all zeros, digits order less than non-digits.
        return at(&l, i).wrapping_sub(b'0') as i32 - at(&r, i).wrapping_sub(b'0') as i32;
    }

    at(&l, i) as i32 - at(&r, i) as i32
}

pub fn strverscmp(l0: &str, r0: &str) -> i32 {
    libinput_strverscmp(l0, r0)
}

pub fn versionsort(a: &str, b: &str) -> Ordering {
    libinput_strverscmp(a, b).cmp(&0)
}
