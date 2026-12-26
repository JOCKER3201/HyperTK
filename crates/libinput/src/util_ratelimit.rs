// Ported from libinput 1.31.3 (MIT):
//   src/util-ratelimit.h
//   src/util-ratelimit.c
// See LICENSES/libinput-MIT.txt.

use crate::util_time::{Usec, usec_add, usec_from_millis, usec_from_now, usec_is_zero};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RatelimitState {
    Exceeded,
    Threshold,
    Pass,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ratelimit {
    pub interval: Usec,
    pub begin: Usec,
    pub burst: u32,
    pub num: u32,
}

pub fn ratelimit_init(r: &mut Ratelimit, ival_us: Usec, burst: u32) {
    r.interval = ival_us;
    r.begin = usec_from_millis(0);
    r.burst = burst;
    r.num = 0;
}

/// Performs a rate-limit test and returns whether the event should be
/// processed (`Pass`), the threshold was just reached (`Threshold`) or the
/// rate limit is exceeded (`Exceeded`).
pub fn ratelimit_test(r: &mut Ratelimit) -> RatelimitState {
    if usec_is_zero(r.interval) || r.burst == 0 {
        return RatelimitState::Pass;
    }

    let utime = usec_from_now();

    if usec_is_zero(r.begin) || usec_add(r.begin, r.interval) < utime {
        // reset counter
        r.begin = utime;
        r.num = 1;
        return RatelimitState::Pass;
    }

    if r.num < r.burst {
        // continue burst
        r.num += 1;
        return if r.num == r.burst {
            RatelimitState::Threshold
        } else {
            RatelimitState::Pass
        };
    }

    RatelimitState::Exceeded
}
