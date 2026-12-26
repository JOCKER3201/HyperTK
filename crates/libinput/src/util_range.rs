// Ported from libinput 1.31.3 (MIT):
//   src/util-range.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `range_for_each` is `Range::iter` (a `std::ops::Range<i32>`).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    /// Inclusive.
    pub lower: i32,
    /// Exclusive.
    pub upper: i32,
}

pub fn range_init_empty() -> Range {
    Range {
        lower: 0,
        upper: -1,
    }
}

pub fn range_init_inclusive(lower: i32, upper: i32) -> Range {
    Range {
        lower,
        upper: upper + 1,
    }
}

pub fn range_init_exclusive(lower: i32, upper: i32) -> Range {
    Range { lower, upper }
}

pub fn range_is_valid(r: &Range) -> bool {
    r.upper > r.lower
}

impl Range {
    pub fn iter(&self) -> std::ops::Range<i32> {
        self.lower..self.upper
    }
}
