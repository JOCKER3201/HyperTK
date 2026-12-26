// Ported from libinput 1.31.3 (MIT):
//   test/test-utils.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the tests run on the litest harness' assertion macros (`mod support`) but need no device.
// PORT: `main()` of test-utils.c registers the tests with litest_runner (replaced by cargo's test harness).
// PORT: C out-parameters are return values, so "the output stays untouched on failure" is `None`; the NULL arguments
// PORT: of the C calls (a NULL needle, separator, joiner or output pointer) go through the `*_raw` entry points that take `Option`.
// PORT: exclusions, tests of C utilities that Rust and std replace (each is `#[ignore]`d with its replacement):
// PORT:   array_for_each (`slice::iter`), list_test_* (`Vec`/`VecDeque`), streq_test/strneq_test (`==` on `&str`),
// PORT:   strv_for_each_test/strv_append_test/strargv_test (`Vec<String>`, `Iterator`, `format!`), stringbuf_test
// PORT:   (`String` plus `std::io::Read`), newtype_test (tuple
// PORT:   structs with derived `Ord`), attribute_cleanup (`Drop`, `OwnedFd`, `File`), macros_expand (`macro_rules!`).
// PORT: tests that touch the file system work below `CARGO_TARGET_TMPDIR`, never in /tmp.

mod support;

use std::os::unix::fs::OpenOptionsExt;

use hypertk_evdev::*;
use hypertk_libinput::evdev_frame::*;
use hypertk_libinput::libinput_versionsort::libinput_strverscmp;
use hypertk_libinput::util_bits::*;
use hypertk_libinput::util_files::*;
use hypertk_libinput::util_input_event::{InputAbsinfo, absinfo_normalize_value};
use hypertk_libinput::util_matrix::*;
use hypertk_libinput::util_prop_parsers::*;
use hypertk_libinput::util_ratelimit::*;
use hypertk_libinput::util_strings::*;
use hypertk_libinput::util_time::*;
use support::*;

const TARGET_TMPDIR: &str = env!("CARGO_TARGET_TMPDIR");

/// `int rc = ...` of the C helpers: 0 or a negative errno.
fn neg_errno<T>(rc: Result<T, rustix::io::Errno>) -> i32 {
    match rc {
        Ok(_) => 0,
        Err(e) => -e.raw_os_error(),
    }
}

fn create_file(path: &str) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o644)
        .open(path)
        .map(drop)
}

#[test]
fn auto_test() {
    // This one is just a compile test
    let mut tv = usec_to_timeval(usec_from_uint64_t(0));
    tv.0 = 0;
    litest_assert_int_eq!(tv.0, 0);
}

#[test]
fn mkdir_p_test() {
    let testdir = format!("{TARGET_TMPDIR}/litest_mkdir_test");
    litest_assert_neg_errno_success!(neg_errno(mkdir_p("/")));

    let _ = std::fs::remove_dir(&testdir);
    litest_assert_neg_errno_success!(neg_errno(mkdir_p(&testdir)));
    // EEXIST is not an error
    litest_assert_neg_errno_success!(neg_errno(mkdir_p(&testdir)));
    let _ = std::fs::remove_dir(&testdir);

    let ret = neg_errno(mkdir_p("/proc/foo"));
    litest_assert_msg!(
        ret == -libc_enoent() || ret == -libc_eacces(),
        "mkdir_p(\"/proc/foo\") returned {}\n",
        ret
    );
}

fn libc_enoent() -> i32 {
    rustix::io::Errno::NOENT.raw_os_error()
}

fn libc_eacces() -> i32 {
    rustix::io::Errno::ACCESS.raw_os_error()
}

#[test]
fn rmdir_r_test() {
    let testdir = format!("{TARGET_TMPDIR}/litest_rmdir_test");
    let path = format!("{testdir}/foo/bar/baz");
    let _ = mkdir_p(&path);

    let f1 = format!("{testdir}/remain");
    let f2 = format!("{testdir}/foo/remove");
    let f3 = format!("{testdir}/foo/bar/to-remove");
    let f4 = format!("{testdir}/foo/bar/baz/wipeme");

    litest_assert_errno_success!(create_file(&f1));
    litest_assert_errno_success!(create_file(&f2));
    litest_assert_errno_success!(create_file(&f3));
    litest_assert_errno_success!(create_file(&f4));

    litest_assert_errno_success!(std::fs::metadata(&f1));
    litest_assert_errno_success!(std::fs::metadata(&f2));
    litest_assert_errno_success!(std::fs::metadata(&f3));
    litest_assert_errno_success!(std::fs::metadata(&f4));

    let rmpath = format!("{testdir}/foo/");
    let rc = neg_errno(rmdir_r(&rmpath));
    litest_assert_neg_errno_success!(rc);

    litest_assert_errno_success!(std::fs::metadata(&f1));
    litest_assert_errno_success!(std::fs::metadata(&testdir));

    for f in [&f2, &f3, &f4] {
        let rc = match std::fs::metadata(f) {
            Ok(_) => 0,
            Err(e) => -e.raw_os_error().unwrap_or(0),
        };
        litest_assert_int_eq!(rc, -libc_enoent());
    }

    // clean up what the test leaves behind
    let _ = rmdir_r(&testdir);
}

#[test]
fn tmpdir_test() {
    let tmpdir_path;
    {
        let tmpdir = tmpdir_create(Some(TARGET_TMPDIR)).expect("tmpdir_create");

        tmpdir_path = tmpdir.path.clone();

        let f1 = format!("{tmpdir_path}/wipeme");
        litest_assert_errno_success!(create_file(&f1));
    }
    let rc = match std::fs::metadata(&tmpdir_path) {
        Ok(_) => 0,
        Err(e) => -e.raw_os_error().unwrap_or(0),
    };
    litest_assert_int_eq!(rc, -libc_enoent());
}

#[test]
fn find_files_test() {
    // PORT: the directory is created below CARGO_TARGET_TMPDIR instead of with mkdtemp() in /tmp
    let tmp = tmpdir_create(Some(TARGET_TMPDIR)).expect("tmpdir_create");
    let dirname = format!("{}/litest_find_files_test", tmp.path);

    let d1 = format!("{dirname}/d1");
    let d2 = format!("{dirname}/d2");
    let d3 = format!("{dirname}/d3");

    litest_assert_neg_errno_success!(neg_errno(mkdir_p(&d1)));
    litest_assert_neg_errno_success!(neg_errno(mkdir_p(&d2)));
    litest_assert_neg_errno_success!(neg_errno(mkdir_p(&d3)));

    struct F<'a> {
        name: &'a str,
        dir1: Option<&'a str>,
        dir2: Option<&'a str>,
        dir3: Option<&'a str>,
        expected: Option<String>,
    }
    let f = |name, dir1, dir2, dir3| F {
        name,
        dir1,
        dir2,
        dir3,
        expected: None,
    };
    let mut files = [
        f("10-abc.suf", Some(&d1[..]), Some(&d2[..]), Some(&d3[..])),
        f("20-def.suf", Some(&d1[..]), None, Some(&d3[..])),
        f("30-ghi.suf", Some(&d1[..]), Some(&d2[..]), None),
        f("40-jkl.suf", None, Some(&d2[..]), None),
        f("50-mno.suf", None, Some(&d2[..]), Some(&d3[..])),
        f("60-pgr.suf", None, None, Some(&d3[..])),
        f("70-abc.suf", None, None, Some(&d3[..])),
        f("21-xyz.fix", None, None, Some(&d3[..])),
        f("35-uvw.fix", None, Some(&d2[..]), Some(&d3[..])),
        f("70-rst.fix", Some(&d1[..]), None, Some(&d3[..])),
    ];
    for f in files.iter_mut() {
        for dir in [f.dir1, f.dir2, f.dir3].into_iter().flatten() {
            let path = format!("{dir}/{}", f.name);
            let _ = create_file(&path);
            if f.expected.is_none() {
                f.expected = Some(path);
            }
        }
    }

    let dirs: [&str; 3] = [&d1, &d2, &d3];
    let paths = list_files(Some(&dirs), "suf");
    litest_assert_int_eq!(paths.len(), 7usize);
    for i in 0..7 {
        litest_assert_str_eq!(paths[i], files[i].expected.as_ref().unwrap());
    }

    for f in files.iter() {
        for dir in [f.dir1, f.dir2, f.dir3].into_iter().flatten() {
            let _ = std::fs::remove_file(format!("{dir}/{}", f.name));
        }
    }
    let _ = std::fs::remove_dir(&d1);
    let _ = std::fs::remove_dir(&d2);
    let _ = std::fs::remove_dir(&d3);
    let _ = std::fs::remove_dir(&dirname);

    let empty: [&str; 0] = [];
    let empty_path = list_files(Some(&empty), "suf");
    litest_assert_int_eq!(empty_path.len(), 0usize);

    let also_empty_path = list_files(None, "suf");
    litest_assert_int_eq!(also_empty_path.len(), 0usize);
}

#[test]
#[ignore = "excluded: ARRAY_FOR_EACH is replaced by slice::iter()"]
fn array_for_each() {}

#[test]
fn bitfield_helpers() {
    // This value has a bit set on all of the word boundaries we want to
    // test: 0, 1, 7, 8, 31, 32, and 33
    let read_bitfield: [u8; 5] = [0x83, 0x1, 0x0, 0x80, 0x3];
    let mut write_bitfield = [0u8; 5];

    // Now check that the bitfield we wrote to came out to be the same as
    // the bitfield we were writing from
    for i in 0..read_bitfield.len() * 8 {
        match i {
            0 | 1 | 7 | 8 | 31 | 32 | 33 => {
                litest_assert!(bit_is_set(&read_bitfield, i));
                set_bit(&mut write_bitfield, i);
            }
            _ => {
                litest_assert!(!bit_is_set(&read_bitfield, i));
                clear_bit(&mut write_bitfield, i);
            }
        }
    }

    litest_assert_int_eq!(read_bitfield == write_bitfield, true);
}

#[test]
fn bitmask_test() {
    {
        let mask1 = bitmask_from_u32(0x12345678);
        litest_assert!(bitmask_as_u32(mask1) == 0x12345678);

        let mask2 = bitmask_from_u32(0);
        litest_assert_int_eq!(bitmask_as_u32(mask2), 0u32);

        let mask3 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert_int_eq!(bitmask_as_u32(mask3), 0xFFFFFFFFu32);
    }
    {
        let mask1 = bitmask_new();
        litest_assert!(bitmask_is_empty(mask1));

        let mask2 = bitmask_from_u32(0x00000001);
        litest_assert!(!bitmask_is_empty(mask2));

        let mask3 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(!bitmask_is_empty(mask3));
    }
    {
        let mask1 = bitmask_from_u32(0x0000000F);
        let bits1 = bitmask_from_u32(0x00000003);
        litest_assert!(bitmask_any(mask1, bits1));

        let mask2 = bitmask_from_u32(0x0000000F);
        let bits2 = bitmask_from_u32(0x000000F0);
        litest_assert!(!bitmask_any(mask2, bits2));

        let mask3 = bitmask_from_u32(0x00000000);
        let bits3 = bitmask_from_u32(0x00000001);
        litest_assert!(!bitmask_any(mask3, bits3));

        let mask4 = bitmask_from_u32(0xFFFFFFFF);
        let bits4 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(bitmask_any(mask4, bits4));

        let mask5 = bitmask_from_u32(0x10000000);
        let bits5 = bitmask_from_u32(0x10000000);
        litest_assert!(bitmask_any(mask5, bits5));
    }
    {
        let mask1 = bitmask_from_u32(0x0000000F);
        let bits1 = bitmask_from_u32(0x00000003);
        litest_assert!(bitmask_all(mask1, bits1));
        litest_assert!(!bitmask_all(bits1, mask1));

        let mask2 = bitmask_from_u32(0x0000000F);
        let bits2 = bitmask_from_u32(0x0000000F);
        litest_assert!(bitmask_all(mask2, bits2));
        litest_assert!(bitmask_all(bits2, mask2));

        let mask3 = bitmask_from_u32(0x00000000);
        let bits3 = bitmask_from_u32(0x00000000);
        litest_assert!(!bitmask_all(mask3, bits3)); // zero is special

        let mask4 = bitmask_from_u32(0xFFFFFFFF);
        let bits4 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(bitmask_all(mask4, bits4));

        let mask5 = bitmask_from_u32(0x10000000);
        let bits5 = bitmask_from_u32(0x10000000);
        litest_assert!(bitmask_all(mask5, bits5));
    }
    {
        let mut mask1 = bitmask_from_u32(0x0000000F);
        let bits1 = bitmask_from_u32(0x000000F0);
        litest_assert!(!bitmask_merge(&mut mask1, bits1));
        litest_assert_int_eq!(mask1.mask, 0x000000FFu32);

        let mut mask2 = bitmask_from_u32(0x0000000F);
        let bits2 = bitmask_from_u32(0x0000000F);
        litest_assert!(bitmask_merge(&mut mask2, bits2));
        litest_assert_int_eq!(mask2.mask, 0x0000000Fu32);

        let mut mask3 = bitmask_new();
        let bits3 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(!bitmask_merge(&mut mask3, bits3));
        litest_assert_int_eq!(mask3.mask, 0xFFFFFFFFu32);

        let mut mask4 = bitmask_from_u32(0x80000000);
        let bits4 = bitmask_from_u32(0x00000001);
        litest_assert!(!bitmask_merge(&mut mask4, bits4));
        litest_assert_int_eq!(mask4.mask, 0x80000001u32);
    }
    {
        let mut mask1 = bitmask_from_u32(0x000000FF);
        let bits1 = bitmask_from_u32(0x0000000F);
        litest_assert!(bitmask_clear(&mut mask1, bits1));
        litest_assert_int_eq!(mask1.mask, 0x000000F0u32);

        let mut mask2 = bitmask_from_u32(0x0000000F);
        let bits2 = bitmask_from_u32(0x0000000F);
        litest_assert!(bitmask_clear(&mut mask2, bits2));
        litest_assert_int_eq!(mask2.mask, 0x00000000u32);

        let mut mask3 = bitmask_from_u32(0xFFFFFFFF);
        let bits3 = bitmask_from_u32(0x00000000);
        litest_assert!(!bitmask_clear(&mut mask3, bits3)); // zero is special
        litest_assert_int_eq!(mask3.mask, 0xFFFFFFFFu32);

        let mut mask4 = bitmask_from_u32(0xFFFFFFFF);
        let bits4 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(bitmask_clear(&mut mask4, bits4));
        litest_assert_int_eq!(mask4.mask, 0x0u32);
    }
    {
        let mask1 = bitmask_from_u32(0x00000001);
        litest_assert!(bitmask_bit_is_set(mask1, 0));
        litest_assert!(!bitmask_bit_is_set(mask1, 1));

        let mask2 = bitmask_from_u32(0x80000000);
        litest_assert!(bitmask_bit_is_set(mask2, 31));
        litest_assert!(!bitmask_bit_is_set(mask2, 0));

        let mask3 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(bitmask_bit_is_set(mask3, 0));
        litest_assert!(bitmask_bit_is_set(mask3, 31));
        litest_assert!(bitmask_bit_is_set(mask3, 16));

        let mask4 = bitmask_new();
        litest_assert!(!bitmask_bit_is_set(mask4, 0));
        litest_assert!(!bitmask_bit_is_set(mask4, 1));
    }
    {
        let mut mask1 = bitmask_new();
        litest_assert!(!bitmask_set_bit(&mut mask1, 0));
        litest_assert_int_eq!(mask1.mask, 0x00000001u32);

        litest_assert!(bitmask_set_bit(&mut mask1, 0));
        litest_assert_int_eq!(mask1.mask, 0x00000001u32);

        litest_assert!(!bitmask_set_bit(&mut mask1, 31));
        litest_assert_int_eq!(mask1.mask, 0x80000001u32);

        let mut mask2 = bitmask_from_u32(0x0000000F);
        litest_assert!(!bitmask_set_bit(&mut mask2, 4));
        litest_assert_int_eq!(mask2.mask, 0x0000001Fu32);
        litest_assert!(bitmask_set_bit(&mut mask2, 4));
        litest_assert_int_eq!(mask2.mask, 0x0000001Fu32);
    }
    {
        let mut mask1 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert!(bitmask_clear_bit(&mut mask1, 0));
        litest_assert_int_eq!(mask1.mask, 0xFFFFFFFEu32);

        litest_assert!(!bitmask_clear_bit(&mut mask1, 0));
        litest_assert_int_eq!(mask1.mask, 0xFFFFFFFEu32);

        litest_assert!(bitmask_clear_bit(&mut mask1, 31));
        litest_assert_int_eq!(mask1.mask, 0x7FFFFFFEu32);

        let mut mask2 = bitmask_from_u32(0x0000001F);
        litest_assert!(bitmask_clear_bit(&mut mask2, 4));
        litest_assert_int_eq!(mask2.mask, 0x0000000Fu32);
        litest_assert!(!bitmask_clear_bit(&mut mask2, 4));
        litest_assert_int_eq!(mask2.mask, 0x0000000Fu32);
    }
    {
        let mask1 = bitmask_from_bit(0);
        litest_assert_int_eq!(mask1.mask, 0x00000001u32);

        let mask2 = bitmask_from_bit(31);
        litest_assert_int_eq!(mask2.mask, 0x80000000u32);

        let mask3 = bitmask_from_bit(16);
        litest_assert_int_eq!(mask3.mask, 0x00010000u32);
    }
    {
        let mask1 = bitmask_from_u32(0x12345678);
        litest_assert_int_eq!(mask1.mask, 0x12345678u32);

        let mask2 = bitmask_from_u32(0);
        litest_assert_int_eq!(mask2.mask, 0u32);

        let mask3 = bitmask_from_u32(0xFFFFFFFF);
        litest_assert_int_eq!(mask3.mask, 0xFFFFFFFFu32);
    }
    {
        let mask1 = bitmask_from_bits(&[1, 2, 5]);
        litest_assert_int_eq!(mask1.mask, bit(1) | bit(2) | bit(5));

        let mask2 = bitmask_from_bits(&[0]);
        litest_assert_int_eq!(mask2.mask, bit(0));
    }
    {
        let mask1 = bitmask_from_masks(&[0x1, 0x2, 0x8]);
        litest_assert_int_eq!(mask1.mask, 0x0000000Bu32);

        let mask2 = bitmask_from_masks(&[0x0]);
        litest_assert_int_eq!(mask2.mask, 0x00000000u32);
    }
}

#[test]
fn matrix_helpers() {
    let mut m1 = Matrix::default();
    let mut m2 = Matrix::default();
    let mut m3 = Matrix::default();
    let mut f: [f32; 6] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];

    matrix_init_identity(&mut m1);

    for row in 0..3 {
        for col in 0..3 {
            litest_assert_int_eq!(m1.val[row][col], if row == col { 1 } else { 0 });
        }
    }
    litest_assert!(matrix_is_identity(&m1));

    matrix_from_farray6(&mut m2, &f);
    litest_assert_int_eq!(m2.val[0][0], 1);
    litest_assert_int_eq!(m2.val[0][1], 2);
    litest_assert_int_eq!(m2.val[0][2], 3);
    litest_assert_int_eq!(m2.val[1][0], 4);
    litest_assert_int_eq!(m2.val[1][1], 5);
    litest_assert_int_eq!(m2.val[1][2], 6);
    litest_assert_int_eq!(m2.val[2][0], 0);
    litest_assert_int_eq!(m2.val[2][1], 0);
    litest_assert_int_eq!(m2.val[2][2], 1);

    let mut x = 100;
    let mut y = 5;
    matrix_mult_vec(&m1, &mut x, &mut y);
    litest_assert_int_eq!(x, 100);
    litest_assert_int_eq!(y, 5);

    matrix_mult(&mut m3, &m1, &m1);
    litest_assert!(matrix_is_identity(&m3));

    matrix_init_scale(&mut m2, 2.0, 4.0);
    litest_assert_int_eq!(m2.val[0][0], 2);
    litest_assert_int_eq!(m2.val[0][1], 0);
    litest_assert_int_eq!(m2.val[0][2], 0);
    litest_assert_int_eq!(m2.val[1][0], 0);
    litest_assert_int_eq!(m2.val[1][1], 4);
    litest_assert_int_eq!(m2.val[1][2], 0);
    litest_assert_int_eq!(m2.val[2][0], 0);
    litest_assert_int_eq!(m2.val[2][1], 0);
    litest_assert_int_eq!(m2.val[2][2], 1);

    matrix_mult_vec(&m2, &mut x, &mut y);
    litest_assert_int_eq!(x, 200);
    litest_assert_int_eq!(y, 20);

    matrix_init_translate(&mut m2, 10.0, 100.0);
    litest_assert_int_eq!(m2.val[0][0], 1);
    litest_assert_int_eq!(m2.val[0][1], 0);
    litest_assert_int_eq!(m2.val[0][2], 10);
    litest_assert_int_eq!(m2.val[1][0], 0);
    litest_assert_int_eq!(m2.val[1][1], 1);
    litest_assert_int_eq!(m2.val[1][2], 100);
    litest_assert_int_eq!(m2.val[2][0], 0);
    litest_assert_int_eq!(m2.val[2][1], 0);
    litest_assert_int_eq!(m2.val[2][2], 1);

    matrix_mult_vec(&m2, &mut x, &mut y);
    litest_assert_int_eq!(x, 210);
    litest_assert_int_eq!(y, 120);

    matrix_to_farray6(&m2, &mut f);
    litest_assert_int_eq!(f[0], 1);
    litest_assert_int_eq!(f[1], 0);
    litest_assert_int_eq!(f[2], 10);
    litest_assert_int_eq!(f[3], 0);
    litest_assert_int_eq!(f[4], 1);
    litest_assert_int_eq!(f[5], 100);
}

fn msleep(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[test]
fn ratelimit_helpers() {
    let mut rl = Ratelimit::default();

    // 10 attempts every 1000ms
    ratelimit_init(&mut rl, usec_from_millis(1000), 10);

    for _j in 0..3 {
        // a burst of 9 attempts must succeed
        for _i in 0..9 {
            litest_assert_enum_eq!(ratelimit_test(&mut rl), RatelimitState::Pass);
        }

        // the 10th attempt reaches the threshold
        litest_assert_enum_eq!(ratelimit_test(&mut rl), RatelimitState::Threshold);

        // ..then further attempts must fail..
        litest_assert_enum_eq!(ratelimit_test(&mut rl), RatelimitState::Exceeded);

        // ..regardless of how often we try.
        for _i in 0..100 {
            litest_assert_enum_eq!(ratelimit_test(&mut rl), RatelimitState::Exceeded);
        }

        // ..even after waiting 20ms
        msleep(100);
        for _i in 0..100 {
            litest_assert_enum_eq!(ratelimit_test(&mut rl), RatelimitState::Exceeded);
        }

        // but after 1000ms the counter is reset
        msleep(950); // +50ms to account for time drifts
    }
}

struct ParserTest {
    tag: &'static str,
    expected_value: i32,
}

const fn pt(tag: &'static str, expected_value: i32) -> ParserTest {
    ParserTest {
        tag,
        expected_value,
    }
}

#[test]
fn dpi_parser() {
    let tests = [
        pt("450 *1800 3200", 1800),
        pt("*450 1800 3200", 450),
        pt("450 1800 *3200", 3200),
        pt("450 1800 3200", 3200),
        pt("450 1800 failboat", 0),
        pt("450 1800 *failboat", 0),
        pt("0 450 1800 *3200", 0),
        pt("450@37 1800@12 *3200@6", 3200),
        pt("450@125 1800@125   *3200@125  ", 3200),
        pt("450@125 *1800@125  3200@125", 1800),
        pt("*this @string fails", 0),
        pt("12@34 *45@", 0),
        pt("12@a *45@", 0),
        pt("12@a *45@25", 0),
        pt("                                      * 12, 450, 800", 0),
        pt("                                      *12, 450, 800", 12),
        pt("*12, *450, 800", 12),
        pt("*-23412, 450, 800", 0),
        pt("112@125, 450@125, 800@125, 900@-125", 0),
        pt("", 0),
        pt("   ", 0),
        pt("* ", 0),
    ];

    for t in &tests {
        let dpi = parse_mouse_dpi_property(Some(t.tag));
        litest_assert_int_eq!(dpi, t.expected_value);
    }

    let dpi = parse_mouse_dpi_property(None);
    litest_assert_int_eq!(dpi, 0);
}

#[test]
fn wheel_click_parser() {
    let tests = [
        pt("1", 1),
        pt("10", 10),
        pt("-12", -12),
        pt("360", 360),
        pt("0", 0),
        pt("-0", 0),
        pt("a", 0),
        pt("10a", 0),
        pt("10-", 0),
        pt("sadfasfd", 0),
        pt("361", 0),
    ];

    for t in &tests {
        let angle = parse_mouse_wheel_click_angle_property(Some(t.tag));
        litest_assert_int_eq!(angle, t.expected_value);
    }
}

#[test]
fn wheel_click_count_parser() {
    let tests = [
        pt("1", 1),
        pt("10", 10),
        pt("-12", -12),
        pt("360", 360),
        pt("0", 0),
        pt("-0", 0),
        pt("a", 0),
        pt("10a", 0),
        pt("10-", 0),
        pt("sadfasfd", 0),
        pt("361", 0),
    ];

    for t in &tests {
        let angle = parse_mouse_wheel_click_count_property(Some(t.tag));
        litest_assert_int_eq!(angle, t.expected_value);
    }

    let angle = parse_mouse_wheel_click_count_property(None);
    litest_assert_int_eq!(angle, 0);
}

#[test]
fn dimension_prop_parser() {
    // (tag, success, x, y)
    let tests: [(&str, bool, usize, usize); 16] = [
        ("10x10", true, 10, 10),
        ("1x20", true, 1, 20),
        ("1x8000", true, 1, 8000),
        ("238492x428210", true, 238492, 428210),
        ("0x0", false, 0, 0),
        ("-10x10", false, 0, 0),
        ("-1", false, 0, 0),
        ("1x-99", false, 0, 0),
        ("0", false, 0, 0),
        ("100", false, 0, 0),
        ("", false, 0, 0),
        ("abd", false, 0, 0),
        ("xabd", false, 0, 0),
        ("0xaf", false, 0, 0),
        ("0x0x", false, 0, 0),
        ("x10", false, 0, 0),
    ];

    for (tag, expected_success, expected_x, expected_y) in tests {
        // the C code presets x and y to 0xad and checks they stay so on failure; a failure returns None
        let result = parse_dimension_property(Some(tag));
        litest_assert!(result.is_some() == expected_success);
        if let Some((x, y)) = result {
            litest_assert_int_eq!(x, expected_x);
            litest_assert_int_eq!(y, expected_y);
        }
    }

    let success = parse_dimension_property(None);
    litest_assert!(success.is_none());
}

#[test]
fn reliability_prop_parser() {
    let tests: [(&str, bool, SwitchReliability); 6] = [
        ("reliable", true, SwitchReliability::Reliable),
        ("unreliable", true, SwitchReliability::Unreliable),
        ("write_open", true, SwitchReliability::WriteOpen),
        ("", false, SwitchReliability::Reliable),
        ("0", false, SwitchReliability::Reliable),
        ("1", false, SwitchReliability::Reliable),
    ];

    for (tag, expected_success, expected) in tests {
        let r = parse_switch_reliability_property(Some(tag));
        litest_assert!(r.is_some() == expected_success);
        if let Some(r) = r {
            litest_assert_enum_eq!(r, expected);
        }
    }

    let r = parse_switch_reliability_property(None);
    litest_assert!(r.is_some());
    litest_assert_enum_eq!(r.unwrap(), SwitchReliability::Reliable);

    // success = parse_switch_reliability_property("foo", NULL): a NULL output pointer
    let success = parse_switch_reliability_property_raw(Some("foo"), None);
    litest_assert!(!success);
}

#[test]
fn calibration_prop_parser() {
    const DEFAULT_VALUES: [f32; 6] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let untouched = DEFAULT_VALUES;
    let tests: [(&str, bool, [f32; 6]); 8] = [
        ("", false, DEFAULT_VALUES),
        ("banana", false, DEFAULT_VALUES),
        ("1 2 3 a 5 6", false, DEFAULT_VALUES),
        ("2", false, DEFAULT_VALUES),
        ("2 3 4 5 6", false, DEFAULT_VALUES),
        ("1 2 3 4 5 6", true, DEFAULT_VALUES),
        (
            "6.00012 3.244 4.238 5.2421 6.0134 8.860",
            true,
            [6.00012, 3.244, 4.238, 5.2421, 6.0134, 8.860],
        ),
        ("0xff 2 3 4 5 6", false, DEFAULT_VALUES),
    ];

    for (prop, expected_success, values) in tests {
        let mut calibration = untouched;

        // the output of the C function stays untouched on failure; here a failure is None
        let result = parse_calibration_property(Some(prop));
        let success = result.is_some();
        if let Some(r) = result {
            calibration = r;
        }
        litest_assert_int_eq!(success, expected_success);
        let rc = if success {
            values == calibration
        } else {
            untouched == calibration
        };
        litest_assert_int_eq!(rc, true);
    }

    let success = parse_calibration_property(None);
    litest_assert!(success.is_none());
}

#[test]
fn range_prop_parser() {
    // (tag, success, hi, lo)
    let tests: [(&str, bool, i32, i32); 9] = [
        ("10:8", true, 10, 8),
        ("100:-1", true, 100, -1),
        ("-203813:-502023", true, -203813, -502023),
        ("238492:28210", true, 238492, 28210),
        ("none", true, 0, 0),
        ("0:0", false, 0, 0),
        ("", false, 0, 0),
        ("abcd", false, 0, 0),
        ("10:30:10", false, 0, 0),
    ];

    for (tag, expected_success, ehi, elo) in tests {
        let r = parse_range_property(Some(tag));
        litest_assert!(r.is_some() == expected_success);
        if let Some((hi, lo)) = r {
            litest_assert_int_eq!(hi, ehi);
            litest_assert_int_eq!(lo, elo);
        }
    }

    let success = parse_range_property(None);
    litest_assert!(success.is_none());
}

#[test]
fn boolean_prop_parser() {
    let tests: [(&str, bool, bool); 5] = [
        ("0", true, false),
        ("1", true, true),
        ("-1", false, false),
        ("2", false, false),
        ("abcd", false, false),
    ];

    for (tag, expected_success, expected) in tests {
        let r = parse_boolean_property(Some(tag));
        litest_assert!(r.is_some() == expected_success);
        match r {
            Some(b) => litest_assert_int_eq!(b, expected),
            None => litest_assert_int_eq!(false, false),
        }
    }

    let success = parse_boolean_property(None);
    litest_assert!(success.is_none());
}

fn ev(type_: u16, code: u16, value: i32) -> (u16, u16, i32) {
    (type_, code, value)
}

#[test]
fn evcode_prop_parser() {
    // (prop, success, events)
    type Case = (&'static str, bool, Vec<(u16, u16, i32)>);
    let tests: Vec<Case> = vec![
        ("+EV_KEY", true, vec![ev(EV_KEY, 0xffff, 1)]),
        ("-EV_ABS;", true, vec![ev(EV_ABS, 0xffff, 0)]),
        ("+ABS_X;", true, vec![ev(EV_ABS, ABS_X, 1)]),
        ("-SW_TABLET_MODE;", true, vec![ev(EV_SW, SW_TABLET_MODE, 0)]),
        ("+EV_SW", true, vec![ev(EV_SW, 0xffff, 1)]),
        ("-ABS_Y", true, vec![ev(EV_ABS, ABS_Y, 0)]),
        ("+EV_ABS:0x00", true, vec![ev(EV_ABS, ABS_X, 1)]),
        ("-EV_ABS:01", true, vec![ev(EV_ABS, ABS_Y, 0)]),
        (
            "+ABS_TILT_X;-ABS_TILT_Y;",
            true,
            vec![ev(EV_ABS, ABS_TILT_X, 1), ev(EV_ABS, ABS_TILT_Y, 0)],
        ),
        (
            "+BTN_TOOL_DOUBLETAP;+EV_KEY;-KEY_A",
            true,
            vec![
                ev(EV_KEY, BTN_TOOL_DOUBLETAP, 1),
                ev(EV_KEY, 0xffff, 1),
                ev(EV_KEY, KEY_A, 0),
            ],
        ),
        (
            "+REL_Y;-ABS_Z;+BTN_STYLUS",
            true,
            vec![
                ev(EV_REL, REL_Y, 1),
                ev(EV_ABS, ABS_Z, 0),
                ev(EV_KEY, BTN_STYLUS, 1),
            ],
        ),
        (
            "-REL_Y;+EV_KEY:0x123;-BTN_STYLUS",
            true,
            vec![
                ev(EV_REL, REL_Y, 0),
                ev(EV_KEY, 0x123, 1),
                ev(EV_KEY, BTN_STYLUS, 0),
            ],
        ),
        ("", false, vec![]),
        ("+", false, vec![]),
        ("-", false, vec![]),
        ("!", false, vec![]),
        ("+EV_FOO", false, vec![]),
        ("+EV_KEY;-EV_FOO", false, vec![]),
        ("+BTN_STYLUS;-EV_FOO", false, vec![]),
        ("-BTN_UNKNOWN", false, vec![]),
        ("+BTN_UNKNOWN;+EV_KEY", false, vec![]),
        ("-PR_UNKNOWN", false, vec![]),
        ("-BTN_STYLUS;+PR_UNKNOWN;-ABS_X", false, vec![]),
        ("-EV_REL:0xffff", false, vec![]),
        ("-EV_REL:0x123.", false, vec![]),
        ("-EV_REL:ffff", false, vec![]),
        ("-EV_REL:blah", false, vec![]),
        ("+KEY_A:0x11", false, vec![]),
        ("+EV_KEY:0x11 ", false, vec![]),
        ("+EV_KEY:0x11not", false, vec![]),
        ("none", false, vec![]),
    ];

    for (prop, expected_success, expected) in &tests {
        // struct input_event events[32]; size_t nevents = ARRAY_LENGTH(events);
        let result = parse_evcode_property(prop, 32);
        let success = result.is_some();
        litest_assert!(success == *expected_success);
        let Some(events) = result else {
            continue;
        };

        litest_assert_int_eq!(events.len(), expected.len());
        for (e, want) in events.iter().zip(expected.iter()) {
            let type_: u32 = e.type_.into();
            let code: u32 = e.code.into();
            let value: i32 = e.value;
            litest_assert_int_eq!(u32::from(want.0), type_);
            litest_assert_int_eq!(u32::from(want.1), code);
            litest_assert_int_eq!(want.2, value);
        }
    }
}

#[test]
fn input_prop_parser() {
    // (prop, success, values)
    type Case = (&'static str, bool, Vec<InputProp>);
    let p = |prop: u16, enabled: bool| InputProp {
        prop: u32::from(prop),
        enabled,
    };
    let tests: Vec<Case> = vec![
        (
            "+INPUT_PROP_BUTTONPAD",
            true,
            vec![p(INPUT_PROP_BUTTONPAD, true)],
        ),
        (
            "+INPUT_PROP_BUTTONPAD;-INPUT_PROP_POINTER",
            true,
            vec![p(INPUT_PROP_BUTTONPAD, true), p(INPUT_PROP_POINTER, false)],
        ),
        (
            "+INPUT_PROP_BUTTONPAD;-0x00;+0x03",
            true,
            vec![
                p(INPUT_PROP_BUTTONPAD, true),
                p(INPUT_PROP_POINTER, false),
                p(INPUT_PROP_SEMI_MT, true),
            ],
        ),
        ("", false, vec![]),
        ("0xff", false, vec![]),
        ("INPUT_PROP", false, vec![]),
        ("INPUT_PROP_FOO", false, vec![]),
        ("INPUT_PROP_FOO;INPUT_PROP_FOO", false, vec![]),
        ("INPUT_PROP_POINTER;INPUT_PROP_FOO", false, vec![]),
        ("none", false, vec![]),
    ];

    for (prop, expected_success, values) in &tests {
        // struct input_prop props[32]; size_t nprops = ARRAY_LENGTH(props);
        let result = parse_input_prop_property(prop, 32);
        let success = result.is_some();
        litest_assert!(success == *expected_success);
        let Some(props) = result else {
            continue;
        };

        litest_assert_int_eq!(props.len(), values.len());
        for (got, want) in props.iter().zip(values.iter()) {
            litest_assert_int_eq!(want.prop, got.prop);
            litest_assert_int_eq!(want.enabled, got.enabled);
        }
    }
}

#[test]
fn evdev_abs_parser() {
    struct Test {
        which: u32,
        prop: &'static str,
        min: i32,
        max: i32,
        res: i32,
        fuzz: i32,
        flat: i32,
    }
    let t = |which, prop, min, max, res, fuzz, flat| Test {
        which,
        prop,
        min,
        max,
        res,
        fuzz,
        flat,
    };
    let tests = [
        t(ABS_MASK_MIN | ABS_MASK_MAX, "1:2", 1, 2, 0, 0, 0),
        t(ABS_MASK_MIN | ABS_MASK_MAX, "1:2:", 1, 2, 0, 0, 0),
        t(
            ABS_MASK_MIN | ABS_MASK_MAX | ABS_MASK_RES,
            "10:20:30",
            10,
            20,
            30,
            0,
            0,
        ),
        t(ABS_MASK_RES, "::100", 0, 0, 100, 0, 0),
        t(ABS_MASK_MIN, "10:", 10, 0, 0, 0, 0),
        t(ABS_MASK_MAX | ABS_MASK_RES, ":10:1001", 0, 10, 1001, 0, 0),
        t(
            ABS_MASK_MIN | ABS_MASK_MAX | ABS_MASK_RES | ABS_MASK_FUZZ,
            "1:2:3:4",
            1,
            2,
            3,
            4,
            0,
        ),
        t(
            ABS_MASK_MIN | ABS_MASK_MAX | ABS_MASK_RES | ABS_MASK_FUZZ | ABS_MASK_FLAT,
            "1:2:3:4:5",
            1,
            2,
            3,
            4,
            5,
        ),
        t(
            ABS_MASK_MIN | ABS_MASK_RES | ABS_MASK_FUZZ | ABS_MASK_FLAT,
            "1::3:4:50",
            1,
            0,
            3,
            4,
            50,
        ),
        t(ABS_MASK_FUZZ | ABS_MASK_FLAT, ":::5:60", 0, 0, 0, 5, 60),
        t(ABS_MASK_FUZZ, ":::5:", 0, 0, 0, 5, 0),
        t(ABS_MASK_RES, "::12::", 0, 0, 12, 0, 0),
        // Malformed property but parsing this one makes us more future proof
        t(
            ABS_MASK_RES | ABS_MASK_FUZZ | ABS_MASK_FLAT,
            "::12:1:2:3:4:5:6",
            0,
            0,
            12,
            1,
            2,
        ),
        t(0, ":::::", 0, 0, 0, 0, 0),
        t(0, ":", 0, 0, 0, 0, 0),
        t(0, "", 0, 0, 0, 0, 0),
        t(0, ":asb::::", 0, 0, 0, 0, 0),
        t(0, "foo", 0, 0, 0, 0, 0),
    ];

    for t in &tests {
        let mut abs = InputAbsinfo::default();

        let mask = parse_evdev_abs_prop(Some(t.prop), &mut abs);
        litest_assert_int_eq!(mask, t.which);

        if t.which & ABS_MASK_MIN != 0 {
            litest_assert_int_eq!(abs.minimum, t.min);
        }
        if t.which & ABS_MASK_MAX != 0 {
            litest_assert_int_eq!(abs.maximum, t.max);
        }
        if t.which & ABS_MASK_RES != 0 {
            litest_assert_int_eq!(abs.resolution, t.res);
        }
        if t.which & ABS_MASK_FUZZ != 0 {
            litest_assert_int_eq!(abs.fuzz, t.fuzz);
        }
        if t.which & ABS_MASK_FLAT != 0 {
            litest_assert_int_eq!(abs.flat, t.flat);
        }
    }
}

#[test]
fn time_conversion() {
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_uint64_t(0)), 0u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_uint64_t(12345)), 12345u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_uint64_t(999999)), 999999u64);

    litest_assert_int_eq!(usec_as_uint64_t(usec_from_millis(0)), 0u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_millis(1)), 1000u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_millis(10)), 10000u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_millis(1000)), 1000000u64);

    litest_assert_int_eq!(usec_as_uint64_t(usec_from_seconds(0)), 0u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_seconds(1)), 1000000u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_seconds(10)), 10000000u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_seconds(60)), 60000000u64);

    litest_assert_int_eq!(usec_as_uint64_t(usec_from_hours(0)), 0u64);
    litest_assert_int_eq!(usec_as_uint64_t(usec_from_hours(1)), 3600000000u64);

    {
        // struct timeval tv = { .tv_sec = 0, .tv_usec = 0 };
        let (mut tv_sec, mut tv_usec) = (0, 0);
        litest_assert_int_eq!(usec_as_uint64_t(usec_from_timeval(tv_sec, tv_usec)), 0u64);

        tv_sec = 1;
        tv_usec = 0;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timeval(tv_sec, tv_usec)),
            1000000u64
        );

        tv_sec = 1;
        tv_usec = 234567;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timeval(tv_sec, tv_usec)),
            1234567u64
        );

        tv_sec = 0;
        tv_usec = 999999;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timeval(tv_sec, tv_usec)),
            999999u64
        );
    }

    {
        // struct timespec ts = { .tv_sec = 0, .tv_nsec = 0 };
        let (mut tv_sec, mut tv_nsec) = (0, 0);
        litest_assert_int_eq!(usec_as_uint64_t(usec_from_timespec(tv_sec, tv_nsec)), 0u64);

        tv_sec = 1;
        tv_nsec = 0;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timespec(tv_sec, tv_nsec)),
            1000000u64
        );

        tv_sec = 1;
        tv_nsec = 234567000;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timespec(tv_sec, tv_nsec)),
            1234567u64
        );

        tv_sec = 0;
        tv_nsec = 999999000;
        litest_assert_int_eq!(
            usec_as_uint64_t(usec_from_timespec(tv_sec, tv_nsec)),
            999999u64
        );
    }

    litest_assert_int_eq!(usec_to_millis(usec_from_uint64_t(0)), 0u32);
    litest_assert_int_eq!(usec_to_millis(usec_from_uint64_t(1000)), 1u32);
    litest_assert_int_eq!(usec_to_millis(usec_from_uint64_t(10000)), 10u32);
    litest_assert_int_eq!(usec_to_millis(usec_from_uint64_t(123456)), 123u32);
    litest_assert_int_eq!(usec_to_millis(usec_from_uint64_t(999)), 0u32);

    litest_assert_int_eq!(usec_to_seconds(usec_from_uint64_t(0)), 0u32);
    litest_assert_int_eq!(usec_to_seconds(usec_from_uint64_t(1000000)), 1u32);
    litest_assert_int_eq!(usec_to_seconds(usec_from_uint64_t(5000000)), 5u32);
    litest_assert_int_eq!(usec_to_seconds(usec_from_uint64_t(60000000)), 60u32);
    litest_assert_int_eq!(usec_to_seconds(usec_from_uint64_t(999999)), 0u32);

    litest_assert_int_eq!(usec_to_minutes(usec_from_uint64_t(0)), 0u32);
    litest_assert_int_eq!(usec_to_minutes(usec_from_uint64_t(60000000)), 1u32);
    litest_assert_int_eq!(usec_to_minutes(usec_from_uint64_t(120000000)), 2u32);
    litest_assert_int_eq!(usec_to_minutes(usec_from_uint64_t(3600000000)), 60u32);
    litest_assert_int_eq!(usec_to_minutes(usec_from_uint64_t(59999999)), 0u32);

    litest_assert_int_eq!(usec_to_hours(usec_from_uint64_t(0)), 0u32);
    litest_assert_int_eq!(usec_to_hours(usec_from_uint64_t(3600000000)), 1u32);
    litest_assert_int_eq!(usec_to_hours(usec_from_uint64_t(7200000000)), 2u32);
    litest_assert_int_eq!(usec_to_hours(usec_from_uint64_t(86400000000)), 24u32);
    litest_assert_int_eq!(usec_to_hours(usec_from_uint64_t(3599999999)), 0u32);

    {
        let mut tv = usec_to_timeval(usec_from_uint64_t(0));
        litest_assert_int_eq!(tv.0, 0);
        litest_assert_int_eq!(tv.1, 0);

        tv = usec_to_timeval(usec_from_uint64_t(1000000));
        litest_assert_int_eq!(tv.0, 1);
        litest_assert_int_eq!(tv.1, 0);

        tv = usec_to_timeval(usec_from_uint64_t(1234567));
        litest_assert_int_eq!(tv.0, 1);
        litest_assert_int_eq!(tv.1, 234567);

        tv = usec_to_timeval(usec_from_uint64_t(999999));
        litest_assert_int_eq!(tv.0, 0);
        litest_assert_int_eq!(tv.1, 999999);
    }

    {
        let mut ts = usec_to_timespec(usec_from_uint64_t(0));
        litest_assert_int_eq!(ts.0, 0);
        litest_assert_int_eq!(ts.1, 0);

        ts = usec_to_timespec(usec_from_uint64_t(1000000));
        litest_assert_int_eq!(ts.0, 1);
        litest_assert_int_eq!(ts.1, 0);

        ts = usec_to_timespec(usec_from_uint64_t(1234567));
        litest_assert_int_eq!(ts.0, 1);
        litest_assert_int_eq!(ts.1, 234567000);

        ts = usec_to_timespec(usec_from_uint64_t(999999));
        litest_assert_int_eq!(ts.0, 0);
        litest_assert_int_eq!(ts.1, 999999000);
    }
}

#[test]
fn human_time() {
    struct HtTest {
        interval: Usec,
        value: u32,
        unit: &'static str,
    }
    let h = |interval, value, unit| HtTest {
        interval,
        value,
        unit,
    };
    let tests = [
        h(usec_from_uint64_t(0), 0, "us"),
        h(usec_from_uint64_t(123), 123, "us"),
        h(usec_from_millis(5), 5, "ms"),
        h(usec_from_millis(100), 100, "ms"),
        h(usec_from_seconds(5), 5, "s"),
        h(usec_from_seconds(100), 100, "s"),
        h(usec_from_seconds(120), 2, "min"),
        h(usec_mul(usec_from_seconds(60), 5.0), 5, "min"),
        h(usec_mul(usec_from_seconds(60), 120.0), 2, "h"),
        h(usec_mul(usec_from_seconds(60), (5 * 60) as f64), 5, "h"),
        h(usec_mul(usec_from_seconds(60), (48 * 60) as f64), 2, "d"),
        h(
            usec_mul(usec_from_seconds(60), (1000 * 24 * 60) as f64),
            1000,
            "d",
        ),
    ];
    for t in &tests {
        let ht = to_human_time(t.interval);
        litest_assert_int_eq!(ht.value, t.value);
        litest_assert_str_eq!(ht.unit, t.unit);
    }
}

#[test]
fn safe_atoi_test() {
    let tests: [(&str, bool, i32); 15] = [
        ("10", true, 10),
        ("20", true, 20),
        ("-1", true, -1),
        ("2147483647", true, 2147483647),
        ("-2147483648", true, -2147483648),
        ("4294967295", false, 0),
        ("0x0", false, 0),
        ("-10x10", false, 0),
        ("1x-99", false, 0),
        ("", false, 0),
        ("abd", false, 0),
        ("xabd", false, 0),
        ("0xaf", false, 0),
        ("0x0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atoi(s);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atoi_base_16_test() {
    let tests: [(&str, bool, i32); 13] = [
        ("10", true, 0x10),
        ("20", true, 0x20),
        ("-1", true, -1),
        ("0x10", true, 0x10),
        ("0xff", true, 0xff),
        ("abc", true, 0xabc),
        ("-10", true, -0x10),
        ("0x0", true, 0),
        ("0", true, 0),
        ("0x-99", false, 0),
        ("0xak", false, 0),
        ("0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atoi_base(s, 16);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atoi_base_8_test() {
    let tests: [(&str, bool, i32); 16] = [
        ("7", true, 0o7),
        ("10", true, 0o10),
        ("20", true, 0o20),
        ("-1", true, -1),
        ("010", true, 0o10),
        ("0ff", false, 0),
        ("abc", false, 0),
        ("0xabc", false, 0),
        ("-10", true, -0o10),
        ("0", true, 0),
        ("00", true, 0),
        ("0x0", false, 0),
        ("0x-99", false, 0),
        ("0xak", false, 0),
        ("0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atoi_base(s, 8);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atou_test() {
    let tests: [(&str, bool, u32); 14] = [
        ("10", true, 10),
        ("20", true, 20),
        ("-1", false, 0),
        ("2147483647", true, 2147483647),
        ("-2147483648", false, 0),
        ("0x0", false, 0),
        ("-10x10", false, 0),
        ("1x-99", false, 0),
        ("", false, 0),
        ("abd", false, 0),
        ("xabd", false, 0),
        ("0xaf", false, 0),
        ("0x0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atou(s);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atou_base_16_test() {
    let tests: [(&str, bool, u32); 13] = [
        ("10", true, 0x10),
        ("20", true, 0x20),
        ("-1", false, 0),
        ("0x10", true, 0x10),
        ("0xff", true, 0xff),
        ("abc", true, 0xabc),
        ("-10", false, 0),
        ("0x0", true, 0),
        ("0", true, 0),
        ("0x-99", false, 0),
        ("0xak", false, 0),
        ("0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atou_base(s, 16);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atou_base_8_test() {
    let tests: [(&str, bool, u32); 16] = [
        ("7", true, 0o7),
        ("10", true, 0o10),
        ("20", true, 0o20),
        ("-1", false, 0),
        ("010", true, 0o10),
        ("0ff", false, 0),
        ("abc", false, 0),
        ("0xabc", false, 0),
        ("-10", false, 0),
        ("0", true, 0),
        ("00", true, 0),
        ("0x0", false, 0),
        ("0x-99", false, 0),
        ("0xak", false, 0),
        ("0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atou_base(s, 8);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atou64_test() {
    let tests: [(&str, bool, u64); 15] = [
        ("10", true, 10),
        ("20", true, 20),
        ("-1", false, 0),
        ("9999999999", true, 9999999999),
        ("2147483647", true, 2147483647),
        ("-2147483648", false, 0),
        ("0x0", false, 0),
        ("-10x10", false, 0),
        ("1x-99", false, 0),
        ("", false, 0),
        ("abd", false, 0),
        ("xabd", false, 0),
        ("0xaf", false, 0),
        ("0x0x", false, 0),
        ("x10", false, 0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atou64(s);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_int_eq!(v, val);
        }
    }
}

#[test]
fn safe_atod_test() {
    let tests: [(&str, bool, f64); 23] = [
        ("10", true, 10.0),
        ("20", true, 20.0),
        ("-1", true, -1.0),
        ("2147483647", true, 2147483647.0),
        ("-2147483648", true, -2147483648.0),
        ("4294967295", true, 4294967295.0),
        ("0x0", false, 0.0),
        ("0x10", false, 0.0),
        ("0xaf", false, 0.0),
        ("x80", false, 0.0),
        ("0.0", true, 0.0),
        ("0.1", true, 0.1),
        ("1.2", true, 1.2),
        ("-324.9", true, -324.9),
        ("9324.9", true, 9324.9),
        ("NAN", false, 0.0),
        ("INFINITY", false, 0.0),
        ("-10x10", false, 0.0),
        ("1x-99", false, 0.0),
        ("", false, 0.0),
        ("abd", false, 0.0),
        ("xabd", false, 0.0),
        ("0x0x", false, 0.0),
    ];

    for (s, expected_success, val) in tests {
        let v = safe_atod(s);
        litest_assert!(v.is_some() == expected_success);
        if let Some(v) = v {
            litest_assert_double_eq!(v, val);
        }
    }
}

#[test]
fn strsplit_test() {
    // (string, delim, results)
    let tests: &[(&str, &str, &[&str])] = &[
        ("one two three", " ", &["one", "two", "three"]),
        ("one two\tthree", " \t", &["one", "two", "three"]),
        ("one", " ", &["one"]),
        ("one two ", " ", &["one", "two"]),
        ("one  two", " ", &["one", "two"]),
        (" one two", " ", &["one", "two"]),
        ("one", "\t \r", &["one"]),
        ("one two three", " t", &["one", "wo", "hree"]),
        (" one two three", "te", &[" on", " ", "wo ", "hr"]),
        ("one", "ne", &["o"]),
        ("onene", "ne", &["o"]),
        ("+1-2++3--4++-+5-+-", "+-", &["1", "2", "3", "4", "5"]),
        // special cases
        ("", " ", &[]),
        (" ", " ", &[]),
        ("     ", " ", &[]),
        ("oneoneone", "one", &[]),
    ];

    for (string, delim, results) in tests {
        let strv = strv_from_string(string, delim);
        let nelem = strv.as_ref().map_or(0, Vec::len);

        for idx in 0..results.len() {
            litest_assert_str_eq!(results[idx], strv.as_ref().unwrap()[idx]);
        }

        litest_assert_int_eq!(nelem, results.len());

        // When there are no elements validate return value is Null,
        // otherwise validate result array is Null terminated.
        if results.is_empty() {
            litest_assert_ptr_eq!(strv, None);
        } else {
            litest_assert_int_eq!(strv.as_ref().unwrap().len(), results.len());
        }
    }
}

#[test]
#[ignore = "excluded: strv_for_each/strv_for_each_n are replaced by Iterator::enumerate with try_for_each/find_map"]
fn strv_for_each_test() {}

#[test]
#[ignore = "excluded: strv_len/strv_append_take/strv_append_strdup/strv_append_printf are replaced by Vec<String>::len/push and format!"]
fn strv_append_test() {}

#[test]
fn strv_find_test() {
    let strv: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();

    // the index out-parameter is the returned Option: 0xffff in the C test stands for "not written"
    let rc = strv_find(&strv, "a");
    litest_assert!(rc.is_some());
    litest_assert_int_eq!(rc.unwrap(), 0usize);

    let rc = strv_find(&strv, "b");
    litest_assert!(rc.is_some());
    litest_assert_int_eq!(rc.unwrap(), 1usize);

    // rc = strv_find(strv, "a", NULL): the index is just ignored
    let rc = strv_find(&strv, "a").is_some();
    litest_assert!(rc);

    let rc = strv_find(&strv, "d");
    litest_assert!(rc.is_none());

    let rc = strv_find(&strv, "d").is_some();
    litest_assert!(!rc);

    // a NULL strv is the empty list
    let none: Vec<String> = Vec::new();
    let rc = strv_find(&none, "a");
    litest_assert!(rc.is_none());

    // the index out-parameter is the returned Option: None is "left untouched" (0xffff in the C test)
    let rc = strv_find_raw(None, Some("a"));
    litest_assert!(rc.is_none());

    let rc = strv_find_raw(None, None);
    litest_assert!(rc.is_none());

    let rc = strv_find_raw(Some(&strv), None);
    litest_assert!(rc.is_none());
}

#[test]
fn strv_find_substring_test() {
    let strv: Vec<String> = ["a", "bc", "cccc"].iter().map(|s| s.to_string()).collect();

    let rc = strv_find_substring(&strv, "a");
    litest_assert!(rc.is_some());
    litest_assert_int_eq!(rc.unwrap(), 0usize);

    let rc = strv_find_substring(&strv, "b");
    litest_assert!(rc.is_some());
    litest_assert_int_eq!(rc.unwrap(), 1usize);

    let rc = strv_find_substring(&strv, "c");
    litest_assert!(rc.is_some());
    litest_assert_int_eq!(rc.unwrap(), 1usize);

    let rc = strv_find_substring(&strv, "a").is_some();
    litest_assert!(rc);

    let rc = strv_find_substring(&strv, "d");
    litest_assert!(rc.is_none());

    let rc = strv_find_substring(&strv, "d").is_some();
    litest_assert!(!rc);

    let none: Vec<String> = Vec::new();
    let rc = strv_find_substring(&none, "a");
    litest_assert!(rc.is_none());

    let rc = strv_find_substring_raw(None, Some("a"));
    litest_assert!(rc.is_none());

    let rc = strv_find_substring_raw(None, None);
    litest_assert!(rc.is_none());

    let rc = strv_find_substring_raw(Some(&strv), None);
    litest_assert!(rc.is_none());
}

#[test]
fn double_array_from_string_test() {
    // (string, delim, array)
    let tests: &[(&str, &str, &[f64])] = &[
        ("1 2 3", " ", &[1.0, 2.0, 3.0]),
        ("1", " ", &[1.0]),
        ("1,2.5,", ",", &[1.0, 2.5]),
        ("1.0  2", " ", &[1.0, 2.0]),
        (" 1 2", " ", &[1.0, 2.0]),
        (" ; 1;2  3.5  ;;4.1", "; ", &[1.0, 2.0, 3.5, 4.1]),
        // special cases
        ("1 two", " ", &[]),
        ("one two", " ", &[]),
        ("one 2", " ", &[]),
        ("", " ", &[]),
        (" ", " ", &[]),
        ("    ", " ", &[]),
        ("", " ", &[]),
        ("oneoneone", "one", &[]),
    ];

    for (string, delim, expected) in tests {
        let array = double_array_from_string(string, delim);
        let len = array.as_ref().map_or(0, Vec::len);
        litest_assert_int_eq!(len, expected.len());

        for idx in 0..len {
            litest_assert_ptr_notnull!(array);
            litest_assert_double_eq!(array.as_ref().unwrap()[idx], expected[idx]);
        }
    }
}

#[test]
#[ignore = "excluded: strv_from_argv is replaced by Vec<String> collected from std::env::args()"]
fn strargv_test() {}

#[test]
fn kvsplit_double_test() {
    // (string, psep, kvsep, nresults (-1 for failure), results)
    type Case = (
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
        isize,
        Vec<(f64, f64)>,
    );
    let tests: Vec<Case> = vec![
        (
            "1:2;3:4;5:6",
            Some(";"),
            Some(":"),
            3,
            vec![(1.0, 2.0), (3.0, 4.0), (5.0, 6.0)],
        ),
        (
            "1.0x2.3 -3.2x4.5 8.090909x-6.00",
            Some(" "),
            Some("x"),
            3,
            vec![(1.0, 2.3), (-3.2, 4.5), (8.090909, -6.0)],
        ),
        ("1:2", Some("x"), Some(":"), 1, vec![(1.0, 2.0)]),
        ("1:2", Some(":"), Some("x"), -1, vec![]),
        ("1:2", None, Some("x"), -1, vec![]),
        ("1:2", Some(""), Some("x"), -1, vec![]),
        ("1:2", Some("x"), None, -1, vec![]),
        ("1:2", Some("x"), Some(""), -1, vec![]),
        ("a:b", Some("x"), Some(":"), -1, vec![]),
        ("", Some(" "), Some("x"), -1, vec![]),
        ("1.2.3.4.5", Some("."), Some(""), -1, vec![]),
    ];

    for (string, psep, kvsep, nresults, results) in &tests {
        let result = kv_double_from_string_raw(string, *psep, *kvsep);
        let npairs: isize = result.as_ref().map_or(-1, |r| r.len() as isize);
        litest_assert_int_eq!(npairs, *nresults);

        for (r, want) in result.iter().flatten().zip(results.iter()) {
            litest_assert_double_eq!(want.0, r.key);
            litest_assert_double_eq!(want.1, r.value);
        }
    }
}

#[test]
fn strjoin_test() {
    // (strv, joiner, result)
    let tests: &[(&[&str], Option<&str>, Option<&str>)] = &[
        (&["one", "two", "three"], Some(" "), Some("one two three")),
        (&["one"], Some("x"), Some("one")),
        (&["one", "two"], Some("x"), Some("onextwo")),
        (&["one", "two"], Some(","), Some("one,two")),
        (&["one", "two"], Some(", "), Some("one, two")),
        (&["one", "two"], Some("one"), Some("oneonetwo")),
        (&["one", "two"], None, None),
        (&["", "", ""], Some(" "), Some("  ")),
        (&["a", "b", "c"], Some(""), Some("abc")),
        (&["", "b", "c"], Some("x"), Some("xbxc")),
        (&["", "", ""], Some(""), Some("")),
    ];

    for (strv, joiner, result) in tests {
        let v: Vec<String> = strv.iter().map(|s| s.to_string()).collect();
        let str_ = strv_join_raw(Some(&v), *joiner);
        match result {
            None => litest_assert!(str_.is_none()),
            Some(r) => litest_assert_str_eq!(str_.unwrap(), *r),
        }
    }

    litest_assert!(strv_join(&[], "x").is_none());
    litest_assert!(strv_join_raw(None, Some("x")).is_none());
}

#[test]
fn strstrip_test() {
    // (string, expected, what)
    let tests: &[(&str, &str, &str)] = &[
        ("foo", "foo", "1234"),
        ("\"bar\"", "bar", "\""),
        ("'bar'", "bar", "'"),
        ("\"bar\"", "\"bar\"", "'"),
        ("'bar'", "'bar'", "\""),
        ("\"bar\"", "bar", "\""),
        ("\"\"", "", "\""),
        ("\"foo\"bar\"", "foo\"bar", "\""),
        ("\"'foo\"bar\"", "foo\"bar", "\"'"),
        ("abcfooabcbarbca", "fooabcbar", "abc"),
        ("xxxxfoo", "foo", "x"),
        ("fooyyyy", "foo", "y"),
        ("xxxxfooyyyy", "foo", "xy"),
        ("x xfooy y", " xfooy ", "xy"),
        (" foo\n", "foo", " \n"),
        ("", "", "abc"),
        ("", "", ""),
    ];

    for (string, expected, what) in tests {
        let str_ = strstrip(string, what);
        litest_assert_str_eq!(str_, *expected);
    }
}

#[test]
fn strendswith_test() {
    let tests: &[(&str, &str, bool)] = &[
        ("foobar", "bar", true),
        ("foobar", "foo", false),
        ("foobar", "foobar", true),
        ("foo", "foobar", false),
        ("foobar", "", false),
        ("", "", false),
        ("", "foo", false),
    ];

    for (string, suffix, expected) in tests {
        litest_assert_int_eq!(strendswith(string, suffix), *expected);
    }
}

#[test]
fn strstartswith_test() {
    let tests: &[(&str, &str, bool)] = &[
        ("foobar", "foo", true),
        ("foobar", "bar", false),
        ("foobar", "foobar", true),
        ("foo", "foobar", false),
        ("foo", "", false),
        ("", "", false),
        ("foo", "", false),
    ];

    for (string, suffix, expected) in tests {
        litest_assert_int_eq!(strstartswith(string, suffix), *expected);
    }
}

#[test]
fn strsanitize_test() {
    let tests: &[(&str, &str)] = &[
        ("foobar", "foobar"),
        ("", ""),
        ("%", "%%"),
        ("%%%%", "%%%%%%%%"),
        ("x %s", "x %%s"),
        ("x %", "x %%"),
        ("%sx", "%%sx"),
        ("%s%s", "%%s%%s"),
        ("\t", "?"),
        ("\n", "?"),
        ("\r", "?"),
        ("\x1b[31m", "?[31m"),
        ("foo\tbar", "foo?bar"),
        ("foo\nbar", "foo?bar"),
        ("\x01\x1f\x7f", "???"),
        ("clean", "clean"),
        ("a\x1b[0mb", "a?[0mb"),
        ("%\n", "%%?"),
    ];

    for (string, expected) in tests {
        let sanitized = str_sanitize(string);
        litest_assert_str_eq!(sanitized, *expected);
    }
}

#[test]
#[ignore = "excluded: struct list (util-list.h) is replaced by Vec"]
fn list_test_insert() {}

#[test]
#[ignore = "excluded: struct list (util-list.h) is replaced by Vec"]
fn list_test_append() {}

#[test]
#[ignore = "excluded: struct list (util-list.h) is replaced by Vec"]
fn list_test_chain() {}

#[test]
#[ignore = "excluded: struct list (util-list.h) is replaced by Vec"]
fn list_test_foreach() {}

#[test]
#[ignore = "excluded: struct list (util-list.h) is replaced by Vec"]
fn list_test_first_last() {}

#[test]
fn strverscmp_test() {
    litest_assert_int_eq!(libinput_strverscmp("", ""), 0);
    litest_assert_int_gt!(libinput_strverscmp("0.0.1", ""), 0);
    litest_assert_int_lt!(libinput_strverscmp("", "0.0.1"), 0);
    litest_assert_int_eq!(libinput_strverscmp("0.0.1", "0.0.1"), 0);
    litest_assert_int_eq!(libinput_strverscmp("0.0.1", "0.0.2"), -1);
    litest_assert_int_eq!(libinput_strverscmp("0.0.2", "0.0.1"), 1);
    litest_assert_int_eq!(libinput_strverscmp("0.0.1", "0.1.0"), -1);
    litest_assert_int_eq!(libinput_strverscmp("0.1.0", "0.0.1"), 1);
}

#[test]
#[ignore = "excluded: streq() is replaced by == on Option<&str>"]
fn streq_test() {}

#[test]
#[ignore = "excluded: strneq() is replaced by comparing str::get(..n) of both strings"]
fn strneq_test() {}

#[test]
fn basename_test() {
    let tests: &[(&str, Option<&str>)] = &[
        ("a", Some("a")),
        ("foo.c", Some("foo.c")),
        ("foo", Some("foo")),
        ("/path/to/foo.h", Some("foo.h")),
        ("../bar.foo", Some("bar.foo")),
        ("./bar.foo.baz", Some("bar.foo.baz")),
        ("./", None),
        ("/", None),
        ("/bar/", None),
        ("/bar", Some("bar")),
        ("", None),
    ];

    for (path, expected) in tests {
        let result = safe_basename(path);
        match expected {
            None => litest_assert!(result.is_none()),
            Some(e) => litest_assert_str_eq!(result.unwrap(), *e),
        }
    }
}

#[test]
fn trunkname_test() {
    let tests: &[(&str, &str)] = &[
        ("foo.c", "foo"),
        ("/path/to/foo.h", "foo"),
        ("/path/to/foo", "foo"),
        ("../bar.foo", "bar"),
        ("./bar.foo.baz", "bar.foo"),
        ("./", ""),
        ("/", ""),
        ("/bar/", ""),
        ("/bar", "bar"),
        ("", ""),
    ];

    for (path, expected) in tests {
        let result = trunkname(path);
        litest_assert_str_eq!(result, *expected);
    }
}

#[test]
fn absinfo_normalize_value_test() {
    let mut abs = InputAbsinfo {
        minimum: 0,
        maximum: 100,
        ..Default::default()
    };

    litest_assert_double_eq!(absinfo_normalize_value(&abs, -100), 0.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, -1), 0.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 0), 0.0);
    litest_assert_double_gt!(absinfo_normalize_value(&abs, 1), 0.0);
    litest_assert_double_lt!(absinfo_normalize_value(&abs, 99), 1.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 100), 1.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 101), 1.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 200), 1.0);

    abs.minimum = -50;
    abs.maximum = 50;

    litest_assert_double_eq!(absinfo_normalize_value(&abs, -51), 0.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, -50), 0.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 0), 0.5);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 50), 1.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 51), 1.0);

    abs.minimum = -50;
    abs.maximum = 0;

    litest_assert_double_eq!(absinfo_normalize_value(&abs, -51), 0.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, -50), 0.0);
    litest_assert_double_gt!(absinfo_normalize_value(&abs, -49), 0.0);
    litest_assert_double_lt!(absinfo_normalize_value(&abs, -1), 1.0);
    litest_assert_double_eq!(absinfo_normalize_value(&abs, 0), 1.0);
}

#[test]
fn range_test() {
    let incl = range_init_inclusive(1, 100);
    litest_assert_int_eq!(incl.lower, 1);
    litest_assert_int_eq!(incl.upper, 101);

    let excl = range_init_exclusive(1, 100);
    litest_assert_int_eq!(excl.lower, 1);
    litest_assert_int_eq!(excl.upper, 100);

    let zero = range_init_exclusive(0, 0);
    litest_assert_int_eq!(zero.lower, 0);
    litest_assert_int_eq!(zero.upper, 0);

    let empty = range_init_empty();
    litest_assert_int_eq!(empty.lower, 0);
    litest_assert_int_eq!(empty.upper, -1);

    litest_assert!(range_is_valid(&incl));
    litest_assert!(range_is_valid(&excl));
    litest_assert!(!range_is_valid(&zero));
    litest_assert!(!range_is_valid(&empty));

    // PORT: `range_for_each(&incl, r)` leaves `r` at the exclusive upper bound; `Range::iter` is a std range
    let mut r = 0;
    for (expected, v) in (1..).zip(incl.iter()) {
        r = v;
        litest_assert_int_eq!(r, expected);
    }
    r += 1;
    litest_assert_int_eq!(r, 101);
}

#[test]
#[ignore = "excluded: struct stringbuf (util-stringbuf.h) is replaced by String and std::io::Read::read_to_end"]
fn stringbuf_test() {}

#[test]
fn multivalue_test() {
    {
        let v = ParamValue::new_string("test");
        litest_assert_int_eq!(v.type_char() as i32, 's' as i32);
        litest_assert_str_eq!(v.extract::<&str>(), "test");

        let s: &str = v.extract_typed('s');
        litest_assert_str_eq!(s, "test");
        litest_assert_ptr_eq!(s.as_ptr(), v.extract::<&str>().as_ptr());
        let s: &str = v.extract();
        litest_assert_str_eq!(s, "test");
        litest_assert_ptr_eq!(s.as_ptr(), v.extract::<&str>().as_ptr());

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_str_eq!(copy.extract::<&str>(), v.extract::<&str>());
        let p1 = copy.extract::<&str>().as_ptr();
        let p2 = v.extract::<&str>().as_ptr();
        litest_assert_ptr_ne!(p1, p2);

        let str = v.as_str();
        litest_assert_str_eq!(str, "test");
    }

    {
        let v = ParamValue::new_char('x');
        litest_assert_int_eq!(v.type_char() as i32, 'c' as i32);
        litest_assert_int_eq!(v.extract::<char>() as i32, 'x' as i32);

        let c: char = v.extract_typed('c');
        litest_assert_int_eq!(c as i32, 'x' as i32);
        let c: char = v.extract();
        litest_assert_int_eq!(c as i32, 'x' as i32);

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_int_eq!(copy.extract::<char>() as i32, v.extract::<char>() as i32);

        let str = v.as_str();
        litest_assert_str_eq!(str, "x");
    }

    {
        let v = ParamValue::new_u32(0x1234);
        litest_assert_int_eq!(v.type_char() as i32, 'u' as i32);
        litest_assert_int_eq!(v.extract::<u32>(), 0x1234u32);

        let c: u32 = v.extract_typed('u');
        litest_assert_int_eq!(c, 0x1234u32);
        let c: u32 = v.extract();
        litest_assert_int_eq!(c, 0x1234u32);

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_int_eq!(copy.extract::<u32>(), v.extract::<u32>());

        let str = v.as_str();
        litest_assert_str_eq!(str, "4660");
    }

    {
        let v = ParamValue::new_i32(-123);
        litest_assert_int_eq!(v.type_char() as i32, 'i' as i32);
        litest_assert_int_eq!(v.extract::<i32>(), -123);

        let c: i32 = v.extract_typed('i');
        litest_assert_int_eq!(c, -123);
        let c: i32 = v.extract();
        litest_assert_int_eq!(c, -123);

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_int_eq!(copy.extract::<i32>(), v.extract::<i32>());

        let str = v.as_str();
        litest_assert_str_eq!(str, "-123");
    }

    {
        let v = ParamValue::new_bool(true);
        litest_assert_int_eq!(v.type_char() as i32, 'b' as i32);
        litest_assert_int_eq!(v.extract::<bool>() as i32, 1);

        let c: bool = v.extract_typed('b');
        litest_assert_int_eq!(c as i32, 1);
        let c: bool = v.extract();
        litest_assert_int_eq!(c as i32, 1);

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_int_eq!(copy.extract::<bool>() as i32, v.extract::<bool>() as i32);

        let str = v.as_str();
        litest_assert_str_eq!(str, "true");
    }

    {
        let v = ParamValue::new_double(0.1234);
        litest_assert_int_eq!(v.type_char() as i32, 'd' as i32);
        litest_assert_double_eq!(v.extract::<f64>(), 0.1234);

        let c: f64 = v.extract_typed('d');
        litest_assert_double_eq!(c, 0.1234);
        let c: f64 = v.extract();
        litest_assert_double_eq!(c, 0.1234);

        let copy = v.copy();
        litest_assert_int_eq!(copy.type_char() as i32, v.type_char() as i32);
        litest_assert_double_eq!(copy.extract::<f64>(), v.extract::<f64>());

        let str = v.as_str();
        litest_assert_str_eq!(str, "0.123400");
    }

    // multivalue_new_named_i32 (not covered by upstream's test body, part of the same header): the name wins in
    // multivalue_as_str, the value stays an 'i'.
    {
        let v = ParamValue::new_named_i32(7, "seven");
        litest_assert_int_eq!(v.type_char() as i32, 'i' as i32);
        litest_assert_int_eq!(v.extract::<i32>(), 7);
        litest_assert_str_eq!(v.as_str(), "seven");
        litest_assert_str_eq!(v.copy().as_str(), "seven");
    }
}

#[test]
#[ignore = "excluded: DECLARE_NEWTYPE (util-newtype.h) is replaced by tuple structs deriving PartialOrd and Ord"]
fn newtype_test() {}

#[test]
#[ignore = "excluded: _autofree_, _autoclose_, _autostrvfree_, _autofclose_, _unref_, _destroy_, _free_ (util-mem.h) are replaced by Drop, OwnedFd and File"]
fn attribute_cleanup() {}

#[test]
#[ignore = "excluded: _VARIABLE_MACRO (util-macros.h) is replaced by macro_rules! repetition"]
fn macros_expand() {}

#[test]
fn evdev_frames() {
    let u = evdev_usage_from_uint32_t;
    let e = |usage: u32, value: i32| EvdevEvent {
        usage: u(usage),
        value,
    };

    {
        evdev_frame_unref(None); // unref on NULL is permitted
    }
    {
        let frame = evdev_frame_share(evdev_frame_new(3));
        litest_assert_int_eq!(evdev_frame_get_count(&frame.borrow()), 1usize); // SYN_REPORT

        let r = evdev_frame_ref(&frame);
        litest_assert!(std::rc::Rc::ptr_eq(&r, &frame));
        litest_assert!(evdev_frame_unref(Some(r)).is_none());
        // the reference taken above is gone, the one of this scope is left
        litest_assert_int_eq!(std::rc::Rc::strong_count(&frame), 1usize);
    }
    {
        let mut frame = evdev_frame_new(3);
        let toobig = [
            e(EVDEV_ABS_X, 1),
            e(EVDEV_ABS_Y, 2),
            e(EVDEV_ABS_Z, 3),
            e(EVDEV_SYN_REPORT, 0),
        ];

        let rc = neg_errno(evdev_frame_set(&mut frame, &toobig));
        litest_assert_int_eq!(rc, -rustix::io::Errno::NOMEM.raw_os_error());
    }
    {
        let events = [e(EVDEV_ABS_X, 1), e(EVDEV_ABS_Y, 2), e(EVDEV_SYN_REPORT, 0)];

        let mut frame = evdev_frame_new(3);
        let rc = neg_errno(evdev_frame_set(&mut frame, &events));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), events.len());
        litest_assert_int_eq!(frame.max_size, events.len());

        let got = evdev_frame_get_events(&frame);
        litest_assert_int_eq!(got == &events[..], true);
        litest_assert_int_eq!(got.len(), events.len());

        // Already full, can't append
        let rc = neg_errno(evdev_frame_append(&mut frame, &events[..1]));
        litest_assert_int_eq!(rc, -rustix::io::Errno::NOMEM.raw_os_error());
    }
    {
        let events = [e(EVDEV_ABS_X, 1), e(EVDEV_ABS_Y, 2), e(EVDEV_SYN_REPORT, 0)];

        let mut frame = evdev_frame_new(3);
        let rc = neg_errno(evdev_frame_set(&mut frame, &events[..1]));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 2usize); // we appended SYN_REPORT
        let rc = neg_errno(evdev_frame_append(&mut frame, &events[1..2]));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 3usize); // we appended SYN_REPORT
        let rc = neg_errno(evdev_frame_append(&mut frame, &events[2..3]));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 3usize); // SYN_REPORT already there
    }
    {
        let interrupted = [
            e(EVDEV_ABS_X, 1),
            e(EVDEV_ABS_Y, 2),
            e(EVDEV_SYN_REPORT, 0),
            e(EVDEV_ABS_RX, 1),
            e(EVDEV_ABS_RY, 2),
            e(EVDEV_SYN_REPORT, 0),
        ];

        let mut frame = evdev_frame_new(5);
        let rc = neg_errno(evdev_frame_set(&mut frame, &interrupted));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 3usize);

        let rc = neg_errno(evdev_frame_set(&mut frame, &interrupted[2..3]));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 1usize);

        let rc = neg_errno(evdev_frame_set(&mut frame, &interrupted[1..]));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), 2usize);

        // We never appended a timestamp
        litest_assert!(usec_cmp(evdev_frame_get_time(&frame), usec_from_uint64_t(0)) == 0);
    }
    {
        let events = [e(EVDEV_ABS_X, 1), e(EVDEV_ABS_Y, 2), e(EVDEV_SYN_REPORT, 0)];

        let mut frame = evdev_frame_new(3);
        let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EVDEV_ABS_X), 1));
        litest_assert_neg_errno_success!(rc);
        let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EVDEV_ABS_Y), 2));
        litest_assert_neg_errno_success!(rc);
        let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EV_SYN as u32), 0));
        litest_assert_neg_errno_success!(rc);

        litest_assert_int_eq!(evdev_frame_get_count(&frame), events.len());
        litest_assert_int_eq!(frame.max_size, events.len());

        let got = evdev_frame_get_events(&frame);
        litest_assert_int_eq!(got == &events[..], true);
        litest_assert_int_eq!(got.len(), events.len());

        // Already full, can't append
        let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EVDEV_ABS_Z), 1));
        litest_assert_int_eq!(rc, -rustix::io::Errno::NOMEM.raw_os_error());

        // Appending SYN_REPORT is a noop
        let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EVDEV_SYN_REPORT), 0));
        litest_assert_neg_errno_success!(rc);
        litest_assert_int_eq!(evdev_frame_get_count(&frame), events.len());
        litest_assert_int_eq!(frame.max_size, events.len());
    }
    {
        let events = [e(EVDEV_ABS_X, 1), e(EVDEV_ABS_Y, 2), e(EVDEV_SYN_REPORT, 1)];

        let mut frame = evdev_frame_new(3);
        let rc = neg_errno(evdev_frame_append(&mut frame, &events[..3]));
        litest_assert_neg_errno_success!(rc);

        litest_assert_int_eq!(evdev_frame_get_count(&frame), events.len());
        litest_assert_int_eq!(frame.max_size, events.len());

        let got = evdev_frame_get_events(&frame);
        litest_assert_int_eq!(got == &events[..], true);
        litest_assert_int_eq!(got.len(), events.len());

        for v in 0..2 {
            // Appending SYN_REPORT changes the value to zero
            let rc = neg_errno(evdev_frame_append_one(&mut frame, u(EVDEV_SYN_REPORT), v));
            litest_assert_neg_errno_success!(rc);
            litest_assert_int_eq!(evdev_frame_get_count(&frame), events.len());
            let evs = evdev_frame_get_events(&frame);
            litest_assert!(evdev_usage_eq(evs[2].usage, EVDEV_SYN_REPORT));
            litest_assert_int_eq!(evs[2].value, v);
        }
    }
}

#[test]
fn infmask_test() {
    // Test empty mask
    let mut empty = infmask_new();
    litest_assert!(infmask_is_empty(&empty));
    litest_assert!(!infmask_bit_is_set(&empty, 0));
    litest_assert!(!infmask_bit_is_set(&empty, 100));
    infmask_reset(&mut empty);

    // Test single bit operations
    let mut single = infmask_new();
    litest_assert!(!infmask_set_bit(&mut single, 5));
    litest_assert!(infmask_bit_is_set(&single, 5));
    litest_assert!(!infmask_bit_is_set(&single, 4));
    litest_assert!(!infmask_bit_is_set(&single, 6));
    litest_assert!(!infmask_is_empty(&single));
    litest_assert!(infmask_clear_bit(&mut single, 5));
    litest_assert!(!infmask_bit_is_set(&single, 5));
    litest_assert!(infmask_is_empty(&single));
    infmask_reset(&mut single);

    // Test from_bit constructor
    let mut from_bit = infmask_from_bit(7);
    litest_assert!(infmask_bit_is_set(&from_bit, 7));
    litest_assert!(!infmask_bit_is_set(&from_bit, 6));
    litest_assert!(!infmask_bit_is_set(&from_bit, 8));
    infmask_reset(&mut from_bit);

    // Test from_bits constructor
    let mut from_bits = infmask_from_bits(&[1, 3, 5]);
    litest_assert!(infmask_bit_is_set(&from_bits, 1));
    litest_assert!(!infmask_bit_is_set(&from_bits, 2));
    litest_assert!(infmask_bit_is_set(&from_bits, 3));
    litest_assert!(!infmask_bit_is_set(&from_bits, 4));
    litest_assert!(infmask_bit_is_set(&from_bits, 5));
    infmask_reset(&mut from_bits);

    // Test high bit operations
    let mut high = infmask_new();
    litest_assert!(!infmask_set_bit(&mut high, 100));
    litest_assert!(infmask_bit_is_set(&high, 100));
    litest_assert!(!infmask_bit_is_set(&high, 99));
    litest_assert!(!infmask_bit_is_set(&high, 101));
    litest_assert!(infmask_clear_bit(&mut high, 100));
    litest_assert!(!infmask_bit_is_set(&high, 100));
    infmask_reset(&mut high);

    // Test any/all operations
    let mut mask1 = infmask_from_bits(&[1, 2, 3]);
    let mut mask2 = infmask_from_bits(&[2, 3, 4]);
    let mut mask3 = infmask_from_bits(&[2, 3]);

    litest_assert!(infmask_any(&mask1, &mask2));
    litest_assert!(!infmask_all(&mask1, &mask2));
    litest_assert!(infmask_all(&mask1, &mask3));
    litest_assert!(infmask_any(&mask1, &mask3));

    infmask_reset(&mut mask1);
    infmask_reset(&mut mask2);
    infmask_reset(&mut mask3);

    // Test merge operation
    let mut merge1 = infmask_from_bits(&[1, 2]);
    let mut merge2 = infmask_from_bits(&[2, 3]);
    litest_assert!(!infmask_merge(&mut merge1, &merge2));
    litest_assert!(infmask_bit_is_set(&merge1, 1));
    litest_assert!(infmask_bit_is_set(&merge1, 2));
    litest_assert!(infmask_bit_is_set(&merge1, 3));
    infmask_reset(&mut merge1);
    infmask_reset(&mut merge2);

    // Test clear operation
    let mut clear1 = infmask_from_bits(&[1, 2, 3]);
    let mut clear2 = infmask_from_bits(&[2, 3]);
    litest_assert!(infmask_clear(&mut clear1, &clear2));
    litest_assert!(infmask_bit_is_set(&clear1, 1));
    litest_assert!(!infmask_bit_is_set(&clear1, 2));
    litest_assert!(!infmask_bit_is_set(&clear1, 3));
    infmask_reset(&mut clear1);
    infmask_reset(&mut clear2);

    // Test growing behavior
    let mut grow = infmask_new();
    litest_assert!(!infmask_set_bit(&mut grow, 5));
    litest_assert!(grow.mask.len() == 1);
    litest_assert!(!infmask_set_bit(&mut grow, 35));
    litest_assert!(grow.mask.len() == 2);
    litest_assert!(!infmask_set_bit(&mut grow, 65));
    litest_assert!(grow.mask.len() == 3);
    litest_assert!(infmask_bit_is_set(&grow, 5));
    litest_assert!(infmask_bit_is_set(&grow, 35));
    litest_assert!(infmask_bit_is_set(&grow, 65));
    infmask_reset(&mut grow);
}

#[test]
fn evdev_mask_test() {
    let mut mask = evdev_mask_new();

    evdev_mask_reset(&mut mask);

    litest_assert!(bitmask_is_empty(mask.ev));
    litest_assert!(bitmask_is_empty(mask.rel));
    litest_assert!(bitmask_is_empty(mask.sw));
    litest_assert!(infmask_is_empty(&mask.key));
    litest_assert!(infmask_is_empty(&mask.btn));
    litest_assert!(infmask_is_empty(&mask.abs));

    evdev_mask_set_enum(&mut mask, EVDEV_BTN_TOOL_PEN);
    evdev_mask_set_enum(&mut mask, EVDEV_BTN_TOOL_AIRBRUSH);

    litest_assert!(bitmask_bit_is_set(mask.ev, EV_KEY.into()));

    // Verify these are in btn, not key
    litest_assert!(!infmask_is_empty(&mask.btn));
    litest_assert!(infmask_is_empty(&mask.key));

    litest_assert!(evdev_mask_is_set(
        &mask,
        evdev_usage_from(EVDEV_BTN_TOOL_PEN)
    ));
    litest_assert!(!evdev_mask_is_set(
        &mask,
        evdev_usage_from(EVDEV_BTN_TOOL_RUBBER)
    ));
    litest_assert!(evdev_mask_is_set(
        &mask,
        evdev_usage_from(EVDEV_BTN_TOOL_AIRBRUSH)
    ));

    // Test regular key (should go into key field)
    evdev_mask_set_enum(&mut mask, EVDEV_KEY_ESC);
    litest_assert!(!infmask_is_empty(&mask.key));
    litest_assert!(evdev_mask_is_set(&mask, evdev_usage_from(EVDEV_KEY_ESC)));

    evdev_mask_set_enum(&mut mask, EVDEV_REL_X);
    litest_assert!(bitmask_bit_is_set(mask.ev, EV_REL.into()));
    litest_assert!(bitmask_bit_is_set(mask.rel, REL_X.into()));
    litest_assert!(evdev_mask_is_set(&mask, evdev_usage_from(EVDEV_REL_X)));

    evdev_mask_set_enum(&mut mask, EVDEV_ABS_X);
    litest_assert!(bitmask_bit_is_set(mask.ev, EV_ABS.into()));
    litest_assert!(!infmask_is_empty(&mask.abs));
    litest_assert!(evdev_mask_is_set(&mask, evdev_usage_from(EVDEV_ABS_X)));
}

// PORT: the tests below are not upstream tests; they keep checks of helpers that test-utils.c does not cover.

#[test]
fn matrix_rotate_and_relative() {
    let mut m1 = Matrix::default();
    let mut m2 = Matrix::default();
    let mut m3 = Matrix::default();

    matrix_init_scale(&mut m1, 2.0, 3.0);
    matrix_init_translate(&mut m2, 5.0, 6.0);
    matrix_mult(&mut m3, &m2, &m1);
    let (mut x, mut y) = (10, 100);
    matrix_mult_vec(&m3, &mut x, &mut y);
    assert_eq!((x, y), (25, 306));

    matrix_init_rotate(&mut m1, 90);
    let (mut x, mut y) = (1.0, 0.0);
    matrix_mult_vec_double(&m1, &mut x, &mut y);
    assert!(x.abs() < 1e-6 && (y - 1.0).abs() < 1e-6);

    matrix_init_translate(&mut m1, 3.0, 4.0);
    matrix_to_relative(&mut m3, &m1);
    assert!(matrix_is_identity(&m3));
}

#[test]
fn time_arithmetic() {
    assert_eq!(usec_add_millis(Usec(1), 2), Usec(2001));
    assert_eq!(usec_delta(Usec(10), Usec(3)), Usec(7));
    assert!((us2ms_f(Usec(1500)) - 1.5).abs() < 1e-9);
    assert_eq!(usec_div(Usec(10), 3), Usec(3));
    assert_eq!(usec_mul(Usec(10), 1.5), Usec(15));
    assert_eq!(usec_cmp(Usec(1), Usec(2)), -1);
}
