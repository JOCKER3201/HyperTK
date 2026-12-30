// Ported from libinput 1.31.3 (MIT):
//   test/litest.h (the litest_assert* macros), test/litest.c (litest_fail_*, litest_checkpoint, litest_log_group)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the C macros print the operands and abort; here they panic with the operands and the location of the
// PORT: caller. They are macros so that the failure message names the expressions, as upstream's does.
// PORT: `litest_assert_ptr_*` compare and test `Option`, `Sp`, `Wp`, `Rc` and the like through `LitestNullable` and
// PORT: `PartialEq`; `litest_assert_notnull` takes an `Option`.
// PORT: `LITEST_PASS`, `LITEST_SKIP` and `LITEST_NOT_APPLICABLE` are early returns: `litest_not_applicable!()` and
// PORT: `litest_skip!(..)` print a line and return from the test function.

//! Assertion macros and the little helpers around them.

/// `LITEST_DEFAULT_EPSILON`
pub const LITEST_DEFAULT_EPSILON: f64 = 0.001;

/// An integer operand of `litest_assert_int_*`. A float operand is allowed when it has no fractional part, as
/// `litest_assert_comparison_int_` demands.
pub trait LitestInt {
    fn litest_int(&self) -> i128;
}

macro_rules! impl_litest_int {
    ($($t:ty),*) => {
        $(impl LitestInt for $t {
            fn litest_int(&self) -> i128 {
                *self as i128
            }
        })*
    };
}
impl_litest_int!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);

impl LitestInt for bool {
    fn litest_int(&self) -> i128 {
        i128::from(*self)
    }
}

impl LitestInt for f64 {
    fn litest_int(&self) -> i128 {
        assert!(
            self.trunc() == *self,
            "litest_assert_int_* used for non-integer value\n"
        );
        *self as i128
    }
}

impl LitestInt for f32 {
    fn litest_int(&self) -> i128 {
        f64::from(*self).litest_int()
    }
}

/// A numeric operand of `litest_assert_double_*`: the C macros take any arithmetic type.
pub trait LitestFloat {
    fn litest_f64(&self) -> f64;
}

macro_rules! impl_litest_float {
    ($($t:ty),*) => {
        $(impl LitestFloat for $t {
            fn litest_f64(&self) -> f64 {
                *self as f64
            }
        })*
    };
}
impl_litest_float!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64
);

/// An operand of `litest_assert_ptr_null`: a pointer-like value that can be null.
pub trait LitestNullable {
    fn litest_is_null(&self) -> bool;
}

impl<T> LitestNullable for Option<T> {
    fn litest_is_null(&self) -> bool {
        self.is_none()
    }
}

impl<T: ?Sized + hyperwm_utils::memory::Object> LitestNullable for hyperwm_utils::memory::Sp<T> {
    fn litest_is_null(&self) -> bool {
        self.is_null()
    }
}

impl<T: ?Sized> LitestNullable for std::rc::Weak<T> {
    fn litest_is_null(&self) -> bool {
        self.upgrade().is_none()
    }
}

// PORT: a C pointer operand of `litest_assert_ptr_*` is a raw pointer in Rust (the comparison is by address, as in C).
impl<T: ?Sized> LitestNullable for *const T {
    fn litest_is_null(&self) -> bool {
        self.is_null()
    }
}

impl<T: ?Sized> LitestNullable for *mut T {
    fn litest_is_null(&self) -> bool {
        self.is_null()
    }
}

/// An operand of `litest_assert_str_eq` and `litest_assert_str_ne`: a string that can be NULL, as `streq()` allows
/// (two NULLs are equal, one NULL and one string are not). `None` is the NULL.
pub trait LitestStr {
    fn litest_str(&self) -> Option<&str>;
}

impl LitestStr for str {
    fn litest_str(&self) -> Option<&str> {
        Some(self)
    }
}

impl LitestStr for String {
    fn litest_str(&self) -> Option<&str> {
        Some(self.as_str())
    }
}

impl LitestStr for std::borrow::Cow<'_, str> {
    fn litest_str(&self) -> Option<&str> {
        Some(self)
    }
}

impl LitestStr for Box<str> {
    fn litest_str(&self) -> Option<&str> {
        Some(self)
    }
}

impl LitestStr for std::rc::Rc<str> {
    fn litest_str(&self) -> Option<&str> {
        Some(self)
    }
}

impl LitestStr for std::sync::Arc<str> {
    fn litest_str(&self) -> Option<&str> {
        Some(self)
    }
}

impl<T: LitestStr + ?Sized> LitestStr for &T {
    fn litest_str(&self) -> Option<&str> {
        (**self).litest_str()
    }
}

impl<T: LitestStr> LitestStr for Option<T> {
    fn litest_str(&self) -> Option<&str> {
        self.as_ref().and_then(LitestStr::litest_str)
    }
}

/// How `litest_fail_comparison_str` prints a string operand.
pub fn litest_str_repr(s: Option<&str>) -> String {
    match s {
        Some(s) => format!("\"{s}\""),
        None => "NULL".to_owned(),
    }
}

/// `litest_fail_comparison_int`'s failure message.
#[track_caller]
pub fn litest_fail_comparison_int(operator: &str, a: i128, b: i128, astr: &str, bstr: &str) -> ! {
    panic!("FAILED COMPARISON: {astr} {operator} {bstr} ({a} {operator} {b})");
}

/// `litest_fail_comparison_double`'s failure message.
#[track_caller]
pub fn litest_fail_comparison_double(operator: &str, a: f64, b: f64, astr: &str, bstr: &str) -> ! {
    panic!("FAILED COMPARISON: {astr} {operator} {bstr} ({a:.6} {operator} {b:.6})");
}

/// `litest_assert(cond)`
macro_rules! litest_assert {
    ($cond:expr) => {{
        // bound first: `!(a < b)` on floats is clippy's neg_cmp_op_on_partial_ord in every caller
        let cond: bool = $cond;
        if !cond {
            panic!("FAILED ASSERTION: {}", stringify!($cond));
        }
    }};
}

/// `litest_assert_msg(cond, ...)`
macro_rules! litest_assert_msg {
    // PORT: `litest_assert_msg(cond, NULL)`: the failure has no message.
    ($cond:expr, None) => {{
        let cond: bool = $cond;
        if !cond {
            panic!("FAILED ASSERTION: {}", stringify!($cond));
        }
    }};
    ($cond:expr, $($arg:tt)+) => {{
        let cond: bool = $cond;
        if !cond {
            panic!("FAILED ASSERTION: {}: {}", stringify!($cond), format_args!($($arg)+));
        }
    }};
}

/// `litest_abort_msg(...)`
macro_rules! litest_abort_msg {
    // PORT: `litest_abort_msg(NULL)`: the abort has no message.
    (None) => {
        panic!("aborting")
    };
    ($($arg:tt)+) => {
        panic!("aborting: {}", format_args!($($arg)+))
    };
}

/// `litest_assert_not_reached()`
macro_rules! litest_assert_not_reached {
    () => {
        panic!("aborting: Triggered unreachable code")
    };
}

/// `litest_assert_notnull(x)`: `x` is an `Option`; the value is returned.
macro_rules! litest_assert_notnull {
    ($x:expr) => {
        match $x {
            Some(v) => v,
            None => panic!("FAILED ASSERTION: {} != NULL", stringify!($x)),
        }
    };
}

macro_rules! litest_assert_comparison_int_ {
    ($a:expr, $op:tt, $b:expr) => {{
        let a = $crate::support::LitestInt::litest_int(&$a);
        let b = $crate::support::LitestInt::litest_int(&$b);
        if !(a $op b) {
            $crate::support::litest_fail_comparison_int(stringify!($op), a, b, stringify!($a), stringify!($b));
        }
    }};
}

macro_rules! litest_assert_int_eq {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, ==, $b)
    };
}
macro_rules! litest_assert_int_ne {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, !=, $b)
    };
}
macro_rules! litest_assert_int_lt {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, <, $b)
    };
}
macro_rules! litest_assert_int_le {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, <=, $b)
    };
}
macro_rules! litest_assert_int_ge {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, >=, $b)
    };
}
macro_rules! litest_assert_int_gt {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_comparison_int_!($a, >, $b)
    };
}

/// `litest_assert_enum_eq(a, b)`: any `PartialEq + Debug` type, an enum in practice.
macro_rules! litest_assert_enum_eq {
    ($a:expr, $b:expr) => {{
        let (a, b) = (&$a, &$b);
        if !(*a == *b) {
            panic!(
                "FAILED COMPARISON: {} == {} ({:?} == {:?})",
                stringify!($a),
                stringify!($b),
                a,
                b
            );
        }
    }};
}
macro_rules! litest_assert_enum_ne {
    ($a:expr, $b:expr) => {{
        let (a, b) = (&$a, &$b);
        if !(*a != *b) {
            panic!(
                "FAILED COMPARISON: {} != {} ({:?} != {:?})",
                stringify!($a),
                stringify!($b),
                a,
                b
            );
        }
    }};
}

macro_rules! litest_assert_ptr_eq {
    ($a:expr, $b:expr) => {
        if !($a == $b) {
            panic!(
                "FAILED COMPARISON: {} == {}",
                stringify!($a),
                stringify!($b)
            );
        }
    };
}
macro_rules! litest_assert_ptr_ne {
    ($a:expr, $b:expr) => {
        if !($a != $b) {
            panic!(
                "FAILED COMPARISON: {} != {}",
                stringify!($a),
                stringify!($b)
            );
        }
    };
}
macro_rules! litest_assert_ptr_null {
    ($a:expr) => {
        if !$crate::support::LitestNullable::litest_is_null(&$a) {
            panic!("FAILED COMPARISON: {} == NULL", stringify!($a));
        }
    };
}
macro_rules! litest_assert_ptr_notnull {
    ($a:expr) => {
        if $crate::support::LitestNullable::litest_is_null(&$a) {
            panic!("FAILED COMPARISON: {} != NULL", stringify!($a));
        }
    };
}

macro_rules! litest_assert_str_eq {
    ($a:expr, $b:expr) => {{
        // PORT: an operand can be NULL (`None`): `streq()` is true for two NULLs and false for one.
        let (a_val, b_val) = (&$a, &$b);
        let (a, b) = (
            $crate::support::LitestStr::litest_str(a_val),
            $crate::support::LitestStr::litest_str(b_val),
        );
        if a != b {
            panic!(
                "FAILED COMPARISON: {} == {} ({} == {})",
                stringify!($a),
                stringify!($b),
                $crate::support::litest_str_repr(a),
                $crate::support::litest_str_repr(b)
            );
        }
    }};
}
macro_rules! litest_assert_str_ne {
    ($a:expr, $b:expr) => {{
        let (a_val, b_val) = (&$a, &$b);
        let (a, b) = (
            $crate::support::LitestStr::litest_str(a_val),
            $crate::support::LitestStr::litest_str(b_val),
        );
        if a == b {
            panic!(
                "FAILED COMPARISON: {} != {} ({} != {})",
                stringify!($a),
                stringify!($b),
                $crate::support::litest_str_repr(a),
                $crate::support::litest_str_repr(b)
            );
        }
    }};
}
/// `litest_assert_str_in(needle, haystack)`
macro_rules! litest_assert_str_in {
    ($needle:expr, $haystack:expr) => {{
        let (needle_val, haystack_val) = (&$needle, &$haystack);
        let (needle, haystack): (&str, &str) = (
            ::std::convert::AsRef::as_ref(needle_val),
            ::std::convert::AsRef::as_ref(haystack_val),
        );
        if !haystack.contains(needle) {
            panic!(
                "FAILED COMPARISON: '{}' in: '{}' (\"{}\" in \"{}\")",
                stringify!($needle),
                stringify!($haystack),
                needle,
                haystack
            );
        }
    }};
}
macro_rules! litest_assert_str_not_in {
    ($needle:expr, $haystack:expr) => {{
        let (needle_val, haystack_val) = (&$needle, &$haystack);
        let (needle, haystack): (&str, &str) = (
            ::std::convert::AsRef::as_ref(needle_val),
            ::std::convert::AsRef::as_ref(haystack_val),
        );
        if haystack.contains(needle) {
            panic!(
                "FAILED COMPARISON: '{}' not in: '{}' (\"{}\" not in \"{}\")",
                stringify!($needle),
                stringify!($haystack),
                needle,
                haystack
            );
        }
    }};
}

macro_rules! litest_assert_double_eq_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = (a - b).abs() < e;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                "==",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_ne_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = (a - b).abs() > e;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                "!=",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_gt_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = a - e > b;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                ">",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_ge_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = a > b || (a - b).abs() < e;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                ">=",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_lt_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = a < b - e;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                "<",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_le_epsilon {
    ($a:expr, $b:expr, $epsilon:expr) => {{
        let (a, b, e) = (
            $crate::support::LitestFloat::litest_f64(&$a),
            $crate::support::LitestFloat::litest_f64(&$b),
            $crate::support::LitestFloat::litest_f64(&$epsilon),
        );
        let ok = a < b || (a - b).abs() < e;
        if !ok {
            $crate::support::litest_fail_comparison_double(
                "<=",
                a,
                b,
                stringify!($a),
                stringify!($b),
            );
        }
    }};
}
macro_rules! litest_assert_double_eq {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_eq_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}
macro_rules! litest_assert_double_ne {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_ne_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}
macro_rules! litest_assert_double_lt {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_lt_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}
macro_rules! litest_assert_double_le {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_le_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}
macro_rules! litest_assert_double_gt {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_gt_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}
macro_rules! litest_assert_double_ge {
    ($a:expr, $b:expr) => {
        $crate::support::litest_assert_double_ge_epsilon!(
            $a,
            $b,
            $crate::support::LITEST_DEFAULT_EPSILON
        )
    };
}

/// `litest_assert_neg_errno_success(a)`: `a` is a negative errno or a non-negative result.
macro_rules! litest_assert_neg_errno_success {
    ($a:expr) => {{
        let a = i64::from($a);
        if a < 0 {
            panic!(
                "aborting: Unexpected negative errno: {} ({})",
                a,
                ::std::io::Error::from_raw_os_error((-a) as i32)
            );
        }
    }};
}

/// `litest_assert_errno_success(a)`: `a` is a result and the errno is in the `io::Error` of the caller; the Rust
/// calls return the error themselves, so this takes the `io::Result`.
macro_rules! litest_assert_errno_success {
    ($a:expr) => {
        match $a {
            Ok(v) => v,
            Err(e) => panic!(
                "aborting: Unexpected errno: {} ({})",
                e.raw_os_error().unwrap_or(0),
                e
            ),
        }
    };
}

/// `LITEST_NOT_APPLICABLE`: the test does not apply to the device; returns from the test function.
macro_rules! litest_not_applicable {
    () => {{
        eprintln!("litest: not applicable ({}:{})", file!(), line!());
        return;
    }};
}

/// `LITEST_SKIP`: returns from the test function with a message.
macro_rules! litest_skip {
    ($($arg:tt)*) => {{
        eprintln!("litest: skipped ({}:{}): {}", file!(), line!(), format_args!($($arg)*));
        return;
    }};
}

/// Skips a test whose upstream body is compiled only with `HAVE_LIBWACOM` when libwacom's data files are not
/// installed (upstream: the body is empty without libwacom).
macro_rules! litest_require_libwacom {
    () => {{
        if !$crate::support::libwacom_data_installed() {
            litest_skip!("libwacom data is not installed");
        }
    }};
}

/// `litest_checkpoint(...)`: a marker line in the output of a test.
macro_rules! litest_checkpoint {
    ($($arg:tt)*) => {
        eprintln!("litest: {}:{}: {}", file!(), line!(), format_args!($($arg)*))
    };
}

/// `litest_mark_test_start()`
macro_rules! litest_mark_test_start {
    () => {
        $crate::support::litest_checkpoint!(
            "==================== BOILERPLATE END. TEST CONTENT STARTING NOW ===================="
        )
    };
}

/// `litest_log_group(...) { body }` is `litest_log_group!("title" => { body })`.
macro_rules! litest_log_group {
    ($title:expr => $body:block) => {{
        $crate::support::litest_checkpoint!("------------------- {} -------------------", $title);
        let r = $body;
        $crate::support::litest_checkpoint!("------------------- /{} -------------------", $title);
        r
    }};
}

#[allow(unused_imports)]
pub(crate) use {
    litest_abort_msg, litest_assert, litest_assert_comparison_int_, litest_assert_double_eq,
    litest_assert_double_eq_epsilon, litest_assert_double_ge, litest_assert_double_ge_epsilon,
    litest_assert_double_gt, litest_assert_double_gt_epsilon, litest_assert_double_le,
    litest_assert_double_le_epsilon, litest_assert_double_lt, litest_assert_double_lt_epsilon,
    litest_assert_double_ne, litest_assert_double_ne_epsilon, litest_assert_enum_eq,
    litest_assert_enum_ne, litest_assert_errno_success, litest_assert_int_eq, litest_assert_int_ge,
    litest_assert_int_gt, litest_assert_int_le, litest_assert_int_lt, litest_assert_int_ne,
    litest_assert_msg, litest_assert_neg_errno_success, litest_assert_not_reached,
    litest_assert_notnull, litest_assert_ptr_eq, litest_assert_ptr_ne, litest_assert_ptr_notnull,
    litest_assert_ptr_null, litest_assert_str_eq, litest_assert_str_in, litest_assert_str_ne,
    litest_assert_str_not_in, litest_checkpoint, litest_log_group, litest_mark_test_start,
    litest_not_applicable, litest_require_libwacom, litest_skip,
};
