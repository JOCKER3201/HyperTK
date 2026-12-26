// Ported from libinput 1.31.3 (MIT):
//   src/timer.h
//   src/timer.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct libinput_timer` is an `Sp<LibinputTimer>` built by `libinput_timer_init`; the timer
// PORT: callback is a closure (`timer_func_data` is captured); `libinput.timer.list` holds `Wp`s.

use crate::libinput_private::Libinput;
use crate::util_bits::bit;
use crate::util_ratelimit::ratelimit_init;
use crate::util_time::{
    Usec, usec_delta, usec_from_hours, usec_from_millis, usec_from_now, usec_is_zero,
    usec_to_millis, usec_to_timespec,
};
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, make_shared};
use std::rc::Rc;

pub struct LibinputTimer {
    pub libinput: Wp<Libinput>,
    pub timer_name: String,
    /// In absolute us CLOCK_MONOTONIC.
    pub expire: Mut<Usec>,
    pub timer_func: Rc<dyn Fn(Usec)>,
}

impl Object for LibinputTimer {}

pub fn libinput_timer_init(
    libinput: &Libinput,
    timer_name: &str,
    timer_func: Rc<dyn Fn(Usec)>,
) -> Sp<LibinputTimer> {
    let timer = make_shared(LibinputTimer {
        libinput: libinput.self_.get(),
        timer_name: timer_name.to_owned(),
        expire: Mut::new(Usec(0)),
        timer_func,
    });

    // at most 5 "expiry in the past" log messages per hour
    ratelimit_init(
        &mut libinput.timer.expiry_in_past_limit.borrow_mut(),
        usec_from_hours(1),
        5,
    );
    timer
}

pub fn libinput_timer_destroy(timer: &LibinputTimer) {
    if !usec_is_zero(timer.expire.get()) {
        log_bug_libinput!(
            timer.libinput.pin(),
            "timer: {} has not been cancelled\n",
            timer.timer_name
        );
        debug_assert!(false, "timer not cancelled");
    }
}

fn libinput_timer_arm_timer_fd(libinput: &Libinput) {
    let mut earliest_expire = Usec(u64::MAX);
    for timer in libinput.timer.list.snapshot() {
        if let Some(timer) = timer.try_pin() {
            if timer.expire.get() < earliest_expire {
                earliest_expire = timer.expire.get();
            }
        }
    }

    let mut its = rustix::time::Itimerspec {
        it_interval: rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
    };
    if earliest_expire.0 != u64::MAX {
        let (sec, nsec) = usec_to_timespec(earliest_expire);
        its.it_value = rustix::time::Timespec {
            tv_sec: sec,
            tv_nsec: nsec as _,
        };
    }

    let r = match libinput.timer.fd.borrow().as_ref() {
        Some(fd) => {
            rustix::time::timerfd_settime(fd, rustix::time::TimerfdTimerFlags::ABSTIME, &its)
                .map(|_| ())
        }
        None => Ok(()),
    };
    if let Err(e) = r {
        log_error!(
            libinput,
            "timer: timerfd_settime error: {}\n",
            std::io::Error::from(e)
        );
    }

    libinput.timer.next_expiry.set(earliest_expire);
}

pub const TIMER_FLAG_NONE: u32 = 0;
pub const TIMER_FLAG_ALLOW_NEGATIVE: u32 = bit(0);

pub fn libinput_timer_set_flags(timer: &Sp<LibinputTimer>, expire: Usec, flags: u32) {
    let libinput = timer.libinput.pin();
    if cfg!(debug_assertions) {
        // We only warn if we're more than 20ms behind
        let timer_warning_limit = usec_from_millis(20);
        let now = libinput_now(&libinput);
        if expire < now {
            let tdelta = usec_delta(now, expire);
            if (flags & TIMER_FLAG_ALLOW_NEGATIVE) == 0 && tdelta > timer_warning_limit {
                log_bug_client_ratelimit!(
                    libinput,
                    &mut libinput.timer.expiry_in_past_limit.borrow_mut(),
                    "timer {}: scheduled expiry is in the past (-{}ms), your system is too slow\n",
                    timer.timer_name,
                    usec_to_millis(tdelta)
                );
            }
        } else {
            let tdelta = usec_delta(expire, now);
            if tdelta > usec_from_millis(5000) {
                log_bug_libinput!(
                    libinput,
                    "timer {}: offset more than 5s, now {} expire {}\n",
                    timer.timer_name,
                    usec_to_millis(now),
                    usec_to_millis(expire)
                );
            }
        }
    }

    assert!(expire.0 != 0);

    if usec_is_zero(timer.expire.get()) {
        let mut list = libinput.timer.list.borrow_mut(); // leaf
        list.insert(0, timer.downgrade());
    }

    timer.expire.set(expire);
    libinput_timer_arm_timer_fd(&libinput);
}

pub fn libinput_timer_set(timer: &Sp<LibinputTimer>, expire: Usec) {
    libinput_timer_set_flags(timer, expire, TIMER_FLAG_NONE);
}

pub fn libinput_timer_cancel(timer: &LibinputTimer) {
    if usec_is_zero(timer.expire.get()) {
        return;
    }

    timer.expire.set(Usec(0));
    let libinput = timer.libinput.pin();
    libinput
        .timer
        .list
        .erase_if(|t| t.try_pin().is_none_or(|p| std::ptr::eq(&*p, timer)));
    libinput_timer_arm_timer_fd(&libinput);
}

fn libinput_timer_handler(libinput: &Libinput, now: Usec) {
    'restart: loop {
        for timer in libinput.timer.list.snapshot() {
            let Some(timer) = timer.try_pin() else {
                continue;
            };
            if usec_is_zero(timer.expire.get()) {
                continue;
            }

            if timer.expire.get() <= now {
                // Clear the timer before calling timer_func,
                // as timer_func may re-arm it
                libinput_timer_cancel(&timer);
                let func = timer.timer_func.clone();
                func(now);
                // Restart the loop: the timer func may trigger another
                // unrelated timer to be cancelled and removed.
                continue 'restart;
            }
        }
        break;
    }
}

fn libinput_timer_dispatch(libinput: &Libinput) {
    let mut discard = [0u8; 8];
    let r = match libinput.timer.fd.borrow().as_ref() {
        Some(fd) => rustix::io::read(fd, &mut discard).map(|_| ()),
        None => Ok(()),
    };
    if let Err(e) = r {
        if e != rustix::io::Errno::AGAIN {
            log_bug_libinput!(
                libinput,
                "timer: error {} reading from timerfd ({})",
                e.raw_os_error(),
                std::io::Error::from(e)
            );
        }
    }

    let now = libinput_now(libinput);
    if usec_is_zero(now) {
        return;
    }

    libinput_timer_handler(libinput, now);
}

pub fn libinput_timer_subsys_init(libinput: &Libinput) -> i32 {
    let fd = match rustix::time::timerfd_create(
        rustix::time::TimerfdClockId::Monotonic,
        rustix::time::TimerfdFlags::CLOEXEC | rustix::time::TimerfdFlags::NONBLOCK,
    ) {
        Ok(fd) => fd,
        Err(_) => return -1,
    };
    use std::os::fd::AsRawFd;
    let raw = fd.as_raw_fd();
    libinput.timer.fd.set(Some(fd));
    libinput.timer.list.clear();

    let this = libinput.self_.get();
    let source = crate::libinput::libinput_add_fd(
        libinput,
        raw,
        Rc::new(move || {
            if let Some(li) = this.try_pin() {
                libinput_timer_dispatch(&li);
            }
        }),
    );
    match source {
        Some(source) => {
            libinput.timer.source.set(Some(source));
            0
        }
        None => {
            libinput.timer.fd.set(None);
            -1
        }
    }
}

pub fn libinput_timer_subsys_destroy(libinput: &Libinput) {
    if cfg!(debug_assertions) {
        for t in libinput.timer.list.snapshot() {
            if let Some(t) = t.try_pin() {
                log_bug_libinput!(
                    libinput,
                    "timer: {} still present on shutdown\n",
                    t.timer_name
                );
            }
        }
    }

    // All timer users should have destroyed their timers now
    debug_assert!(!libinput.timer.list.any(|t| t.try_pin().is_some()));

    if let Some(source) = libinput.timer.source.take() {
        crate::libinput::libinput_remove_source(libinput, &source);
    }
    libinput.timer.fd.set(None);
}

/// For a caller calling libinput_dispatch() only infrequently, we may have a
/// timer expiry *and* a later input event waiting in the pipe. This hook
/// flushes any timers that expired before `now`.
pub fn libinput_timer_flush(libinput: &Libinput, now: Usec) {
    if usec_is_zero(libinput.timer.next_expiry.get()) || libinput.timer.next_expiry.get() > now {
        return;
    }
    libinput_timer_handler(libinput, now);
}

pub fn libinput_now(_libinput: &Libinput) -> Usec {
    // PORT: clock_gettime(CLOCK_MONOTONIC) cannot fail through rustix; the error branch is gone.
    usec_from_now()
}
