// Ported from libinput 1.31.3 (MIT):
//   test/litest-selftest.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: upstream's `tcase_add_test_raise_signal(tc, name, SIGABRT)` is `#[should_panic]`: a failed litest assertion
// PORT: is a panic here, not an abort. Every `#[should_panic]` carries the start of the message it must fail with, so
// PORT: a test cannot pass by panicking for another reason.
// PORT: a pointer operand is a raw pointer (the comparison is by address, `NULL` is `std::ptr::null()`); a string
// PORT: operand that can be NULL is an `Option<&str>` (`None`); `litest_assert_msg(cond, NULL)` and
// PORT: `litest_abort_msg(NULL)` are spelled `litest_assert_msg!(cond, None)` and `litest_abort_msg!(None)`.
// PORT: zalloc_overflow, zalloc_max_size and zalloc_too_large test `zalloc()` of util-mem.h, which Rust replaces with
// PORT: `vec![0; n]` and `Box::default()`; they are excluded and `#[ignore]`d.
// PORT: `parameter_permutations` runs against the `Parameters` builder (`litest_parameters_new`) and reads the
// PORT: values of a permutation by name (`TestParams::get_*`), as the harness hands them to a test.

#![allow(non_snake_case)]

mod support;

use support::*;

// "assert" test case

#[test]
#[should_panic(expected = "FAILED ASSERTION: 1 == 2")]
fn litest_assert_trigger() {
    litest_assert!(1 == 2);
}

#[test]
fn litest_assert_notrigger() {
    litest_assert!(1 == 1);
}

#[test]
#[should_panic(expected = "FAILED ASSERTION: 1 == 2: 1 is not 2")]
fn litest_assert_msg_trigger() {
    litest_assert_msg!(1 == 2, "1 is not 2\n");
}

#[test]
#[should_panic(expected = "FAILED ASSERTION: 1 == 2")]
fn litest_assert_msg_NULL_trigger() {
    litest_assert_msg!(1 == 2, None);
}

#[test]
fn litest_assert_msg_notrigger() {
    litest_assert_msg!(1 == 1, "1 is not 2\n");
    litest_assert_msg!(1 == 1, None);
}

// "abort" test case

#[test]
#[should_panic(expected = "aborting: message")]
fn litest_abort_msg_trigger() {
    litest_abort_msg!("message\n");
}

#[test]
#[should_panic(expected = "aborting")]
fn litest_abort_msg_NULL_trigger() {
    litest_abort_msg!(None);
}

// "int comparison" test case

#[test]
#[should_panic(expected = "FAILED COMPARISON: a == b (10 == 20)")]
fn litest_int_eq_trigger() {
    let a: i32 = 10;
    let b: i32 = 20;
    litest_assert_int_eq!(a, b);
}

#[test]
fn litest_int_eq_notrigger() {
    let a: i32 = 10;
    let b: i32 = 10;
    litest_assert_int_eq!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a != b (10 != 10)")]
fn litest_int_ne_trigger() {
    let a: i32 = 10;
    let b: i32 = 10;
    litest_assert_int_ne!(a, b);
}

#[test]
fn litest_int_ne_notrigger() {
    let a: i32 = 10;
    let b: i32 = 20;
    litest_assert_int_ne!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a < b (10 < 10)")]
fn litest_int_lt_trigger_eq() {
    let a: i32 = 10;
    let b: i32 = 10;
    litest_assert_int_lt!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a < b (11 < 10)")]
fn litest_int_lt_trigger_gt() {
    let a: i32 = 11;
    let b: i32 = 10;
    litest_assert_int_lt!(a, b);
}

#[test]
fn litest_int_lt_notrigger() {
    let a: i32 = 10;
    let b: i32 = 11;
    litest_assert_int_lt!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a <= b (11 <= 10)")]
fn litest_int_le_trigger() {
    let a: i32 = 11;
    let b: i32 = 10;
    litest_assert_int_le!(a, b);
}

#[test]
fn litest_int_le_notrigger() {
    let a: i32 = 10;
    let b: i32 = 11;
    let c: i32 = 10;
    litest_assert_int_le!(a, b);
    litest_assert_int_le!(a, c);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a > b (10 > 10)")]
fn litest_int_gt_trigger_eq() {
    let a: i32 = 10;
    let b: i32 = 10;
    litest_assert_int_gt!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a > b (9 > 10)")]
fn litest_int_gt_trigger_lt() {
    let a: i32 = 9;
    let b: i32 = 10;
    litest_assert_int_gt!(a, b);
}

#[test]
fn litest_int_gt_notrigger() {
    let a: i32 = 10;
    let b: i32 = 9;
    litest_assert_int_gt!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a >= b (9 >= 10)")]
fn litest_int_ge_trigger() {
    let a: i32 = 9;
    let b: i32 = 10;
    litest_assert_int_ge!(a, b);
}

#[test]
fn litest_int_ge_notrigger() {
    let a: i32 = 10;
    let b: i32 = 9;
    let c: i32 = 10;
    litest_assert_int_ge!(a, b);
    litest_assert_int_ge!(a, c);
}

// "pointer comparison" test case

#[test]
fn litest_ptr_eq_notrigger() {
    let v: i32 = 10;
    let a: *const i32 = &v;
    let b: *const i32 = &v;
    let c: *const i32 = std::ptr::null();
    let d: *const i32 = std::ptr::null();

    litest_assert_ptr_eq!(a, b);
    litest_assert_ptr_eq!(c, d);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a == b")]
fn litest_ptr_eq_trigger() {
    let v: i32 = 10;
    let v2: i32 = 11;
    let a: *const i32 = &v;
    let b: *const i32 = &v2;

    litest_assert_ptr_eq!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a == b")]
fn litest_ptr_eq_trigger_NULL() {
    let v: i32 = 10;
    let a: *const i32 = &v;
    let b: *const i32 = std::ptr::null();

    litest_assert_ptr_eq!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: b == a")]
fn litest_ptr_eq_trigger_NULL2() {
    let v: i32 = 10;
    let a: *const i32 = &v;
    let b: *const i32 = std::ptr::null();

    litest_assert_ptr_eq!(b, a);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a != b")]
fn litest_ptr_ne_trigger() {
    let v: i32 = 10;
    let a: *const i32 = &v;
    let b: *const i32 = &v;

    litest_assert_ptr_ne!(a, b);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a != null")]
fn litest_ptr_ne_trigger_NULL() {
    let a: *const i32 = std::ptr::null();
    // PORT: NULL is a local: clippy's cmp_null rejects `a != std::ptr::null()` inside the assertion macro
    let null: *const i32 = std::ptr::null();

    litest_assert_ptr_ne!(a, null);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: null != a")]
fn litest_ptr_ne_trigger_NULL2() {
    let a: *const i32 = std::ptr::null();
    // PORT: NULL is a local, see litest_ptr_ne_trigger_NULL
    let null: *const i32 = std::ptr::null();

    litest_assert_ptr_ne!(null, a);
}

#[test]
fn litest_ptr_ne_notrigger() {
    let v1: i32 = 10;
    let v2: i32 = 10;
    let a: *const i32 = &v1;
    let b: *const i32 = &v2;
    let c: *const i32 = std::ptr::null();

    litest_assert_ptr_ne!(a, b);
    litest_assert_ptr_ne!(a, c);
    litest_assert_ptr_ne!(c, b);
}

#[test]
fn litest_ptr_null_notrigger() {
    let a: *const i32 = std::ptr::null();

    litest_assert_ptr_null!(a);
    litest_assert_ptr_null!(std::ptr::null::<i32>());
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a == NULL")]
fn litest_ptr_null_trigger() {
    let v: i32 = 0;
    let a: *const i32 = &v;

    litest_assert_ptr_null!(a);
}

#[test]
fn litest_ptr_notnull_notrigger() {
    let v: i32 = 0;
    let a: *const i32 = &v;

    litest_assert_ptr_notnull!(a);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: a != NULL")]
fn litest_ptr_notnull_trigger() {
    let a: *const i32 = std::ptr::null();

    litest_assert_ptr_notnull!(a);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: std::ptr::null::<i32>() != NULL")]
fn litest_ptr_notnull_trigger_NULL() {
    litest_assert_ptr_notnull!(std::ptr::null::<i32>());
}

// "double comparison" test case

#[test]
fn litest_double_eq_and_ne() {
    litest_assert_double_eq!(0.4, 0.4);
    litest_assert_double_eq!(0.4, 0.4 + 1E-6);
    litest_assert_double_ne!(0.4, 0.4 + 1E-3);

    litest_assert_double_eq_epsilon!(0.4, 0.5, 0.1);
    litest_assert_double_eq_epsilon!(0.4, 0.5, 0.2);
    litest_assert_double_ne_epsilon!(0.4, 0.6, 0.1);
    litest_assert_double_ne_epsilon!(0.4, 0.41, 0.005);
}

#[test]
fn litest_double_lt_gt() {
    litest_assert_double_lt!(12.0, 13.0);
    litest_assert_double_gt!(15.4, 13.0);
    litest_assert_double_le!(12.0, 12.0);
    litest_assert_double_le!(12.0, 20.0);
    litest_assert_double_ge!(12.0, 12.0);
    litest_assert_double_ge!(20.0, 12.0);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 0.41 == 0.4")]
fn litest_double_eq_fails() {
    litest_assert_double_eq!(0.41, 0.4);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 0.4 == 0.5")]
fn litest_double_eq_epsilon_fails() {
    litest_assert_double_eq_epsilon!(0.4, 0.5, 0.05);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 0.4 + 1E-7 != 0.4")]
fn litest_double_ne_fails() {
    litest_assert_double_ne!(0.4 + 1E-7, 0.4);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 0.4 != 0.5")]
fn litest_double_ne_epsilon_fails() {
    litest_assert_double_ne_epsilon!(0.4, 0.5, 0.2);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 6.0 < 5.0")]
fn litest_double_lt_fails() {
    litest_assert_double_lt!(6.0, 5.0);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 5.0 > 6.0")]
fn litest_double_gt_fails() {
    litest_assert_double_gt!(5.0, 6.0);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 6.0 <= 5.0")]
fn litest_double_le_fails() {
    litest_assert_double_le!(6.0, 5.0);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: 5.0 >= 6.0")]
fn litest_double_ge_fails() {
    litest_assert_double_ge!(5.0, 6.0);
}

// "string comparison" test case

#[test]
fn litest_string_eq_ne() {
    litest_assert_str_eq!("foo", "foo");
    litest_assert_str_ne!("foo", "bar");
    litest_assert_str_ne!("foo", "foobar");
    litest_assert_str_ne!("foobar", "foo");

    let a1: &str = "a";
    let a2: &str = "a";
    let b: &str = "b";

    litest_assert_str_eq!(None::<&str>, None::<&str>);
    litest_assert_str_eq!(a1, a2);
    litest_assert_str_ne!(a1, b);
    litest_assert_str_ne!(a2, b);
    litest_assert_str_ne!(a2, b);
    litest_assert_str_ne!(b, None::<&str>);
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: \"foo\" == \"bar\" (\"foo\" == \"bar\")")]
fn litest_string_eq_fails() {
    litest_assert_str_eq!("foo", "bar");
}

#[test]
#[should_panic(expected = "FAILED COMPARISON: \"foo\" != \"foo\" (\"foo\" != \"foo\")")]
fn litest_string_ne_fails() {
    litest_assert_str_ne!("foo", "foo");
}

// "zalloc" test case

#[test]
#[ignore = "excluded: zalloc() (util-mem.h) is replaced by vec![0; n] and Box::default(); its abort on a size_t overflow is a property of the C allocator"]
fn zalloc_overflow() {}

#[test]
#[ignore = "excluded: zalloc() (util-mem.h) is replaced by vec![0; n] and Box::default()"]
fn zalloc_max_size() {}

#[test]
#[ignore = "excluded: zalloc() (util-mem.h) is replaced by vec![0; n] and Box::default(); the 1536 KiB built-in maximum is a property of the C allocator"]
fn zalloc_too_large() {}

// "parameters" test case

/// `struct permutation`
struct Permutation {
    i: i32,
    s: &'static str,
    b: bool,

    found: bool,
}

#[test]
fn parameter_permutations() {
    // PORT: the C array ends with a { 0, NULL } sentinel; the Vec has no sentinel.
    let mut permutations = vec![
        Permutation {
            i: 1,
            s: "a",
            b: true,
            found: false,
        },
        Permutation {
            i: 1,
            s: "a",
            b: false,
            found: false,
        },
        Permutation {
            i: 1,
            s: "ab",
            b: true,
            found: false,
        },
        Permutation {
            i: 1,
            s: "ab",
            b: false,
            found: false,
        },
        Permutation {
            i: 1,
            s: "abc",
            b: true,
            found: false,
        },
        Permutation {
            i: 1,
            s: "abc",
            b: false,
            found: false,
        },
        Permutation {
            i: 2,
            s: "a",
            b: true,
            found: false,
        },
        Permutation {
            i: 2,
            s: "a",
            b: false,
            found: false,
        },
        Permutation {
            i: 2,
            s: "ab",
            b: true,
            found: false,
        },
        Permutation {
            i: 2,
            s: "ab",
            b: false,
            found: false,
        },
        Permutation {
            i: 2,
            s: "abc",
            b: true,
            found: false,
        },
        Permutation {
            i: 2,
            s: "abc",
            b: false,
            found: false,
        },
        Permutation {
            i: 3,
            s: "a",
            b: true,
            found: false,
        },
        Permutation {
            i: 3,
            s: "a",
            b: false,
            found: false,
        },
        Permutation {
            i: 3,
            s: "ab",
            b: true,
            found: false,
        },
        Permutation {
            i: 3,
            s: "ab",
            b: false,
            found: false,
        },
        Permutation {
            i: 3,
            s: "abc",
            b: true,
            found: false,
        },
        Permutation {
            i: 3,
            s: "abc",
            b: false,
            found: false,
        },
    ];
    let params = Parameters::new()
        .i32("first", &[1, 2, 3])
        .string("second", &["a", "ab", "abc"])
        .bool("third");

    // permutation_func
    params.permutations(|permutation| {
        let first = permutation.get_i32("first");
        let second = permutation.get_string("second");
        let third = permutation.get_bool("third");

        if let Some(p) = permutations
            .iter_mut()
            .find(|p| p.i == first && p.s == second && p.b == third)
        {
            p.found = true;
        }
    });

    for p in &permutations {
        assert!(p.found, "For {}/{}/{}", p.i, p.s, p.b);
    }
}
