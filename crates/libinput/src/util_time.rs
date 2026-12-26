// Ported from libinput 1.31.3 (MIT):
//   src/util-time.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `DECLARE_NEWTYPE(usec, uint64_t)` is the `Usec` newtype with derived ordering; `usec_cmp` is `Ord`.
// PORT: `msleep` and `now_in_us` have no direct counterparts: `std::thread::sleep` replaces `msleep` (used by
// PORT: src/path-seat.c) and `usec_from_now` covers `now_in_us` (used by src/timer.c).

use std::time::Duration;

/// Microseconds on `CLOCK_MONOTONIC` (`usec_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Usec(pub u64);

impl Usec {
    pub const fn from_u64(v: u64) -> Self {
        Self(v)
    }
    pub const fn as_u64(self) -> u64 {
        self.0
    }
    pub fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }
    pub fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }
    pub fn eq_u64(self, b: u64) -> bool {
        self.0 == b
    }
    pub fn ne_u64(self, b: u64) -> bool {
        self.0 != b
    }
    pub fn le_u64(self, b: u64) -> bool {
        self.0 <= b
    }
    pub fn lt_u64(self, b: u64) -> bool {
        self.0 < b
    }
    pub fn ge_u64(self, b: u64) -> bool {
        self.0 >= b
    }
    pub fn gt_u64(self, b: u64) -> bool {
        self.0 > b
    }
}

pub fn usec_from_uint64_t(v: u64) -> Usec {
    Usec(v)
}

pub fn usec_as_uint64_t(us: Usec) -> u64 {
    us.0
}

pub fn usec_from_millis(millis: u32) -> Usec {
    Usec(millis as u64 * 1000)
}

pub fn usec_from_seconds(secs: u32) -> Usec {
    Usec(secs as u64 * 1_000_000)
}

pub fn usec_from_hours(hours: u32) -> Usec {
    Usec(hours as u64 * 3600 * 1_000_000)
}

pub fn usec_to_millis(us: Usec) -> u32 {
    (us.0 / 1000) as u32
}

pub fn usec_to_seconds(us: Usec) -> u32 {
    (us.0 / 1_000_000) as u32
}

pub fn usec_to_minutes(us: Usec) -> u32 {
    usec_to_seconds(us) / 60
}

pub fn usec_to_hours(us: Usec) -> u32 {
    usec_to_minutes(us) / 60
}

pub fn usec_add_millis(us: Usec, millis: u32) -> Usec {
    Usec(us.0.wrapping_add(millis as u64 * 1000))
}

pub fn usec_delta(later: Usec, earlier: Usec) -> Usec {
    Usec(later.0.wrapping_sub(earlier.0))
}

pub fn us2ms_f(us: Usec) -> f64 {
    us.0 as f64 / 1000.0
}

/// `usec_from_timeval`: seconds and microseconds.
pub fn usec_from_timeval(tv_sec: i64, tv_usec: i64) -> Usec {
    Usec(
        (tv_sec as u64)
            .wrapping_mul(1_000_000)
            .wrapping_add(tv_usec as u64),
    )
}

/// `usec_from_timespec`: seconds and nanoseconds.
pub fn usec_from_timespec(tv_sec: i64, tv_nsec: i64) -> Usec {
    Usec(
        (tv_sec as u64)
            .wrapping_mul(1_000_000)
            .wrapping_add(tv_nsec as u64 / 1000),
    )
}

pub fn usec_from_now() -> Usec {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    usec_from_timespec(ts.tv_sec, ts.tv_nsec as i64)
}

/// `usec_to_timeval`: returns `(tv_sec, tv_usec)`.
pub fn usec_to_timeval(time: Usec) -> (i64, i64) {
    let one_sec_us = usec_from_millis(1000).0;
    ((time.0 / one_sec_us) as i64, (time.0 % one_sec_us) as i64)
}

/// `usec_to_timespec`: returns `(tv_sec, tv_nsec)`.
pub fn usec_to_timespec(time: Usec) -> (i64, i64) {
    let one_sec_us = usec_from_millis(1000).0;
    (
        (time.0 / one_sec_us) as i64,
        ((time.0 % one_sec_us) * 1000) as i64,
    )
}

pub fn usec_add(a: Usec, b: Usec) -> Usec {
    Usec(a.0.wrapping_add(b.0))
}

pub fn usec_sub(a: Usec, b: Usec) -> Usec {
    Usec(a.0.wrapping_sub(b.0))
}

pub fn usec_div(a: Usec, b: u64) -> Usec {
    Usec(a.0 / b)
}

pub fn usec_mul(a: Usec, b: f64) -> Usec {
    Usec((a.0 as f64 * b) as u64)
}

pub fn usec_is_zero(a: Usec) -> bool {
    a.0 == 0
}

pub fn usec_cmp(a: Usec, b: Usec) -> i32 {
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

impl From<Usec> for Duration {
    fn from(us: Usec) -> Self {
        Duration::from_micros(us.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HumanTime {
    pub value: u32,
    pub unit: &'static str,
}

pub fn to_human_time(us: Usec) -> HumanTime {
    const CONVERSION: [(&str, u64, u64); 6] = [
        ("us", 1, 5000),
        ("ms", 1000, 5000),
        ("s", 1000, 120),
        ("min", 60, 120),
        ("h", 60, 48),
        ("d", 24, u64::MAX),
    ];
    let mut value = us.0;
    for (unit, change_from_previous, limit) in CONVERSION {
        value /= change_from_previous;
        if value < limit {
            return HumanTime {
                value: value as u32,
                unit,
            };
        }
    }
    unreachable!("We should never get here");
}
