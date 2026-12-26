// Ported from libinput 1.31.3 (MIT):
//   src/libinput-log.h
//   src/libinput.c (log_is_logged, log_msg_va, log_msg, log_msg_ratelimit)
// See LICENSES/libinput-MIT.txt.
//
// PORT: printf-style formats are Rust format strings; the macros take `format!` arguments and the
// PORT: handler receives the formatted message (upstream passes the format and a va_list).

use crate::libinput::LibinputLogPriority;
use crate::libinput_private::Libinput;
use crate::util_ratelimit::{Ratelimit, RatelimitState, ratelimit_test};
use crate::util_time::usec_to_millis;
use std::fmt;

pub fn log_is_logged(libinput: &Libinput, priority: LibinputLogPriority) -> bool {
    libinput.log_handler.borrow().is_some() && libinput.log_priority.get() <= priority
}

pub fn log_msg_va(libinput: &Libinput, priority: LibinputLogPriority, args: fmt::Arguments<'_>) {
    if log_is_logged(libinput, priority) {
        let handler = libinput.log_handler.get();
        if let Some(handler) = handler {
            handler(libinput, priority, &fmt::format(args));
        }
    }
}

pub fn log_msg(libinput: &Libinput, priority: LibinputLogPriority, args: fmt::Arguments<'_>) {
    log_msg_va(libinput, priority, args);
}

pub fn log_msg_ratelimit(
    libinput: &Libinput,
    ratelimit: &mut Ratelimit,
    priority: LibinputLogPriority,
    args: fmt::Arguments<'_>,
) {
    let state = ratelimit_test(ratelimit);
    if state == RatelimitState::Exceeded {
        return;
    }

    log_msg_va(libinput, priority, args);

    if state == RatelimitState::Threshold {
        log_msg(
            libinput,
            priority,
            format_args!(
                "WARNING: log rate limit exceeded ({} msgs per {}ms). Discarding future messages.\n",
                ratelimit.burst,
                usec_to_millis(ratelimit.interval)
            ),
        );
    }
}

#[macro_export]
macro_rules! log_debug {
    ($li:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_info {
    ($li:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_error {
    ($li:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_kernel {
    ($li:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_libinput {
    ($li:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_client {
    ($li:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg(&$li, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("client bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! log_debug_ratelimit {
    ($li:expr, $r:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Debug, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_info_ratelimit {
    ($li:expr, $r:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Info, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_error_ratelimit {
    ($li:expr, $r:expr, $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Error, format_args!($($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_kernel_ratelimit {
    ($li:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("kernel bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_libinput_ratelimit {
    ($li:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("libinput bug: ", $fmt) $($arg)*)) };
}
#[macro_export]
macro_rules! log_bug_client_ratelimit {
    ($li:expr, $r:expr, $fmt:literal $($arg:tt)*) => { $crate::libinput_log::log_msg_ratelimit(&$li, $r, $crate::libinput::LibinputLogPriority::Error, format_args!(concat!("client bug: ", $fmt) $($arg)*)) };
}
