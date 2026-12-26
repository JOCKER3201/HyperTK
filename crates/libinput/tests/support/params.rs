// Ported from libinput 1.31.3 (MIT):
//   test/litest.c (struct litest_parameters, litest_parameters_permutations, the range handling of litest_add_tcase)
//   test/litest.h (litest_named_i32, litest_with_parameters)
//   test/litest-runner.c (litest_test_param_get_*)
//   src/util-range.h (through hypertk_libinput::util_range)
// See LICENSES/libinput-MIT.txt.
//
// PORT: upstream registers one test per (device, range value, parameter permutation) and the runner hands the
// PORT: values to the test through `test_env`. A `#[test]` loops over the same values instead: `Parameters` is
// PORT: `litest_with_parameters`, `permutations` is `litest_parameters_permutations`, a `TestParams` is what
// PORT: `litest_test_param_get_*` reads. The first parameter varies slowest, as upstream's permutation does.

//! Ranges and parameter permutations of the test registry.

use std::fmt;

#[allow(unused_imports)]
pub use hypertk_libinput::util_range::{
    Range, range_init_empty, range_init_exclusive, range_init_inclusive, range_is_valid,
};

/// The values of a range as `litest_add_tcase_for_device` visits them: `rangeval` starts at `range->lower` and the
/// loop is a `do { } while (++rangeval < range->upper)`, so an empty range (`range_init_empty()`, and a test that
/// has no range) runs once with the value 0.
pub fn litest_range_values(range: &Range) -> Vec<i32> {
    let mut values = Vec::new();
    let mut rangeval = range.lower;
    loop {
        values.push(rangeval);
        rangeval += 1;
        if rangeval >= range.upper {
            break;
        }
    }
    values
}

/// `litest_add_ranged_no_device` (and the range of the deviceless tests): runs `f` for every value of `range`.
pub fn litest_for_each_range(range: &Range, mut f: impl FnMut(i32)) {
    for rangeval in litest_range_values(range) {
        f(rangeval);
    }
}

/// `struct litest_named_i32`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Named {
    pub value: i32,
    pub name: &'static str,
}

impl Named {
    pub const fn new(value: i32, name: &'static str) -> Self {
        Self { value, name }
    }
}

/// `litest_named_i32(0)` is `{ 0, "0" }`, `litest_named_i32(0, "zero")` is `{ 0, "zero" }`.
macro_rules! litest_named_i32 {
    ($value:expr) => {
        $crate::support::Named {
            value: ($value) as i32,
            name: stringify!($value),
        }
    };
    ($value:expr, $name:expr) => {
        $crate::support::Named {
            value: ($value) as i32,
            name: $name,
        }
    };
}
#[allow(unused_imports)]
pub(crate) use litest_named_i32;

/// One value of a parameter (`struct multivalue`).
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Str(String),
    Char(char),
    Bool(bool),
    U32(u32),
    I32(i32),
    Double(f64),
    /// An `i32` with the name that goes into the test name.
    Named(i32, String),
}

/// The `void *ptr` of `multivalue_extract`: a type that a [`ParamValue`] of the matching type letter can be read as.
pub trait ParamExtract<'a>: Sized {
    /// The `type` letter of the `struct multivalue` this type reads.
    const TYPE: char;
    /// `multivalue_extract` for this type: `None` when the value has another type (upstream aborts).
    fn extract_from(v: &'a ParamValue) -> Option<Self>;
}

impl<'a> ParamExtract<'a> for &'a str {
    const TYPE: char = 's';
    fn extract_from(v: &'a ParamValue) -> Option<Self> {
        match v {
            ParamValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

impl ParamExtract<'_> for char {
    const TYPE: char = 'c';
    fn extract_from(v: &ParamValue) -> Option<Self> {
        match v {
            ParamValue::Char(c) => Some(*c),
            _ => None,
        }
    }
}

impl ParamExtract<'_> for u32 {
    const TYPE: char = 'u';
    fn extract_from(v: &ParamValue) -> Option<Self> {
        match v {
            ParamValue::U32(u) => Some(*u),
            _ => None,
        }
    }
}

impl ParamExtract<'_> for i32 {
    const TYPE: char = 'i';
    fn extract_from(v: &ParamValue) -> Option<Self> {
        match v {
            ParamValue::I32(i) | ParamValue::Named(i, _) => Some(*i),
            _ => None,
        }
    }
}

impl ParamExtract<'_> for bool {
    const TYPE: char = 'b';
    fn extract_from(v: &ParamValue) -> Option<Self> {
        match v {
            ParamValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl ParamExtract<'_> for f64 {
    const TYPE: char = 'd';
    fn extract_from(v: &ParamValue) -> Option<Self> {
        match v {
            ParamValue::Double(d) => Some(*d),
            _ => None,
        }
    }
}

impl ParamValue {
    /// `multivalue_new_string`: upstream asserts that the string fits the 256 bytes of the union.
    pub fn new_string(s: &str) -> Self {
        assert!(s.len() < 256);
        ParamValue::Str(s.to_owned())
    }

    /// `multivalue_new_char`
    pub fn new_char(c: char) -> Self {
        ParamValue::Char(c)
    }

    /// `multivalue_new_double`
    pub fn new_double(d: f64) -> Self {
        ParamValue::Double(d)
    }

    /// `multivalue_new_u32`
    pub fn new_u32(u: u32) -> Self {
        ParamValue::U32(u)
    }

    /// `multivalue_new_i32`
    pub fn new_i32(i: i32) -> Self {
        ParamValue::I32(i)
    }

    /// `multivalue_new_bool`
    pub fn new_bool(b: bool) -> Self {
        ParamValue::Bool(b)
    }

    /// `multivalue_new_named_i32`: upstream asserts that the name fits the 64 bytes of `name`.
    pub fn new_named_i32(value: i32, name: &str) -> Self {
        assert!(name.len() < 64);
        ParamValue::Named(value, name.to_owned())
    }

    /// `multivalue_extract`: reads the value as `T`; aborts (panics) when the type does not match, as upstream's
    /// `default: abort()` does for a type letter it does not know.
    pub fn extract<'a, T: ParamExtract<'a>>(&'a self) -> T {
        T::extract_from(self).unwrap_or_else(|| {
            panic!(
                "multivalue of type '{}' read as '{}'",
                self.type_char(),
                T::TYPE
            )
        })
    }

    /// `multivalue_extract_typed`: `type_` is asserted to be the type of the value.
    pub fn extract_typed<'a, T: ParamExtract<'a>>(&'a self, type_: char) -> T {
        assert_eq!(type_, self.type_char());
        self.extract()
    }

    /// `multivalue_copy`: a copy that shares nothing with the original (the string is owned).
    pub fn copy(&self) -> Self {
        self.clone()
    }

    /// `multivalue_as_str`: the name of a named value, else the formatted value.
    pub fn as_str(&self) -> String {
        self.to_string()
    }

    /// The type letter of upstream's `litest_test_param_fetch` (`struct multivalue::type`); named values are `'i'`.
    pub fn type_char(&self) -> char {
        match self {
            ParamValue::Str(_) => 's',
            ParamValue::Char(_) => 'c',
            ParamValue::Bool(_) => 'b',
            ParamValue::U32(_) => 'u',
            ParamValue::I32(_) | ParamValue::Named(..) => 'i',
            ParamValue::Double(_) => 'd',
        }
    }
}

/// `multivalue_as_str`
impl fmt::Display for ParamValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParamValue::Str(s) => write!(f, "{s}"),
            ParamValue::Char(c) => write!(f, "{c}"),
            ParamValue::Bool(b) => write!(f, "{b}"),
            ParamValue::U32(u) => write!(f, "{u}"),
            ParamValue::I32(i) => write!(f, "{i}"),
            ParamValue::Double(d) => write!(f, "{d:.6}"),
            ParamValue::Named(_, name) => write!(f, "{name}"),
        }
    }
}

/// `struct litest_parameters`: named parameters, each with its list of values.
#[derive(Clone, Debug, Default)]
pub struct Parameters {
    params: Vec<(String, Vec<ParamValue>)>,
}

impl Parameters {
    /// An empty set. Permuting it calls the test once with no parameters.
    pub fn new() -> Self {
        Self::default()
    }

    fn add(mut self, name: &str, values: Vec<ParamValue>) -> Self {
        assert!(
            !self.params.iter().any(|(n, _)| n == name),
            "parameter {name} added twice"
        );
        self.params.push((name.to_owned(), values));
        self
    }

    /// `"name", 's', n, ...`
    pub fn string(self, name: &str, values: &[&str]) -> Self {
        self.add(
            name,
            values
                .iter()
                .map(|s| ParamValue::Str((*s).to_owned()))
                .collect(),
        )
    }

    /// `"name", 'c', n, ...`
    pub fn char(self, name: &str, values: &[char]) -> Self {
        self.add(name, values.iter().map(|c| ParamValue::Char(*c)).collect())
    }

    /// `"name", 'b'`: true and false.
    pub fn bool(self, name: &str) -> Self {
        self.add(name, vec![ParamValue::Bool(true), ParamValue::Bool(false)])
    }

    /// `"name", 'u', n, ...`
    pub fn u32(self, name: &str, values: &[u32]) -> Self {
        self.add(name, values.iter().map(|u| ParamValue::U32(*u)).collect())
    }

    /// `"name", 'i', n, ...`
    pub fn i32(self, name: &str, values: &[i32]) -> Self {
        self.add(name, values.iter().map(|i| ParamValue::I32(*i)).collect())
    }

    /// `"name", 'd', n, ...`
    pub fn double(self, name: &str, values: &[f64]) -> Self {
        self.add(
            name,
            values.iter().map(|d| ParamValue::Double(*d)).collect(),
        )
    }

    /// `"name", 'I', n, litest_named_i32(...), ...`
    pub fn named_i32(self, name: &str, values: &[Named]) -> Self {
        self.add(
            name,
            values
                .iter()
                .map(|n| ParamValue::Named(n.value, n.name.to_owned()))
                .collect(),
        )
    }

    /// `litest_parameters_permutations`: calls `f` with every combination of one value per parameter. The first
    /// parameter is the outermost loop.
    pub fn permutations(&self, mut f: impl FnMut(&TestParams)) {
        let mut current = TestParams::default();
        self.permute(0, &mut current, &mut f);
    }

    fn permute(&self, index: usize, current: &mut TestParams, f: &mut dyn FnMut(&TestParams)) {
        let Some((name, values)) = self.params.get(index) else {
            f(current);
            return;
        };
        for value in values {
            current.values.push((name.clone(), value.clone()));
            self.permute(index + 1, current, f);
            current.values.pop();
        }
    }

    /// The number of permutations.
    pub fn count(&self) -> usize {
        self.params.iter().map(|(_, v)| v.len()).product()
    }
}

/// `struct litest_test_parameters`: one permutation, as the test gets it.
#[derive(Clone, Debug, Default)]
pub struct TestParams {
    values: Vec<(String, ParamValue)>,
}

impl TestParams {
    /// `litest_test_param_fetch` for one name: aborts on an unknown name or a type mismatch.
    fn fetch(&self, name: &str, type_: char) -> &ParamValue {
        let Some((_, value)) = self.values.iter().find(|(n, _)| n == name) else {
            panic!("Unknown test parameter name '{name}'");
        };
        assert!(
            value.type_char() == type_,
            "Paramter type mismatch: parameter '{name}' is of type {}",
            value.type_char()
        );
        value
    }

    /// `litest_test_param_get_string`
    pub fn get_string(&self, name: &str) -> &str {
        match self.fetch(name, 's') {
            ParamValue::Str(s) => s,
            _ => unreachable!(),
        }
    }

    /// `litest_test_param_get_bool`
    pub fn get_bool(&self, name: &str) -> bool {
        match self.fetch(name, 'b') {
            ParamValue::Bool(b) => *b,
            _ => unreachable!(),
        }
    }

    /// `litest_test_param_get_i32`: also reads named values.
    pub fn get_i32(&self, name: &str) -> i32 {
        match self.fetch(name, 'i') {
            ParamValue::I32(i) | ParamValue::Named(i, _) => *i,
            _ => unreachable!(),
        }
    }

    /// `litest_test_param_get_u32`
    pub fn get_u32(&self, name: &str) -> u32 {
        match self.fetch(name, 'u') {
            ParamValue::U32(u) => *u,
            _ => unreachable!(),
        }
    }

    /// `litest_test_param_get_char`
    pub fn get_char(&self, name: &str) -> char {
        match self.fetch(name, 'c') {
            ParamValue::Char(c) => *c,
            _ => unreachable!(),
        }
    }

    /// `litest_test_param_get_double`
    pub fn get_double(&self, name: &str) -> f64 {
        match self.fetch(name, 'd') {
            ParamValue::Double(d) => *d,
            _ => unreachable!(),
        }
    }
}

/// The permutation as it goes into a test name: `name=value name=value`.
impl fmt::Display for TestParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (name, value)) in self.values.iter().enumerate() {
            if i > 0 {
                write!(f, " ")?;
            }
            write!(f, "{name}={value}")?;
        }
        Ok(())
    }
}

/// `litest_add_parametrized_no_device` and the deviceless variant: runs `f` for every permutation.
pub fn litest_for_each_params(params: &Parameters, f: impl FnMut(&TestParams)) {
    params.permutations(f);
}
