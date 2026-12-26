// Ported from libinput 1.31.3 (MIT):
//   test/test-library-version.c (the meson test `library-version`)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the C program is a `main` with asserts; here it is one test. `LIBINPUT_LT_VERSION` is a constant of the crate
// PORT: (see libinput_version.rs) instead of a meson-defined macro.

use hypertk_libinput::libinput_version::LIBINPUT_LT_VERSION;

#[test]
fn library_version() {
    let version = LIBINPUT_LT_VERSION;

    // sscanf(version, "%d:%d:%d", &C, &R, &A) must read three numbers
    let numbers: Vec<i32> = version
        .split(':')
        .map(|n| n.parse().expect("a number"))
        .collect();
    assert_eq!(numbers.len(), 3);
    let (c, r, a) = (numbers[0], numbers[1], numbers[2]);

    assert!(c >= 17);
    assert!(r >= 0);
    assert!(a >= 7);

    // Binary compatibility broken?
    assert!(r != 0 || a != 0);

    // The first stable API in 0.12 had 10:0:0
    assert_eq!(c - a, 10);
}
